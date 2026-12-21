//! Enrollment in Firestore (`docs/design/agent-enrollment.md`, sections 3, 5.4
//! and 14.1). What the rules refuse is the inner error, which is never
//! retried. A wrong code is counted and refused, so that one commits.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ember_domain::enrollment::{
    AGENT_COUNT_FIELDS, Access, Actor, Allowlist, AuditAction, AuditEvent, EVENT_KEPT_DAYS,
    MAX_LISTED_EVENTS, Machine, MachineRequest, MachineWrite, NewMachineRequest, PROJECT_FIELDS,
    RENEWAL_FIELDS, REQUEST_KEPT_SECS, Verdict, add_project, added_projects, change_projects,
    check_credential, check_open, decide, ensure_may_change, ensure_selectable, new_user_code,
};
use ember_domain::{
    AgentKey, AgentProfile, DomainError, KeySlot, KeyState, Project, RegisterRequest, Registered,
    Registering, agent_id_of, register, slugs_of,
};
use firestore::{FirestoreDb, FirestoreDocument, FirestoreQueryDirection, FirestoreTransaction};
use serde::{Deserialize, Serialize};

use super::agent_keys::{COL_AGENT_KEYS, COL_AGENT_SLUGS, SlugHolder};
use super::{
    COL_AGENTS, COL_PROJECTS, End, FirestoreRepository, end_tx, map_fs_err, read_in,
    retry_contention,
};
use crate::agent_keys::{KeyWrite, active_key, end_keys};
use crate::enrollment::{
    Counter, Decided, EnrollmentStore, TimeSource, active_of, code_not_found, no_free_code,
    open_request, rate_limited, request_conflict, request_counters, unknown_credential,
    wrong_codes,
};

const COL_REQUESTS: &str = "machine_requests";
const COL_CODES: &str = "machine_codes";
pub(super) const COL_MACHINES: &str = "machines";
const COL_LIMITS: &str = "enrollment_limits";
const COL_EVENTS: &str = "audit_events";

/// A document that Firestore deletes at `delete_at`. The TTL policy needs a
/// timestamp.
#[derive(Serialize, Deserialize)]
struct Expiring<T> {
    #[serde(flatten)]
    document: T,
    #[serde(with = "firestore::serialize_as_timestamp")]
    delete_at: DateTime<Utc>,
}

#[derive(Serialize, Deserialize)]
struct CodeOwner {
    credential_hash: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Count {
    count: u32,
}

/// An [`AuditEvent`] with its time as a timestamp, which orders the list.
#[derive(Serialize, Deserialize)]
struct StoredEvent {
    id: String,
    #[serde(with = "firestore::serialize_as_timestamp")]
    at: DateTime<Utc>,
    action: AuditAction,
    actor: Actor,
    machine_id: String,
    credential_prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
    #[serde(default)]
    added: Vec<String>,
    #[serde(default)]
    removed: Vec<String>,
    #[serde(with = "firestore::serialize_as_timestamp")]
    delete_at: DateTime<Utc>,
}

impl From<AuditEvent> for StoredEvent {
    fn from(event: AuditEvent) -> Self {
        Self {
            id: event.id,
            at: event.at,
            action: event.action,
            actor: event.actor,
            machine_id: event.machine_id,
            credential_prefix: event.credential_prefix,
            agent_id: event.agent_id,
            project_id: event.project_id,
            added: event.added,
            removed: event.removed,
            delete_at: event.at + Duration::days(EVENT_KEPT_DAYS),
        }
    }
}

impl From<StoredEvent> for AuditEvent {
    fn from(stored: StoredEvent) -> Self {
        Self {
            id: stored.id,
            at: stored.at,
            action: stored.action,
            actor: stored.actor,
            machine_id: stored.machine_id,
            credential_prefix: stored.credential_prefix,
            agent_id: stored.agent_id,
            project_id: stored.project_id,
            added: stored.added,
            removed: stored.removed,
        }
    }
}

/// What a transaction did: the outer error is the store's and may be retried,
/// the inner one is a refusal.
type Outcome<T> = Result<Result<T, DomainError>, DomainError>;
type Staged<T> = Result<End<Result<T, DomainError>>, DomainError>;

fn refuse<T>(refused: DomainError) -> Staged<T> {
    Ok(End::Rollback(Err(refused)))
}

/// Passes a refusal on to the caller of the transaction.
macro_rules! check {
    ($checked:expr) => {
        match $checked {
            Ok(value) => value,
            Err(refused) => return refuse(refused),
        }
    };
}

/// One attempt of a transaction, again while it loses to another one.
macro_rules! transaction {
    ($repo:ident, |$tx:ident, $tx_db:ident| $stage:expr) => {
        retry_contention(|| async {
            let (mut $tx, $tx_db) = $repo.begin_tx().await?;
            let staged = $stage.await;
            let outcome: Outcome<_> = end_tx($tx, staged).await;
            outcome
        })
        .await?
    };
}

/// The id of a document, if a log may have it. That of a machine is no secret;
/// those of other collections can be.
fn loggable_id<'a>(collection: &str, name: &'a str) -> Option<&'a str> {
    (collection == COL_MACHINES).then(|| name.rsplit('/').next().unwrap_or(name))
}

impl FirestoreRepository {
    /// The documents that this version can read. One that it cannot does not
    /// hide the others; the warning says nothing of its content, and names it
    /// only if [`loggable_id`] allows that.
    pub(super) fn readable<T>(collection: &str, documents: Vec<FirestoreDocument>) -> Vec<T>
    where
        for<'de> T: Deserialize<'de>,
    {
        documents
            .iter()
            .filter_map(|document| {
                let read = FirestoreDb::deserialize_doc_to::<T>(document).ok();
                if read.is_none() {
                    tracing::warn!(
                        collection,
                        id = loggable_id(collection, &document.name),
                        "passed over a document that cannot be read"
                    );
                }
                read
            })
            .collect()
    }

    fn stage_counter(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        key: &str,
        count: u32,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let document = Expiring {
            document: Count { count },
            delete_at: now + Duration::days(1),
        };
        self.stage_set(tx, COL_LIMITS, key, &document)
    }

    async fn count_in(tx_db: &FirestoreDb, counter: &Counter) -> Result<u32, DomainError> {
        let stored: Option<Count> = read_in(tx_db, COL_LIMITS, &counter.key).await?;
        Ok(stored.unwrap_or_default().count)
    }

    pub(super) fn stage_event(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        event: AuditEvent,
    ) -> Result<(), DomainError> {
        let stored = StoredEvent::from(event);
        self.stage_new(tx, COL_EVENTS, &stored.id, &stored)
    }

    fn stage_request(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        request: &MachineRequest,
    ) -> Result<(), DomainError> {
        let document = Expiring {
            document: request.clone(),
            delete_at: request.expires_at + Duration::seconds(REQUEST_KEPT_SECS),
        };
        self.stage_set(tx, COL_REQUESTS, &request.credential_hash, &document)
    }

    /// Writes `fields` of a stored machine and leaves all others as they are,
    /// also those of a later version.
    pub(super) fn stage_machine_fields(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        machine: &Machine,
        fields: &[&str],
    ) -> Result<(), DomainError> {
        self.db
            .fluent()
            .update()
            .fields(fields.iter().copied())
            .in_col(COL_MACHINES)
            .document_id(&machine.id)
            .object(machine)
            .add_to_transaction(tx)
            .map(drop)
            .map_err(map_fs_err)
    }

    async fn ensure_selectable_in(
        tx_db: &FirestoreDb,
        present: &[String],
        ids: &[String],
    ) -> Outcome<()> {
        for id in added_projects(present, ids) {
            let project = read_in(tx_db, COL_PROJECTS, &id).await?;
            if let Err(refused) = ensure_selectable(&id, project.as_ref()) {
                return Ok(Err(refused));
            }
        }
        Ok(Ok(()))
    }

    async fn stage_request_creation(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        new: &NewMachineRequest,
        source: Option<&str>,
        allowed: &Allowlist,
        now: DateTime<Utc>,
    ) -> Staged<(MachineRequest, bool)> {
        let stored: Option<MachineRequest> =
            read_in(tx_db, COL_REQUESTS, &new.credential_hash).await?;
        if let Some(stored) = stored.filter(|stored| !stored.deleted(now)) {
            return Ok(End::Rollback(if new.repeats(&stored) {
                Ok((stored, false))
            } else {
                Err(request_conflict())
            }));
        }
        let machine: Option<Machine> = read_in(tx_db, COL_MACHINES, &new.machine_id).await?;
        check!(new.check_machine(machine.as_ref(), now, allowed));
        let mut counted = Vec::new();
        for counter in request_counters(new, source, now) {
            let count = Self::count_in(tx_db, &counter).await?;
            if count >= counter.max {
                return refuse(rate_limited(counter.scope, now));
            }
            counted.push((counter.key, count + 1));
        }
        let mut free = None;
        for code in std::iter::repeat_with(new_user_code).take(5) {
            if read_in::<CodeOwner>(tx_db, COL_CODES, &code)
                .await?
                .is_none()
            {
                free = Some(code);
                break;
            }
        }
        let code = check!(free.ok_or_else(no_free_code));
        let request = new.request(code, now);
        #[cfg(any(test, feature = "test-hooks"))]
        self.hold_if_asked().await;
        for (key, count) in counted {
            self.stage_counter(tx, &key, count, now)?;
        }
        let owner = Expiring {
            document: CodeOwner {
                credential_hash: request.credential_hash.clone(),
            },
            delete_at: request.expires_at + Duration::seconds(REQUEST_KEPT_SECS),
        };
        self.stage_new(tx, COL_CODES, &request.user_code, &owner)?;
        self.stage_request(tx, &request)?;
        Ok(End::Commit(Ok((request, true))))
    }

    /// The request of a code. A wrong code is counted: the transaction then
    /// commits with the refusal.
    async fn of_code_in(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        code: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Result<Result<MachineRequest, End<DomainError>>, DomainError> {
        let wrong = wrong_codes(uid, now);
        let count = Self::count_in(tx_db, &wrong).await?;
        if count >= wrong.max {
            return Ok(Err(End::Rollback(rate_limited(wrong.scope, now))));
        }
        let owner: Option<CodeOwner> = read_in(tx_db, COL_CODES, code).await?;
        let request: Option<MachineRequest> = match owner {
            Some(owner) => read_in(tx_db, COL_REQUESTS, &owner.credential_hash).await?,
            None => None,
        };
        // The code document of a deleted request, which is still there, can
        // point at a later one of the same credential.
        match request.filter(|request| request.user_code == code && !request.deleted(now)) {
            Some(request) => Ok(Ok(request)),
            None => {
                self.stage_counter(tx, &wrong.key, count + 1, now)?;
                Ok(Err(End::Commit(code_not_found())))
            }
        }
    }

    async fn stage_lookup(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        code: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Staged<MachineRequest> {
        match self.of_code_in(tx, tx_db, code, uid, now).await? {
            Ok(request) => Ok(End::Rollback(open_request(request, now))),
            Err(End::Commit(refused)) => Ok(End::Commit(Err(refused))),
            Err(End::Rollback(refused)) => refuse(refused),
        }
    }

    async fn stage_decision(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        code: &str,
        verdict: &Verdict,
        time: &TimeSource,
    ) -> Staged<Decided> {
        let mut request = match self
            .of_code_in(tx, tx_db, code, &verdict.uid, time())
            .await?
        {
            Ok(request) => request,
            Err(End::Commit(refused)) => return Ok(End::Commit(Err(refused))),
            Err(End::Rollback(refused)) => return refuse(refused),
        };
        let machine: Option<Machine> = read_in(tx_db, COL_MACHINES, &request.machine_id).await?;
        #[cfg(any(test, feature = "test-hooks"))]
        self.hold_if_asked().await;
        // After the reads: a request that expired meanwhile is refused.
        let now = time();
        if check!(check_open(&request, verdict, now)) {
            return Ok(End::Rollback(Ok(Decided {
                request,
                newly: false,
            })));
        }
        let decision = check!(verdict.decision(now));
        let present = machine
            .as_ref()
            .map_or(&[][..], |machine| &machine.project_ids);
        check!(Self::ensure_selectable_in(tx_db, present, &decision.project_ids).await?);
        let (write, event) = check!(decide(&mut request, machine.as_ref(), verdict, now));
        match write {
            MachineWrite::None => {}
            MachineWrite::New(machine) => {
                self.stage_new(tx, COL_MACHINES, &machine.id, &machine)?;
            }
            MachineWrite::Renewed(machine) => {
                self.stage_machine_fields(tx, &machine, &RENEWAL_FIELDS)?;
            }
        }
        self.stage_event(tx, event)?;
        self.stage_request(tx, &request)?;
        Ok(End::Commit(Ok(Decided {
            request,
            newly: true,
        })))
    }

    #[expect(clippy::too_many_arguments, reason = "the values of one request")]
    async fn stage_change(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        id: &str,
        uid: &str,
        ids: &[String],
        version: u64,
        now: DateTime<Utc>,
    ) -> Staged<Machine> {
        let Some(mut machine) = read_in::<Machine>(tx_db, COL_MACHINES, id).await? else {
            return refuse(DomainError::NotFound(format!("machine {id}")));
        };
        check!(ensure_may_change(&machine, uid));
        check!(Self::ensure_selectable_in(tx_db, &machine.project_ids, ids).await?);
        #[cfg(any(test, feature = "test-hooks"))]
        self.hold_if_asked().await;
        let Some(event) = check!(change_projects(&mut machine, uid, ids, version, now)) else {
            return Ok(End::Rollback(Ok(machine)));
        };
        self.stage_machine_fields(tx, &machine, &PROJECT_FIELDS)?;
        self.stage_event(tx, event)?;
        Ok(End::Commit(Ok(machine)))
    }

    /// Reads the machines of a new project and stages the project in their
    /// lists. All reads come before the first write of the caller.
    pub(super) async fn add_to_machines(
        tx_db: &FirestoreDb,
        machine_ids: &[String],
        uid: &str,
        project_id: &str,
        now: DateTime<Utc>,
    ) -> Outcome<Vec<(Machine, AuditEvent)>> {
        let mut changed = Vec::new();
        for id in machine_ids {
            let machine = if ember_domain::can_be_document_id(id) {
                read_in(tx_db, COL_MACHINES, id).await?
            } else {
                None
            };
            match add_project(machine, uid, project_id, now) {
                Ok(done) => changed.push(done),
                Err(refused) => return Ok(Err(refused)),
            }
        }
        Ok(Ok(changed))
    }

    #[expect(clippy::too_many_arguments, reason = "the values of one request")]
    async fn stage_registration(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        machine_id: &str,
        credential_hash: &str,
        request: &RegisterRequest,
        allowed: &Allowlist,
        time: &TimeSource,
    ) -> Staged<Registered> {
        let machine: Option<Machine> = read_in(tx_db, COL_MACHINES, machine_id).await?;
        let Some(machine) = machine else {
            return refuse(unknown_credential());
        };
        check!(check_credential(
            &machine,
            credential_hash,
            Access::Use,
            time(),
            allowed
        ));
        let id = agent_id_of(machine_id, &request.installation_id);
        let present: Option<AgentProfile> = read_in(tx_db, COL_AGENTS, &id).await?;
        let key: Option<AgentKey> = read_in(tx_db, COL_AGENT_KEYS, &request.key_hash).await?;
        let holders = Self::secrets_of_hash(tx_db, &request.key_hash).await?;
        let project: Option<Project> = match &request.project_id {
            Some(id) => read_in(tx_db, COL_PROJECTS, id).await?,
            None => None,
        };
        let slug = match present {
            Some(_) => None,
            None => Self::free_agent_slug(tx_db, &slugs_of(machine_id, request)).await?,
        };
        let step = check!(register(
            request,
            &Registering {
                machine: &machine,
                agent: present.as_ref(),
                key: key.as_ref(),
                hash_in_secrets: holders.iter().any(|holder| holder.agent_id != id),
                project: project.as_ref(),
                slug,
                now: time(),
            },
        ));
        let counted = step.machine.as_ref().unwrap_or(&machine);
        let registered = Registered {
            agent: step.agent.clone(),
            key_version: step.agent.key_version.unwrap_or(1),
            places_used: counted.places_used,
            max_agents: counted.max_agents,
            created: step.is_new(),
        };
        #[cfg(any(test, feature = "test-hooks"))]
        self.hold_if_asked().await;
        if present.as_ref() == Some(&step.agent) && step.machine.is_none() {
            return Ok(End::Rollback(Ok(registered)));
        }
        if step.key != KeySlot::Unchanged {
            let active = Self::active_keys(tx_db, &id).await?;
            let mut writes = end_keys(&step.agent, None, active, KeyState::Replaced);
            writes.push(KeyWrite {
                hash: request.key_hash.clone(),
                key: active_key(&step.agent, registered.key_version),
                new: true,
            });
            self.stage_keys(tx, &writes)?;
        }
        if step.is_new() {
            self.stage_new(tx, COL_AGENTS, &id, &step.agent)?;
            let holder = SlugHolder {
                agent_id: id.clone(),
            };
            self.stage_new(tx, COL_AGENT_SLUGS, &step.agent.slug, &holder)?;
        } else {
            self.stage_set(tx, COL_AGENTS, &id, &step.agent)?;
        }
        if let Some(machine) = &step.machine {
            self.stage_machine_fields(tx, machine, &AGENT_COUNT_FIELDS)?;
        }
        for event in step.events {
            self.stage_event(tx, event)?;
        }
        Ok(End::Commit(Ok(registered)))
    }

    /// The first of `slugs` that neither a slug document nor an agent from
    /// before them has.
    async fn free_agent_slug(
        tx_db: &FirestoreDb,
        slugs: &[String],
    ) -> Result<Option<String>, DomainError> {
        for slug in slugs {
            if read_in::<SlugHolder>(tx_db, COL_AGENT_SLUGS, slug)
                .await?
                .is_some()
            {
                continue;
            }
            let found: Vec<AgentProfile> = tx_db
                .fluent()
                .select()
                .from(COL_AGENTS)
                .filter(|q| q.field("slug").eq(slug))
                .limit(1)
                .obj()
                .query()
                .await
                .map_err(map_fs_err)?;
            if found.is_empty() {
                return Ok(Some(slug.clone()));
            }
        }
        Ok(None)
    }

    pub(super) fn stage_machines(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        changed: Vec<(Machine, AuditEvent)>,
    ) -> Result<(), DomainError> {
        for (machine, event) in changed {
            self.stage_machine_fields(tx, &machine, &PROJECT_FIELDS)?;
            self.stage_event(tx, event)?;
        }
        Ok(())
    }
}

#[async_trait]
impl EnrollmentStore for FirestoreRepository {
    async fn create_machine_request(
        &self,
        new: &NewMachineRequest,
        source: Option<&str>,
        allowed: &Allowlist,
        now: DateTime<Utc>,
    ) -> Result<(MachineRequest, bool), DomainError> {
        transaction!(self, |tx, tx_db| self
            .stage_request_creation(&mut tx, &tx_db, new, source, allowed, now))
    }

    async fn register_agent(
        &self,
        machine_id: &str,
        credential_hash: &str,
        request: &RegisterRequest,
        allowed: &Allowlist,
        time: &TimeSource,
    ) -> Result<Registered, DomainError> {
        // The registrations of one machine write its counts, so they wait for
        // each other instead of losing to each other.
        let _turn = self.thread_turn(machine_id).await;
        transaction!(self, |tx, tx_db| self.stage_registration(
            &mut tx,
            &tx_db,
            machine_id,
            credential_hash,
            request,
            allowed,
            time
        ))
    }

    async fn machine_request(
        &self,
        credential_hash: &str,
    ) -> Result<Option<MachineRequest>, DomainError> {
        read_in(&self.db, COL_REQUESTS, credential_hash).await
    }

    async fn open_request_of_code(
        &self,
        code: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Result<MachineRequest, DomainError> {
        transaction!(self, |tx, tx_db| self
            .stage_lookup(&mut tx, &tx_db, code, uid, now))
    }

    async fn decide_machine_request(
        &self,
        code: &str,
        verdict: &Verdict,
        time: &TimeSource,
    ) -> Result<Decided, DomainError> {
        transaction!(self, |tx, tx_db| self
            .stage_decision(&mut tx, &tx_db, code, verdict, time))
    }

    async fn machine(&self, id: &str) -> Result<Option<Machine>, DomainError> {
        read_in(&self.db, COL_MACHINES, id).await
    }

    async fn list_machines(&self) -> Result<Vec<Machine>, DomainError> {
        let documents = self
            .db
            .fluent()
            .select()
            .from(COL_MACHINES)
            .query()
            .await
            .map_err(map_fs_err)?;
        Ok(Self::readable(COL_MACHINES, documents))
    }

    async fn active_agents_of(&self, uid: &str) -> Result<usize, DomainError> {
        let documents = self
            .db
            .fluent()
            .select()
            .from(COL_AGENTS)
            .query()
            .await
            .map_err(map_fs_err)?;
        let agents: Vec<AgentProfile> = Self::readable(COL_AGENTS, documents);
        Ok(active_of(&agents, uid))
    }

    async fn change_machine_projects(
        &self,
        id: &str,
        uid: &str,
        ids: &[String],
        version: u64,
        now: DateTime<Utc>,
    ) -> Result<Machine, DomainError> {
        transaction!(self, |tx, tx_db| self
            .stage_change(&mut tx, &tx_db, id, uid, ids, version, now))
    }

    async fn machine_events(&self, machine_id: &str) -> Result<Vec<AuditEvent>, DomainError> {
        // The composite index `machine_id` ascending, `at` descending.
        let documents = self
            .db
            .fluent()
            .select()
            .from(COL_EVENTS)
            .filter(|q| q.for_all([q.field("machine_id").eq(machine_id)]))
            .order_by([("at", FirestoreQueryDirection::Descending)])
            .limit(u32::try_from(MAX_LISTED_EVENTS).unwrap_or(u32::MAX))
            .query()
            .await
            .map_err(map_fs_err)?;
        let stored: Vec<StoredEvent> = Self::readable(COL_EVENTS, documents);
        Ok(stored.into_iter().map(AuditEvent::from).collect())
    }
}

#[cfg(test)]
#[path = "enrollment/tests.rs"]
mod tests;
