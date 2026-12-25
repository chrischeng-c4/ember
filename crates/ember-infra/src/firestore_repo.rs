use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ember_domain::enrollment::Machine;
use ember_domain::{
    AgentPresence, AgentProfile, AgentScope, AgentSecret, AgentStatus, ApprovalDecision,
    ApprovalRequest, AskApprovalRequest, CheckpointTaskRequest, CompleteTaskRequest,
    DecideApprovalRequest, DeviceRegistration, DomainError, FailTaskRequest, MemoryActor,
    MemoryEntry, MemoryQuery, Message, Refusal, Task, TaskRun, TaskStatus, Thread,
    UpdateThreadRequest, Work, WorkRules, authorize_memory_delete, authorize_memory_put,
    authorize_memory_update, can_claim_task, clamp_lease_secs, device_id_for_token,
    ensure_running_by, may_work, must_read_agent, truncate_fcm_text, validate_next_step,
    verify_hash_ct,
};
use firestore::errors::FirestoreError;
use firestore::{
    FirestoreConsistencySelector, FirestoreDb, FirestoreDbOptions, FirestoreQueryCollection,
    FirestoreQueryDirection, FirestoreTimestamp, FirestoreTransaction, FirestoreWritePrecondition,
};
use gcloud_sdk::{ExternalJwtFunctionSource, SecretValue, Token, TokenSourceType};
use uuid::Uuid;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use tokio::sync::{Mutex, MutexGuard};

use ember_domain::{
    DEFAULT_PROJECT_ID, NewProject, Project, ProjectCounter, can_be_document_id, ensure_assignable,
    ensure_project_open, same_project,
};
use ember_domain::{PollState, may_take, run_of};

use crate::log_redact::redact_hashes;
use crate::projects::{
    ContentKind, ProjectStore, accepted_with, count_projects, default_project, no_free_slug,
    prepare_project, project_exists,
};
use crate::repo::KeyAdoption;
use crate::repo::{
    POLL_TASK_LIMIT, Polled, Repository, apply_thread_update, claimable_at_of, filter_memories,
    is_claimable_at,
};

const COL_AGENTS: &str = "agents";
const COL_AGENT_SECRETS: &str = "agent_secrets";
const COL_THREADS: &str = "threads";
const COL_MESSAGES: &str = "messages";
const COL_TASKS: &str = "tasks";
/// The index of each task for the poll. Only the server reads or writes it.
const COL_TASK_RUNS: &str = "task_runs";
const COL_AGENT_PRESENCE: &str = "agent_presence";
const COL_MEMORIES: &str = "memories";
const COL_USERS: &str = "users";
const COL_DEVICES: &str = "devices";
/// Which registration holds each token, keyed by [`device_id_for_token`].
const COL_DEVICE_TOKENS: &str = "device_tokens";

const PREVIEW_MAX_BYTES: usize = 160;

/// Cloud Firestore implementation of [`Repository`] backed by `firestore-rs`.
///
/// Connects cleanly to the Firestore Emulator when `FIRESTORE_EMULATOR_HOST` is set
/// (or an explicit `emulator_host` is supplied) and uses GCP Application Default
/// Credentials in Cloud Run.
#[derive(Clone)]
pub struct FirestoreRepository {
    db: FirestoreDb,
    /// See [`Self::thread_turn`].
    thread_turns: Arc<[Mutex<()>]>,
    /// Who may work, for the transactions that write a task.
    rules: WorkRules,
    /// See [`Self::pause_next`].
    #[cfg(any(test, feature = "test-hooks"))]
    held: Arc<std::sync::Mutex<Option<crate::memory_repo::Gate>>>,
    /// For tests: a request is about to wait for its turn.
    #[cfg(test)]
    queued: Arc<tokio::sync::Notify>,
}

/// How many threads of one server can be written at the same time, at most.
const THREAD_TURNS: usize = 64;

fn new_thread_turns() -> Arc<[Mutex<()>]> {
    (0..THREAD_TURNS).map(|_| Mutex::new(())).collect()
}

/// What a new message needs to know about its thread.
#[derive(serde::Deserialize)]
struct ThreadHead {
    #[serde(default)]
    last_message_at: Option<DateTime<Utc>>,
    /// Orders messages of the same time. Not part of [`Thread`].
    #[serde(default)]
    last_message_id: Option<String>,
    updated_at: DateTime<Utc>,
    #[serde(default)]
    project_id: Option<String>,
    /// Filled in by the client library when a document is read.
    #[serde(rename = "_firestore_updated")]
    stored_at: Option<DateTime<Utc>>,
}

/// What `create_task` found or staged.
enum Staged {
    New(Task),
    /// Stored before: nothing to write.
    Found(Task),
}

impl Staged {
    fn into_task(self) -> Task {
        match self {
            Self::New(task) | Self::Found(task) => task,
        }
    }
}

/// A thread with the time of its last write.
#[derive(serde::Deserialize)]
struct StoredThread {
    #[serde(rename = "_firestore_updated")]
    stored_at: Option<DateTime<Utc>>,
    #[serde(flatten)]
    thread: Thread,
}

/// Lets a write through only if the thread did not change since it was read.
/// The read takes no lock: writers of several servers do not wait for each
/// other, and the one that lost reads again.
fn unchanged_since(
    stored_at: Option<DateTime<Utc>>,
) -> Result<FirestoreWritePrecondition, DomainError> {
    stored_at
        .map(FirestoreWritePrecondition::UpdateTime)
        .ok_or_else(|| DomainError::Internal("a document without update_time".into()))
}

/// The fields of a thread that a message or a read writes. Only those named in
/// the field mask of the write are changed.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct ThreadPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    last_message_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_message_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
    #[serde(default)]
    unread_by: BTreeMap<String, bool>,
}

/// The field path of one user's flag. Quoted, because a uid may have dots and
/// other characters that a path reads as syntax.
fn unread_path(uid: &str) -> String {
    let uid = uid.replace('\\', "\\\\").replace('`', "\\`");
    format!("unread_by.`{uid}`")
}

impl FirestoreRepository {
    /// Connects to the database `database_id` of `project_id`.
    ///
    /// When `emulator_host` is `Some`, routes gRPC traffic to that emulator host
    /// (adding an `http://` scheme if omitted). Otherwise `firestore-rs` checks
    /// `FIRESTORE_EMULATOR_HOST` and falls back to production Firestore with ADC.
    pub async fn connect(
        project_id: impl Into<String>,
        database_id: &str,
        emulator_host: Option<&str>,
    ) -> Result<Self, DomainError> {
        crate::install_crypto_provider();
        let mut options =
            FirestoreDbOptions::new(project_id.into()).with_database_id(database_id.to_owned());
        let resolved_emulator = emulator_host
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var("FIRESTORE_EMULATOR_HOST")
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            });

        let db = if let Some(host) = resolved_emulator {
            let url = if host.starts_with("http://") || host.starts_with("https://") {
                host
            } else {
                format!("http://{host}")
            };
            options = options.with_firebase_api_url(url);
            let token_source = ExternalJwtFunctionSource::new(|| async {
                Ok(Token::new(
                    "Bearer".to_owned(),
                    SecretValue::from("owner".to_owned()),
                    Utc::now() + Duration::hours(24),
                ))
            });
            FirestoreDb::with_options_token_source(
                options,
                Vec::new(),
                TokenSourceType::ExternalSource(Box::new(token_source)),
            )
            .await
            .map_err(map_fs_err)?
        } else {
            FirestoreDb::with_options(options)
                .await
                .map_err(map_fs_err)?
        };
        Ok(Self::from_db(db))
    }

    /// Wraps an already-constructed [`FirestoreDb`].
    pub fn from_db(db: FirestoreDb) -> Self {
        Self {
            db,
            thread_turns: new_thread_turns(),
            rules: WorkRules::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            held: Arc::default(),
            #[cfg(test)]
            queued: Arc::default(),
        }
    }

    /// Waits until no other write of this thread runs in this server. The
    /// writes of a busy thread then do not abort each other until they give
    /// up; [`retry_contention`] is left for the writes of other servers. The
    /// first request of an existing agent takes its turn here too, by key hash.
    async fn thread_turn(&self, thread_id: &str) -> MutexGuard<'_, ()> {
        let mut hasher = DefaultHasher::new();
        thread_id.hash(&mut hasher);
        let turn = hasher.finish() % self.thread_turns.len() as u64;
        #[cfg(test)]
        self.queued.notify_one();
        self.thread_turns[turn as usize].lock().await
    }

    /// For tests: the next transaction that gets to a point where it can be
    /// held waits there: after it has read the status of a project, or, for the
    /// first request of a key, before it writes.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn pause_next(&self) -> crate::memory_repo::Gate {
        let gate = crate::memory_repo::Gate::default();
        *self.held.lock().expect("gate") = Some(gate.clone());
        gate
    }

    #[cfg(any(test, feature = "test-hooks"))]
    async fn hold_if_asked(&self) {
        let gate = self.held.lock().expect("gate").take();
        if let Some(gate) = gate {
            gate.hold().await;
        }
    }

    /// Returns a reference to the underlying [`FirestoreDb`].
    pub fn db(&self) -> &FirestoreDb {
        &self.db
    }

    fn thread_parent(&self, thread_id: &str) -> Result<String, DomainError> {
        self.db
            .parent_path(COL_THREADS, thread_id)
            .map(Into::into)
            .map_err(map_fs_err)
    }

    /// Starts a transaction and reads the task in it. For an agent, a task of
    /// another project is refused before that, so that its answer does not
    /// depend on writes of the task, and again inside. Whatever ends the call
    /// here also ends the transaction.
    async fn begin_task_tx(
        &self,
        task_id: &str,
        agent: Option<AgentScope<'_>>,
    ) -> Result<(FirestoreTransaction<'_>, FirestoreDb, Task), DomainError> {
        let checked = |found: Option<Task>| {
            let task = found.ok_or_else(|| DomainError::NotFound(format!("task {task_id}")))?;
            if let Some(agent) = agent {
                agent.ensure_task(&task)?;
            }
            Ok::<_, DomainError>(task)
        };
        if agent.is_some() {
            checked(read_in(&self.db, COL_TASKS, task_id).await?)?;
        }
        let (tx, tx_db) = self.begin_tx().await?;
        let read = async {
            let task = checked(read_in(&tx_db, COL_TASKS, task_id).await?)?;
            if let Some(agent) = agent {
                self.ensure_open_in(&tx_db, agent.project_id).await?;
            }
            Ok::<_, DomainError>(task)
        }
        .await;
        match read {
            Ok(task) => Ok((tx, tx_db, task)),
            Err(err) => {
                let _ = tx.rollback().await;
                Err(err)
            }
        }
    }

    /// Starts a transaction and reads the memory in it, which locks the document.
    async fn begin_memory_tx(
        &self,
        memory_id: &str,
    ) -> Result<(FirestoreTransaction<'_>, Option<MemoryEntry>), DomainError> {
        let tx = self.db.begin_transaction().await.map_err(map_fs_err)?;
        let tx_db =
            self.db
                .clone_with_consistency_selector(FirestoreConsistencySelector::Transaction(
                    tx.transaction_id().clone(),
                ));

        // Only a confirmed absence counts as new: any read error propagates.
        let read = tx_db
            .fluent()
            .select()
            .by_id_in(COL_MEMORIES)
            .obj::<MemoryEntry>()
            .one(memory_id)
            .await;
        match read {
            Ok(existing) => Ok((tx, existing)),
            Err(err) => {
                // Dropping the transaction would leave the document locked.
                let _ = tx.rollback().await;
                Err(map_fs_err(err))
            }
        }
    }

    /// One transaction of `put_memory`. The outer error is the store's, the inner
    /// one is the access rule's, so that only the former is retried.
    async fn try_put_memory(
        &self,
        actor: &MemoryActor,
        entry: MemoryEntry,
    ) -> Result<Result<MemoryEntry, DomainError>, DomainError> {
        let (mut tx, existing) = self.begin_memory_tx(&entry.id).await?;
        let staged = async {
            let entry = match authorize_memory_put(actor, existing.as_ref(), entry) {
                Ok(entry) => entry,
                Err(denied) => return Ok(End::Rollback(Err(denied))),
            };
            self.db
                .fluent()
                .update()
                .in_col(COL_MEMORIES)
                .precondition(FirestoreWritePrecondition::Exists(existing.is_some()))
                .document_id(&entry.id)
                .object(&entry)
                .add_to_transaction(&mut tx)
                .map_err(map_fs_err)?;
            Ok(End::Commit(Ok(entry)))
        }
        .await;
        end_tx(tx, staged).await
    }

    async fn try_delete_memory(
        &self,
        actor: &MemoryActor,
        memory_id: &str,
    ) -> Result<Result<(), DomainError>, DomainError> {
        let (mut tx, existing) = self.begin_memory_tx(memory_id).await?;
        let staged = async {
            let allowed = existing
                .ok_or_else(|| DomainError::NotFound(format!("memory {memory_id}")))
                .and_then(|existing| authorize_memory_delete(actor, &existing));
            if let Err(denied) = allowed {
                return Ok(End::Rollback(Err(denied)));
            }
            self.db
                .fluent()
                .delete()
                .from(COL_MEMORIES)
                .document_id(memory_id)
                .add_to_transaction(&mut tx)
                .map_err(map_fs_err)?;
            Ok(End::Commit(Ok(())))
        }
        .await;
        end_tx(tx, staged).await
    }

    fn user_parent(&self, uid: &str) -> Result<String, DomainError> {
        self.db
            .parent_path(COL_USERS, uid)
            .map(Into::into)
            .map_err(map_fs_err)
    }
}

const CONTENTION_ATTEMPTS: u32 = 6;
/// Upper bound of the first wait. It doubles each time, so all waits together
/// stay under 1.6 seconds.
const CONTENTION_WAIT_MS: u64 = 50;
/// The writes of a thread try more often: a busy one has several servers
/// writing it, and each attempt that loses means that another one got through.
const THREAD_ATTEMPTS: u32 = 16;
/// The waits of a thread write stop growing here, at 2.5 seconds in all.
const THREAD_WAIT_CAP_MS: u64 = 200;

/// The registration that holds a token.
#[derive(serde::Serialize, serde::Deserialize)]
struct TokenOwner {
    uid: String,
    device_id: String,
}

fn warn_owner_change(from: &str, to: &str) {
    if from != to {
        tracing::warn!(%from, %to, "a push token changed its owner");
    }
}

impl FirestoreRepository {
    async fn devices_with_token(
        &self,
        fcm_token: &str,
    ) -> Result<Vec<DeviceRegistration>, DomainError> {
        self.db
            .fluent()
            .select()
            .from(FirestoreQueryCollection::Group(vec![
                COL_DEVICES.to_owned(),
            ]))
            .all_descendants()
            .filter(|q| q.field("fcm_token").eq(fcm_token))
            .obj()
            .query()
            .await
            .map_err(map_fs_err)
    }

    async fn remove_old_records(
        &self,
        key: &str,
        reg: &DeviceRegistration,
    ) -> Result<(), DomainError> {
        let mut outcome = Ok(());
        for old in self.devices_with_token(&reg.fcm_token).await? {
            if old.id != key && (old.uid != reg.uid || old.id != reg.id) {
                warn_owner_change(&old.uid, &reg.uid);
                outcome = outcome.and(self.delete_device(&old.uid, &old.id).await);
            }
        }
        outcome
    }

    /// One transaction of `delete_device`. The owner of the token is forgotten
    /// only while it is this registration.
    async fn try_delete_device(&self, uid: &str, device_id: &str) -> Result<(), DomainError> {
        let parent = self.user_parent(uid)?;
        let mut tx = self.db.begin_transaction().await.map_err(map_fs_err)?;
        let tx_db =
            self.db
                .clone_with_consistency_selector(FirestoreConsistencySelector::Transaction(
                    tx.transaction_id().clone(),
                ));
        let owner = match tx_db
            .fluent()
            .select()
            .by_id_in(COL_DEVICE_TOKENS)
            .obj::<TokenOwner>()
            .one(device_id)
            .await
        {
            Ok(owner) => owner,
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(map_fs_err(err));
            }
        };

        let staged = (|| {
            self.db
                .fluent()
                .delete()
                .from(COL_DEVICES)
                .parent(&parent)
                .document_id(device_id)
                .add_to_transaction(&mut tx)
                .map_err(map_fs_err)?;
            if owner.is_some_and(|o| o.uid == uid && o.device_id == device_id) {
                self.db
                    .fluent()
                    .delete()
                    .from(COL_DEVICE_TOKENS)
                    .document_id(device_id)
                    .add_to_transaction(&mut tx)
                    .map_err(map_fs_err)?;
            }
            Ok(())
        })();
        if let Err(err) = staged {
            let _ = tx.rollback().await;
            return Err(err);
        }
        tx.commit().await.map(drop).map_err(map_fs_err)
    }

    /// One transaction of `upsert_device`: takes the token from its owner.
    async fn try_claim_token(
        &self,
        key: &str,
        reg: &DeviceRegistration,
    ) -> Result<(), DomainError> {
        let mut tx = self.db.begin_transaction().await.map_err(map_fs_err)?;
        let tx_db =
            self.db
                .clone_with_consistency_selector(FirestoreConsistencySelector::Transaction(
                    tx.transaction_id().clone(),
                ));
        let owner = match tx_db
            .fluent()
            .select()
            .by_id_in(COL_DEVICE_TOKENS)
            .obj::<TokenOwner>()
            .one(key)
            .await
        {
            Ok(owner) => owner,
            Err(err) => {
                // Dropping the transaction would leave the document locked.
                let _ = tx.rollback().await;
                return Err(map_fs_err(err));
            }
        };

        let staged = (|| {
            if let Some(old) = &owner
                && (old.uid != reg.uid || old.device_id != reg.id)
            {
                warn_owner_change(&old.uid, &reg.uid);
                self.db
                    .fluent()
                    .delete()
                    .from(COL_DEVICES)
                    .parent(&self.user_parent(&old.uid)?)
                    .document_id(&old.device_id)
                    .add_to_transaction(&mut tx)
                    .map_err(map_fs_err)?;
            }
            self.db
                .fluent()
                .update()
                .in_col(COL_DEVICES)
                .document_id(&reg.id)
                .parent(&self.user_parent(&reg.uid)?)
                .object(reg)
                .add_to_transaction(&mut tx)
                .map_err(map_fs_err)?;
            self.db
                .fluent()
                .update()
                .in_col(COL_DEVICE_TOKENS)
                .document_id(key)
                .object(&TokenOwner {
                    uid: reg.uid.clone(),
                    device_id: reg.id.clone(),
                })
                .add_to_transaction(&mut tx)
                .map(drop)
                .map_err(map_fs_err)
        })();
        if let Err(err) = staged {
            let _ = tx.rollback().await;
            return Err(err);
        }
        tx.commit().await.map(drop).map_err(map_fs_err)
    }
}

impl FirestoreRepository {
    /// One attempt of `update_thread`. Errors split as in `try_put_memory`.
    async fn try_update_thread(
        &self,
        thread_id: &str,
        req: UpdateThreadRequest,
        now: DateTime<Utc>,
    ) -> Result<Result<Thread, DomainError>, DomainError> {
        let stored = read_in::<StoredThread>(&self.db, COL_THREADS, thread_id).await?;
        let Some(StoredThread {
            stored_at,
            mut thread,
        }) = stored
        else {
            return Ok(Err(thread_not_found(thread_id)));
        };
        let fields: Vec<&str> = [
            ("title", req.title.is_some()),
            ("status", req.status.is_some()),
            ("active_agent_id", req.active_agent_id.is_some()),
            ("participants", req.participants.is_some()),
            ("updated_at", true),
            // As read: this fills in a thread from before projects.
            ("project_id", true),
        ]
        .into_iter()
        .filter_map(|(field, changed)| changed.then_some(field))
        .collect();
        apply_thread_update(&mut thread, req, now);
        self.db
            .fluent()
            .update()
            .fields(fields)
            .in_col(COL_THREADS)
            .precondition(unchanged_since(stored_at)?)
            .document_id(thread_id)
            .object(&thread)
            .execute::<Thread>()
            .await
            .map(Ok)
            .map_err(map_fs_err)
    }

    /// Writes this user's flag, so it needs no read. A thread from before
    /// projects also gets the default one, as with every write.
    async fn try_mark_thread_read(
        &self,
        thread_id: &str,
        uid: &str,
    ) -> Result<Thread, DomainError> {
        let patch = ThreadPatch {
            unread_by: BTreeMap::from([(uid.to_owned(), false)]),
            ..ThreadPatch::default()
        };
        let stored = self
            .db
            .fluent()
            .update()
            .fields([unread_path(uid)])
            .in_col(COL_THREADS)
            .precondition(FirestoreWritePrecondition::Exists(true))
            .document_id(thread_id)
            .object(&patch)
            .execute::<serde_json::Value>()
            .await
            .map_err(|err| match map_fs_err(err) {
                DomainError::NotFound(_) => thread_not_found(thread_id),
                err => err,
            })?;
        let without_project = stored["project_id"].as_str().is_none_or(str::is_empty);
        if without_project {
            self.set_default_project(COL_THREADS, thread_id).await?;
        }
        serde_json::from_value(stored)
            .map_err(|_| DomainError::Internal("a thread that cannot be read".into()))
    }

    /// Appends after the other writes of this thread in this server.
    async fn append_in_turn(
        &self,
        project_id: Option<&str>,
        msg: Message,
        unread_uids: &[String],
    ) -> Result<Message, DomainError> {
        let _turn = self.thread_turn(&msg.thread_id).await;
        retry_within(THREAD_ATTEMPTS, THREAD_WAIT_CAP_MS, || {
            self.try_append_message(project_id, &msg, unread_uids)
        })
        .await??;
        Ok(msg)
    }

    /// One transaction of `create_task`. Errors split as in `try_put_memory`.
    async fn try_create_task(&self, task: Task) -> Result<Result<Task, DomainError>, DomainError> {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = self.stage_task(&mut tx, &tx_db, task).await;
        match staged {
            Ok(Ok(Staged::New(task))) => {
                tx.commit().await.map_err(map_fs_err)?;
                Ok(Ok(task))
            }
            ended => {
                let _ = tx.rollback().await;
                ended.map(|refused| refused.map(Staged::into_task))
            }
        }
    }

    /// The reads and the write of `create_task`. The caller ends the
    /// transaction, whatever this returns.
    async fn stage_task(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        mut task: Task,
    ) -> Result<Result<Staged, DomainError>, DomainError> {
        if let Some(thread) = read_in::<Thread>(tx_db, COL_THREADS, &task.thread_id).await? {
            task.project_id = thread.project_id;
        }
        self.ensure_open_in(tx_db, &task.project_id).await?;
        // An attempt whose answer was lost may have stored the task already.
        let mut found = read_in::<Task>(tx_db, COL_TASKS, &task.id).await?;
        if found.is_none()
            && let Some(key) = task.idempotency_key.as_deref()
        {
            let same_key: Vec<Task> = tx_db
                .fluent()
                .select()
                .from(COL_TASKS)
                .filter(|q| {
                    q.for_all([
                        q.field("thread_id").eq(&task.thread_id),
                        q.field("idempotency_key").eq(key),
                    ])
                })
                .limit(1)
                .obj()
                .query()
                .await
                .map_err(map_fs_err)?;
            found = same_key.into_iter().next();
        }
        if let Some(found) = found {
            return Ok(Ok(Staged::Found(found)));
        }
        if let Some(assigned) = task
            .assigned_agent_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            let agent = if can_be_document_id(assigned) {
                read_in::<AgentProfile>(tx_db, COL_AGENTS, assigned).await?
            } else {
                None
            };
            if let Err(refused) = ensure_assignable(agent.as_ref(), &task.project_id) {
                return Ok(Err(refused));
            }
            if let Some(agent) = agent
                && let Err(refused) = self
                    .may_work_in(tx_db, &agent, Work::of(&task, true))
                    .await?
            {
                return Ok(Err(refused.for_person()));
            }
        }
        self.stage_new(tx, COL_TASKS, &task.id, &task)?;
        let agents = self.agents_for(tx_db, &task).await?;
        self.stage_run(tx, &task.id, &run_of(&task, &agents))?;
        Ok(Ok(Staged::New(task)))
    }

    async fn try_update_memory(
        &self,
        actor: &MemoryActor,
        entry: MemoryEntry,
    ) -> Result<Result<MemoryEntry, DomainError>, DomainError> {
        let id = entry.id.clone();
        let (mut tx, existing) = self.begin_memory_tx(&id).await?;
        let staged = async {
            let entry = match authorize_memory_update(actor, &id, existing.as_ref(), entry) {
                Ok(entry) => entry,
                Err(denied) => return Ok(End::Rollback(Err(denied))),
            };
            self.db
                .fluent()
                .update()
                .in_col(COL_MEMORIES)
                .precondition(FirestoreWritePrecondition::Exists(true))
                .document_id(&id)
                .object(&entry)
                .add_to_transaction(&mut tx)
                .map_err(map_fs_err)?;
            Ok(End::Commit(Ok(entry)))
        }
        .await;
        end_tx(tx, staged).await
    }

    /// One attempt of `append_message`: one commit of the message and of the
    /// fields of its thread that it changes. The preview stays with a newer
    /// message.
    async fn try_append_message(
        &self,
        project_id: Option<&str>,
        msg: &Message,
        unread_uids: &[String],
    ) -> Result<Result<(), DomainError>, DomainError> {
        let parent = self.thread_parent(&msg.thread_id)?;
        let Some(head) = read_in::<ThreadHead>(&self.db, COL_THREADS, &msg.thread_id).await? else {
            return Ok(Err(thread_not_found(&msg.thread_id)));
        };
        // Of this read: the write below fails if the thread changed since.
        if let Some(own) = project_id
            && !same_project(head.project_id.as_deref().unwrap_or_default(), own)
        {
            return Ok(Err(thread_not_found(&msg.thread_id)));
        }

        // Written even when it does not change: the mask is then never empty,
        // which would replace the whole thread.
        let mut patch = ThreadPatch {
            updated_at: Some(head.updated_at.max(msg.created_at)),
            ..ThreadPatch::default()
        };
        let mut fields = vec!["updated_at".to_owned()];
        if head.project_id.is_none_or(|id| id.is_empty()) {
            patch.project_id = Some(DEFAULT_PROJECT_ID.to_owned());
            fields.push("project_id".to_owned());
        }
        let stored = head
            .last_message_at
            .map(|at| (at, head.last_message_id.as_deref().unwrap_or_default()));
        if stored.is_none_or(|stored| stored <= (msg.created_at, msg.id.as_str())) {
            patch.last_message_at = Some(msg.created_at);
            patch.last_message_preview = Some(truncate_fcm_text(&msg.content, PREVIEW_MAX_BYTES));
            patch.last_message_id = Some(msg.id.clone());
            fields.extend(
                ["last_message_at", "last_message_preview", "last_message_id"].map(str::to_owned),
            );
        }
        for uid in unread_uids {
            if patch.unread_by.insert(uid.clone(), true).is_none() {
                fields.push(unread_path(uid));
            }
        }

        let unchanged = unchanged_since(head.stored_at)?;
        let mut tx = self.db.begin_transaction().await.map_err(map_fs_err)?;
        let staged = async {
            self.db
                .fluent()
                .update()
                .in_col(COL_MESSAGES)
                .document_id(&msg.id)
                .parent(&parent)
                .object(msg)
                .add_to_transaction(&mut tx)
                .map_err(map_fs_err)?;
            self.db
                .fluent()
                .update()
                .fields(fields)
                .in_col(COL_THREADS)
                .precondition(unchanged)
                .document_id(&msg.thread_id)
                .object(&patch)
                .add_to_transaction(&mut tx)
                .map_err(map_fs_err)?;
            Ok(End::Commit(Ok(())))
        }
        .await;
        end_tx(tx, staged).await
    }
}

fn thread_not_found(thread_id: &str) -> DomainError {
    DomainError::NotFound(format!("thread {thread_id}"))
}

/// Reruns a transaction that lost to a concurrent one.
///
/// `attempt` reports a lost transaction as [`DomainError::Conflict`]; what the
/// access rules refuse belongs in `T`, so that it is never retried. The waits are
/// random: writers that collided would otherwise collide again. When every
/// attempt is lost, the error is [`DomainError::Busy`].
async fn retry_contention<T, F, Fut>(attempt: F) -> Result<T, DomainError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, DomainError>>,
{
    retry_within(CONTENTION_ATTEMPTS, u64::MAX, attempt).await
}

/// [`retry_contention`] with another number of attempts and a longest wait.
async fn retry_within<T, F, Fut>(
    attempts: u32,
    longest_wait_ms: u64,
    mut attempt: F,
) -> Result<T, DomainError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, DomainError>>,
{
    let mut window = CONTENTION_WAIT_MS;
    let mut tried = 1;
    loop {
        match attempt().await {
            Err(DomainError::Conflict(lost)) if tried == attempts => {
                tracing::warn!(attempts = tried, error = %lost, "gave up on a contended write");
                return Err(DomainError::Busy(
                    "nothing was written; try again later".into(),
                ));
            }
            Err(DomainError::Conflict(_)) => {
                let wait = Uuid::new_v4().as_u128() % u128::from(window + 1);
                tokio::time::sleep(std::time::Duration::from_millis(wait as u64)).await;
                window = (window * 2).min(longest_wait_ms);
                tried += 1;
            }
            outcome => return outcome,
        }
    }
}

/// Maps a store error to its kind. The store's own text names internal
/// resources, so it goes to the log and never into the error.
fn map_fs_err(err: FirestoreError) -> DomainError {
    let kind: fn(String) -> DomainError = match &err {
        FirestoreError::DatabaseError(db_err) => {
            // The crate writes `FailedPrecondition`, gRPC `FAILED_PRECONDITION`.
            let code = db_err.public.code.to_ascii_uppercase().replace('_', "");
            if code.contains("NOTFOUND") {
                DomainError::NotFound
            } else if code.contains("FAILEDPRECONDITION") && db_err.details.contains("index") {
                // A query without its index: a fault of the deployment.
                DomainError::Internal
            } else if code.contains("ALREADYEXISTS")
                || code.contains("ABORTED")
                || code.contains("FAILEDPRECONDITION")
                // A transaction that lost a lock may only be reported as
                // closed by its next request, as an invalid argument.
                || (code.contains("INVALIDARGUMENT")
                    && db_err.details.contains("Transaction is invalid or closed"))
            {
                DomainError::Conflict
            } else if code.contains("INVALIDARGUMENT") {
                DomainError::InvalidInput
            } else {
                // Includes `PermissionDenied` and `Unauthenticated`: they are
                // about the server's access to the store, not the caller's.
                DomainError::Internal
            }
        }
        FirestoreError::DataConflictError(_) => DomainError::Conflict,
        FirestoreError::DataNotFoundError(_) => DomainError::NotFound,
        FirestoreError::InvalidParametersError(_) => DomainError::InvalidInput,
        _ => DomainError::Internal,
    };
    let mut shown = kind("the store refused the request".to_owned());
    if let DomainError::NotFound(what) = &mut shown {
        "the requested item".clone_into(what);
    }
    // The text of the store names documents, some of which are key hashes.
    let text = err.to_string();
    let text = redact_hashes(&text);
    match shown {
        // Expected under concurrent writes; the caller retries or reports it.
        DomainError::Conflict(_) | DomainError::NotFound(_) => {
            tracing::debug!(error = %text, "store error");
        }
        _ => tracing::warn!(error = %text, "store error"),
    }
    shown
}

/// Without its record a registered agent has no work.
fn missing_agent(agent_id: &str) -> Result<(), Refusal> {
    if ember_domain::is_registered_id(agent_id) {
        Err(Refusal::Revoked)
    } else {
        Ok(())
    }
}

#[async_trait]
impl Repository for FirestoreRepository {
    // -------------------------------------------------------------------------
    // Agents & Secrets
    // -------------------------------------------------------------------------

    async fn create_agent(
        &self,
        profile: AgentProfile,
        secret: AgentSecret,
    ) -> Result<AgentProfile, DomainError> {
        retry_contention(|| self.try_create_agent(&profile, &secret)).await?
    }

    async fn get_agent(&self, agent_id: &str) -> Result<AgentProfile, DomainError> {
        self.db
            .fluent()
            .select()
            .by_id_in(COL_AGENTS)
            .obj::<AgentProfile>()
            .one(agent_id)
            .await
            .map_err(map_fs_err)?
            .ok_or_else(|| DomainError::NotFound(format!("agent {agent_id}")))
    }

    async fn get_agent_by_slug(&self, slug: &str) -> Result<Option<AgentProfile>, DomainError> {
        let mut results: Vec<AgentProfile> = self
            .db
            .fluent()
            .select()
            .from(COL_AGENTS)
            .filter(|q| q.field("slug").eq(slug))
            .limit(1)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        Ok(results.pop())
    }

    async fn find_agents_by_slugs(
        &self,
        slugs: &[String],
    ) -> Result<Vec<AgentProfile>, DomainError> {
        if slugs.is_empty() {
            return Ok(Vec::new());
        }
        self.db
            .fluent()
            .select()
            .from(COL_AGENTS)
            .filter(|q| q.field("slug").is_in(slugs.to_vec()))
            .obj()
            .query()
            .await
            .map_err(map_fs_err)
    }

    async fn list_agents(&self) -> Result<Vec<AgentProfile>, DomainError> {
        let mut agents: Vec<AgentProfile> = self
            .db
            .fluent()
            .select()
            .from(COL_AGENTS)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        agents.sort_by_key(|a| a.created_at);
        Ok(agents)
    }

    async fn find_agent_by_key_hash(
        &self,
        key_hash: &str,
    ) -> Result<Option<(AgentProfile, AgentSecret)>, DomainError> {
        let secrets: Vec<AgentSecret> = self
            .db
            .fluent()
            .select()
            .from(COL_AGENT_SECRETS)
            .filter(|q| q.field("key_hash").eq(key_hash))
            .limit(1)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        for secret in secrets {
            if verify_hash_ct(&secret.key_hash, key_hash) {
                let profile = self.get_agent(&secret.agent_id).await?;
                return Ok(Some((profile, secret)));
            }
        }
        Ok(None)
    }

    async fn authenticate_agent_key(&self, key_hash: &str) -> Result<AgentProfile, DomainError> {
        self.authenticate(key_hash).await
    }

    async fn agent_ids(&self) -> Result<Vec<String>, DomainError> {
        self.every_agent_id().await
    }

    async fn adopt_agent_key(
        &self,
        agent_id: &str,
        dry_run: bool,
    ) -> Result<KeyAdoption, DomainError> {
        retry_contention(|| self.try_backfill_key(agent_id, dry_run)).await
    }

    async fn set_agent_keys_mark(&self, at: Option<DateTime<Utc>>) -> Result<(), DomainError> {
        self.write_keys_mark(at).await
    }

    async fn agent_keys_complete(&self) -> Result<bool, DomainError> {
        self.read_keys_mark().await
    }

    async fn rotate_agent_key_as(
        &self,
        agent_id: &str,
        uid: &str,
        new_secret: AgentSecret,
    ) -> Result<AgentProfile, DomainError> {
        retry_contention(|| self.try_rotate_agent_key_between(agent_id, uid, &new_secret, async {}))
            .await?
    }

    fn with_rules(&self, rules: WorkRules) -> Arc<dyn Repository> {
        Arc::new(Self {
            rules,
            ..self.clone()
        })
    }

    async fn revoke_agent_as(
        &self,
        agent_id: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Result<AgentProfile, DomainError> {
        retry_contention(|| self.try_revoke_agent_between(agent_id, uid, now, async {})).await?
    }

    async fn mark_mentions_read(
        &self,
        agent_id: &str,
        read_up_to: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        // Only this field: the rest of the record may have changed since the poll.
        self.db
            .fluent()
            .update()
            .fields(["mentions_read_at"])
            .in_col(COL_AGENTS)
            .precondition(FirestoreWritePrecondition::Exists(true))
            .document_id(agent_id)
            .object(&MentionCursor {
                mentions_read_at: read_up_to,
            })
            .execute::<serde_json::Value>()
            .await
            .map(drop)
            .map_err(map_fs_err)
    }

    async fn put_presence(
        &self,
        agent_id: &str,
        presence: AgentPresence,
    ) -> Result<(), DomainError> {
        // A field of the mask that is absent is removed; other fields stay.
        self.db
            .fluent()
            .update()
            .fields(["last_seen_at", "state", "slots"])
            .in_col(COL_AGENT_PRESENCE)
            .document_id(agent_id)
            .object(&StoredPresence::from(presence))
            .execute::<StoredPresence>()
            .await
            .map(drop)
            .map_err(map_fs_err)
    }

    async fn get_presence(&self, agent_id: &str) -> Result<Option<AgentPresence>, DomainError> {
        let stored: Option<StoredPresence> =
            read_in(&self.db, COL_AGENT_PRESENCE, agent_id).await?;
        Ok(stored.map(Into::into))
    }

    async fn list_presence(&self) -> Result<HashMap<String, AgentPresence>, DomainError> {
        let stored: Vec<StoredPresence> = self
            .db
            .fluent()
            .select()
            .from(COL_AGENT_PRESENCE)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        Ok(stored
            .into_iter()
            .filter_map(|doc| Some((doc.id.clone()?, doc.into())))
            .collect())
    }

    async fn get_task_run(&self, task_id: &str) -> Result<Option<TaskRun>, DomainError> {
        let stored: Option<StoredRun> = read_in(&self.db, COL_TASK_RUNS, task_id).await?;
        Ok(stored.map(|stored| stored.run()))
    }

    // -------------------------------------------------------------------------
    // Threads & Messages
    // -------------------------------------------------------------------------

    async fn create_thread(&self, thread: Thread) -> Result<Thread, DomainError> {
        self.db
            .fluent()
            .insert()
            .into(COL_THREADS)
            .document_id(&thread.id)
            .object(&thread)
            .execute::<Thread>()
            .await
            .map_err(map_fs_err)
    }

    async fn get_thread(&self, thread_id: &str) -> Result<Thread, DomainError> {
        self.db
            .fluent()
            .select()
            .by_id_in(COL_THREADS)
            .obj::<Thread>()
            .one(thread_id)
            .await
            .map_err(map_fs_err)?
            .ok_or_else(|| DomainError::NotFound(format!("thread {thread_id}")))
    }

    async fn list_threads(&self) -> Result<Vec<Thread>, DomainError> {
        let mut threads: Vec<Thread> = self
            .db
            .fluent()
            .select()
            .from(COL_THREADS)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        threads.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        Ok(threads)
    }

    async fn update_thread(
        &self,
        thread_id: &str,
        req: UpdateThreadRequest,
        now: DateTime<Utc>,
    ) -> Result<Thread, DomainError> {
        let _turn = self.thread_turn(thread_id).await;
        retry_within(THREAD_ATTEMPTS, THREAD_WAIT_CAP_MS, || {
            self.try_update_thread(thread_id, req.clone(), now)
        })
        .await?
    }

    async fn mark_thread_read(&self, thread_id: &str, uid: &str) -> Result<Thread, DomainError> {
        let _turn = self.thread_turn(thread_id).await;
        retry_within(THREAD_ATTEMPTS, THREAD_WAIT_CAP_MS, || {
            self.try_mark_thread_read(thread_id, uid)
        })
        .await
    }

    async fn append_message(
        &self,
        msg: Message,
        unread_uids: &[String],
    ) -> Result<Message, DomainError> {
        self.append_in_turn(None, msg, unread_uids).await
    }

    async fn append_message_in(
        &self,
        project_id: &str,
        msg: Message,
        unread_uids: &[String],
    ) -> Result<Message, DomainError> {
        self.append_in_turn(Some(project_id), msg, unread_uids)
            .await
    }

    async fn list_messages(
        &self,
        thread_id: &str,
        limit: usize,
    ) -> Result<Vec<Message>, DomainError> {
        // Verify thread exists first so callers get 404 on unknown thread.
        let _ = self.get_thread(thread_id).await?;
        let parent = self.thread_parent(thread_id)?;
        let mut builder = self
            .db
            .fluent()
            .select()
            .from(COL_MESSAGES)
            .parent(&parent)
            .order_by([("created_at", FirestoreQueryDirection::Descending)]);
        if limit > 0 {
            builder = builder.limit(limit as u32);
        }
        let mut msgs: Vec<Message> = builder.obj().query().await.map_err(map_fs_err)?;
        msgs.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        Ok(msgs)
    }

    async fn list_recent_mentions(
        &self,
        agent_slug: &str,
        since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<Message>, DomainError> {
        let slug_lower = agent_slug.to_ascii_lowercase();
        // `created_at` is stored as RFC 3339 text with a varying number of
        // decimals, so the store compares whole seconds and the exact cutoff is
        // applied below. See `docs/design/firestore-queries.md`.
        let since_second = since.map(|cutoff| cutoff.format("%Y-%m-%dT%H:%M:%S").to_string());
        let mut builder = self
            .db
            .fluent()
            .select()
            .from(FirestoreQueryCollection::Group(vec![
                COL_MESSAGES.to_owned(),
            ]))
            .all_descendants()
            .filter(|q| {
                q.for_all([
                    q.field("mentions").array_contains(&slug_lower),
                    since_second
                        .as_ref()
                        .and_then(|second| q.field("created_at").greater_than_or_equal(second)),
                ])
            })
            .order_by([("created_at", FirestoreQueryDirection::Descending)]);
        if limit > 0 {
            builder = builder.limit(limit as u32);
        }
        let mut msgs: Vec<Message> = builder.obj().query().await.map_err(map_fs_err)?;
        if let Some(cutoff) = since {
            msgs.retain(|m| m.created_at > cutoff);
        }
        msgs.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(msgs)
    }

    // -------------------------------------------------------------------------
    // Tasks
    // -------------------------------------------------------------------------

    async fn create_task(&self, task: Task) -> Result<Task, DomainError> {
        retry_contention(|| self.try_create_task(task.clone())).await?
    }

    async fn get_task(&self, task_id: &str) -> Result<Task, DomainError> {
        self.db
            .fluent()
            .select()
            .by_id_in(COL_TASKS)
            .obj::<Task>()
            .one(task_id)
            .await
            .map_err(map_fs_err)?
            .ok_or_else(|| DomainError::NotFound(format!("task {task_id}")))
    }

    async fn tasks_of_agent(&self, agent_id: &str) -> Result<Vec<Task>, DomainError> {
        let documents = self
            .db
            .fluent()
            .select()
            .from(COL_TASKS)
            .filter(|q| q.field("assigned_agent_id").eq(agent_id))
            .query()
            .await
            .map_err(map_fs_err)?;
        Ok(Self::readable(COL_TASKS, documents))
    }

    async fn list_tasks(
        &self,
        status: Option<TaskStatus>,
        thread_id: Option<&str>,
    ) -> Result<Vec<Task>, DomainError> {
        let mut tasks: Vec<Task> = self
            .db
            .fluent()
            .select()
            .from(COL_TASKS)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        tasks.retain(|t| {
            status.is_none_or(|s| t.status == s) && thread_id.is_none_or(|tid| t.thread_id == tid)
        });
        tasks.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(tasks)
    }

    async fn poll_claimable_tasks(
        &self,
        agent: &AgentProfile,
        now: DateTime<Utc>,
    ) -> Result<Polled, DomainError> {
        let records: Vec<StoredRun> = self
            .db
            .fluent()
            .select()
            .from(COL_TASK_RUNS)
            .filter(|q| {
                q.for_all([
                    q.field("poll_keys").array_contains(&agent.id),
                    q.field("claimable_at")
                        .less_than_or_equal(FirestoreTimestamp(now)),
                ])
            })
            .order_by([("claimable_at", FirestoreQueryDirection::Ascending)])
            .limit(POLL_TASK_LIMIT as u32)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        // A query costs one read at least.
        let mut polled = Polled {
            documents_read: records.len().max(1),
            tasks: Vec::new(),
        };
        for record in records {
            let Some(id) = record.id.as_deref() else {
                continue;
            };
            polled.documents_read += 1;
            // The record only finds the task, which says what is true.
            match read_in::<Task>(&self.db, COL_TASKS, id).await? {
                Some(task) if may_take(&task, agent) => {
                    self.correct_record(id, &record, &task, now).await;
                    if is_claimable_at(&task, now) {
                        polled.tasks.push(task);
                    }
                }
                _ => self.drop_poll_key(id, &record, &agent.id).await,
            }
        }
        polled.tasks.sort_by_key(|a| a.created_at);
        Ok(polled)
    }

    async fn claim_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        lease_secs: u64,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let (tx, tx_db, mut task) = self.begin_task_tx(task_id, Some(agent)).await?;

        match self.rule_for(&tx_db, agent.id, Work::of(&task, true)).await {
            Ok(Ok(())) => {}
            Ok(Err(refused)) => {
                let _ = tx.rollback().await;
                return Err(refused.for_claim(task_id));
            }
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(err);
            }
        }
        if let Err(err) = can_claim_task(&task, agent.id, now) {
            let _ = tx.rollback().await;
            return Err(err);
        }

        let clamped = clamp_lease_secs(Some(lease_secs));
        task.status = TaskStatus::Running;
        task.claimed_by_agent_id = Some(agent.id.to_owned());
        task.lease_expires_at = Some(now + Duration::seconds(clamped as i64));
        task.updated_at = now;

        self.commit_task(tx, &tx_db, task).await
    }

    async fn checkpoint_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: CheckpointTaskRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let (tx, tx_db, mut task) = self.begin_task_tx(task_id, Some(agent)).await?;

        if let Err(err) = ensure_running_by(&task, agent.id) {
            let _ = tx.rollback().await;
            return Err(err);
        }
        match self.rule_for(&tx_db, agent.id, Work::of(&task, true)).await {
            Ok(Ok(())) => {}
            Ok(Err(refused)) => {
                let _ = tx.rollback().await;
                return Err(refused.for_running(task_id));
            }
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(err);
            }
        }
        let next_step = match validate_next_step(&task) {
            Ok(step) => step,
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(err);
            }
        };

        task.step_count = next_step;
        if let Some(cp) = req.checkpoint_state {
            task.checkpoint_state = Some(cp);
        }
        let lease = clamp_lease_secs(req.lease_secs);
        task.lease_expires_at = Some(now + Duration::seconds(lease as i64));
        task.updated_at = now;

        self.commit_task(tx, &tx_db, task).await
    }

    async fn request_task_approval(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: AskApprovalRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let (tx, tx_db, mut task) = self.begin_task_tx(task_id, Some(agent)).await?;

        if let Err(err) = ensure_running_by(&task, agent.id) {
            let _ = tx.rollback().await;
            return Err(err);
        }

        match self.rule_for(&tx_db, agent.id, Work::of(&task, true)).await {
            Ok(Ok(())) => {}
            Ok(Err(refused)) => {
                let _ = tx.rollback().await;
                return Err(refused.for_running(task_id));
            }
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(err);
            }
        }
        task.status = TaskStatus::WaitingApproval;
        task.lease_expires_at = None;
        task.approval_request = Some(ApprovalRequest {
            summary: req.summary,
            action_type: req.action_type,
            payload: req.payload,
            requested_at: now,
        });
        task.updated_at = now;

        self.commit_task(tx, &tx_db, task).await
    }

    async fn decide_task_approval(
        &self,
        task_id: &str,
        decided_by: &str,
        req: DecideApprovalRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let (tx, tx_db, mut task) = self.begin_task_tx(task_id, None).await?;

        // Only an approval leaves the task open.
        if req.approved
            && let Err(refused) = self.ensure_open_in(&tx_db, &task.project_id).await
        {
            let _ = tx.rollback().await;
            return Err(refused);
        }
        if task.status != TaskStatus::WaitingApproval {
            let _ = tx.rollback().await;
            return Err(DomainError::Conflict(format!(
                "task {task_id} is in status {:?}, expected WaitingApproval",
                task.status
            )));
        }

        if req.approved
            && let Some(agent_id) = task
                .claimed_by_agent_id
                .as_deref()
                .or(task.assigned_agent_id.as_deref())
        {
            let work = Work {
                assigned: Some(agent_id),
                started_by: Some(decided_by),
                ..Work::of(&task, true)
            };
            let checked = async {
                match read_in::<AgentProfile>(&tx_db, COL_AGENTS, agent_id).await? {
                    Some(agent) => self.may_work_in(&tx_db, &agent, work).await,
                    None => Ok(missing_agent(agent_id)),
                }
            }
            .await;
            match checked {
                Ok(Ok(())) => {}
                Ok(Err(refused)) => {
                    let _ = tx.rollback().await;
                    return Err(refused.for_person());
                }
                Err(err) => {
                    let _ = tx.rollback().await;
                    return Err(err);
                }
            }
        }

        task.approval_decision = Some(ApprovalDecision {
            approved: req.approved,
            decided_by: decided_by.to_owned(),
            comment: req.comment,
            decided_at: now,
        });
        if req.approved {
            task.assigned_agent_id = task
                .claimed_by_agent_id
                .clone()
                .or_else(|| task.assigned_agent_id.clone());
            task.started_by_uid = Some(decided_by.to_owned());
            task.status = TaskStatus::Queued;
        } else {
            task.status = TaskStatus::Cancelled;
        }
        task.claimed_by_agent_id = None;
        task.lease_expires_at = None;
        task.updated_at = now;

        self.commit_task(tx, &tx_db, task).await
    }

    async fn complete_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: CompleteTaskRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let (tx, tx_db, mut task) = self.begin_task_tx(task_id, Some(agent)).await?;

        if let Err(err) = ensure_running_by(&task, agent.id) {
            let _ = tx.rollback().await;
            return Err(err);
        }

        task.status = TaskStatus::Completed;
        task.result_summary = Some(req.result_summary);
        task.artifact_ids = req.artifact_ids;
        task.lease_expires_at = None;
        task.updated_at = now;

        self.commit_task(tx, &tx_db, task).await
    }

    async fn fail_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: FailTaskRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let (tx, tx_db, mut task) = self.begin_task_tx(task_id, Some(agent)).await?;

        if let Err(err) = ensure_running_by(&task, agent.id) {
            let _ = tx.rollback().await;
            return Err(err);
        }

        task.status = TaskStatus::Failed;
        task.error_msg = Some(req.error_msg);
        task.lease_expires_at = None;
        task.updated_at = now;

        self.commit_task(tx, &tx_db, task).await
    }

    async fn cancel_task(&self, task_id: &str, now: DateTime<Utc>) -> Result<Task, DomainError> {
        let (tx, tx_db, mut task) = self.begin_task_tx(task_id, None).await?;

        if task.status.is_terminal() {
            let _ = tx.rollback().await;
            return Err(DomainError::Conflict(format!(
                "task {task_id} is already in terminal status {:?}",
                task.status
            )));
        }

        task.status = TaskStatus::Cancelled;
        task.claimed_by_agent_id = None;
        task.lease_expires_at = None;
        task.updated_at = now;

        self.commit_task(tx, &tx_db, task).await
    }

    // -------------------------------------------------------------------------
    // Memories
    // -------------------------------------------------------------------------

    async fn put_memory(
        &self,
        actor: &MemoryActor,
        entry: MemoryEntry,
    ) -> Result<MemoryEntry, DomainError> {
        retry_contention(|| self.try_put_memory(actor, entry.clone())).await?
    }

    async fn get_memory(&self, memory_id: &str) -> Result<Option<MemoryEntry>, DomainError> {
        read_in(&self.db, COL_MEMORIES, memory_id).await
    }

    async fn update_memory(
        &self,
        actor: &MemoryActor,
        entry: MemoryEntry,
    ) -> Result<MemoryEntry, DomainError> {
        retry_contention(|| self.try_update_memory(actor, entry.clone())).await?
    }

    async fn query_memories(
        &self,
        actor: &MemoryActor,
        query: &MemoryQuery,
    ) -> Result<Vec<MemoryEntry>, DomainError> {
        let entries: Vec<MemoryEntry> = self
            .db
            .fluent()
            .select()
            .from(COL_MEMORIES)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        Ok(filter_memories(entries, actor, query))
    }

    async fn delete_memory(&self, actor: &MemoryActor, memory_id: &str) -> Result<(), DomainError> {
        retry_contention(|| self.try_delete_memory(actor, memory_id)).await?
    }

    // -------------------------------------------------------------------------
    // Devices
    // -------------------------------------------------------------------------

    async fn upsert_device(
        &self,
        reg: DeviceRegistration,
    ) -> Result<DeviceRegistration, DomainError> {
        let key = device_id_for_token(&reg.fcm_token);
        // Records from before ids came from the token. Those with such an id are
        // left to the transaction: removing them here could undo a concurrent one.
        // Best effort: the transaction alone keeps the token with one owner, and
        // this query fails where its index is missing.
        if let Err(err) = self.remove_old_records(&key, &reg).await {
            tracing::warn!(uid = %reg.uid, %err, "old registrations of a token were not removed");
        }
        retry_contention(|| self.try_claim_token(&key, &reg)).await?;
        Ok(reg)
    }

    async fn list_devices_for_users(
        &self,
        uids: &[String],
    ) -> Result<Vec<DeviceRegistration>, DomainError> {
        let mut all = Vec::new();
        for uid in uids {
            let parent = self.user_parent(uid)?;
            let mut devs: Vec<DeviceRegistration> = self
                .db
                .fluent()
                .select()
                .from(COL_DEVICES)
                .parent(&parent)
                .obj()
                .query()
                .await
                .map_err(map_fs_err)?;
            all.append(&mut devs);
        }
        Ok(all)
    }

    async fn delete_device(&self, uid: &str, device_id: &str) -> Result<(), DomainError> {
        retry_contention(|| self.try_delete_device(uid, device_id)).await
    }

    async fn delete_device_by_token(&self, fcm_token: &str) -> Result<(), DomainError> {
        let matches = self.devices_with_token(fcm_token).await?;
        // One failure does not keep the other stale records.
        let mut outcome = Ok(());
        for dev in matches {
            outcome = outcome.and(self.delete_device(&dev.uid, &dev.id).await);
        }
        outcome
    }
}

/// The fields of a run record that follow from its task. A write changes only
/// these: a later version keeps the claim of a run in the same document.
const RUN_FIELDS: [&str; 4] = ["project_id", "status", "poll_keys", "claimable_at"];

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredRun {
    #[serde(default, rename = "_firestore_id", skip_serializing)]
    id: Option<String>,
    #[serde(default, rename = "_firestore_updated", skip_serializing)]
    stored_at: Option<DateTime<Utc>>,
    project_id: String,
    status: TaskStatus,
    #[serde(default)]
    poll_keys: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "firestore::serialize_as_optional_timestamp"
    )]
    claimable_at: Option<DateTime<Utc>>,
    /// Of a claim of a later version. Never written here.
    #[serde(
        default,
        skip_serializing,
        with = "firestore::serialize_as_optional_timestamp"
    )]
    lease_expires_at: Option<DateTime<Utc>>,
}

impl From<&TaskRun> for StoredRun {
    fn from(run: &TaskRun) -> Self {
        Self {
            id: None,
            stored_at: None,
            project_id: run.project_id.clone(),
            status: run.status,
            poll_keys: run.poll_keys.clone(),
            claimable_at: run.claimable_at,
            lease_expires_at: None,
        }
    }
}

impl StoredRun {
    fn run(&self) -> TaskRun {
        TaskRun {
            project_id: self.project_id.clone(),
            status: self.status,
            poll_keys: self.poll_keys.clone(),
            claimable_at: self.claimable_at,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredPresence {
    #[serde(default, rename = "_firestore_id", skip_serializing)]
    id: Option<String>,
    #[serde(with = "firestore::serialize_as_timestamp")]
    last_seen_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<PollState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    slots: Option<u8>,
}

impl From<AgentPresence> for StoredPresence {
    fn from(presence: AgentPresence) -> Self {
        Self {
            id: None,
            last_seen_at: presence.last_seen_at,
            state: presence.state,
            slots: presence.slots,
        }
    }
}

impl From<StoredPresence> for AgentPresence {
    fn from(stored: StoredPresence) -> Self {
        Self {
            last_seen_at: stored.last_seen_at,
            state: stored.state,
            slots: stored.slots,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct MentionCursor {
    mentions_read_at: DateTime<Utc>,
}

impl FirestoreRepository {
    /// The rule of section 8.3 for `agent`, with its machine read in the
    /// transaction of `tx_db`.
    async fn may_work_in(
        &self,
        tx_db: &FirestoreDb,
        agent: &AgentProfile,
        work: Work<'_>,
    ) -> Result<Result<(), Refusal>, DomainError> {
        let machine = match agent.machine_id.as_deref() {
            Some(id) if can_be_document_id(id) => {
                read_in::<Machine>(tx_db, enrollment::COL_MACHINES, id).await?
            }
            _ => None,
        };
        Ok(may_work(&self.rules, agent, machine.as_ref(), work))
    }

    /// The same for a claim or a running one, which reads the agent only if
    /// something could refuse it.
    async fn rule_for(
        &self,
        tx_db: &FirestoreDb,
        agent_id: &str,
        work: Work<'_>,
    ) -> Result<Result<(), Refusal>, DomainError> {
        if !must_read_agent(&self.rules, agent_id) || !can_be_document_id(agent_id) {
            return Ok(Ok(()));
        }
        match read_in::<AgentProfile>(tx_db, COL_AGENTS, agent_id).await? {
            Some(agent) => self.may_work_in(tx_db, &agent, work).await,
            None => Ok(missing_agent(agent_id)),
        }
    }

    /// The agents that could be in the `poll_keys` of `task`, read in the
    /// transaction of `tx_db`.
    async fn agents_for(
        &self,
        tx_db: &FirestoreDb,
        task: &Task,
    ) -> Result<Vec<AgentProfile>, DomainError> {
        if task.status.is_terminal() {
            return Ok(Vec::new());
        }
        match task.assigned_agent_id.as_deref() {
            Some(id) if can_be_document_id(id) => {
                Ok(read_in(tx_db, COL_AGENTS, id).await?.into_iter().collect())
            }
            Some(_) => Ok(Vec::new()),
            // By status alone: an agent from before projects has no field.
            None => tx_db
                .fluent()
                .select()
                .from(COL_AGENTS)
                .filter(|q| q.field("status").eq("active"))
                .obj()
                .query()
                .await
                .map_err(map_fs_err),
        }
    }

    fn stage_run(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        task_id: &str,
        run: &TaskRun,
    ) -> Result<(), DomainError> {
        self.db
            .fluent()
            .update()
            .fields(RUN_FIELDS)
            .in_col(COL_TASK_RUNS)
            .document_id(task_id)
            .object(&StoredRun::from(run))
            .add_to_transaction(tx)
            .map(drop)
            .map_err(map_fs_err)
    }

    async fn stage_task_write(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        task: &Task,
    ) -> Result<(), DomainError> {
        let agents = self.agents_for(tx_db, task).await?;
        self.db
            .fluent()
            .update()
            .in_col(COL_TASKS)
            .document_id(&task.id)
            .object(task)
            .add_to_transaction(tx)
            .map_err(map_fs_err)?;
        self.stage_run(tx, &task.id, &run_of(task, &agents))
    }

    /// The one way a changed task is stored: with its run record, in the
    /// transaction that read it. Ends the transaction.
    async fn commit_task(
        &self,
        mut tx: FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        task: Task,
    ) -> Result<Task, DomainError> {
        if let Err(err) = self.stage_task_write(&mut tx, tx_db, &task).await {
            let _ = tx.rollback().await;
            return Err(err);
        }
        tx.commit().await.map_err(map_fs_err)?;
        Ok(task)
    }

    /// Takes an agent that may not take the task out of its record, so that the
    /// record is in the way only once.
    async fn drop_poll_key(&self, task_id: &str, record: &StoredRun, agent_id: &str) {
        let mut run = record.run();
        run.poll_keys.retain(|key| key != agent_id);
        self.repair_run(task_id, record, &["poll_keys"], &run).await;
    }

    /// Writes the status and `claimable_at` that follow from `task`, if the
    /// record says something else. Else a task that cannot be claimed yet would
    /// stay in front of those that can.
    async fn correct_record(
        &self,
        task_id: &str,
        record: &StoredRun,
        task: &Task,
        now: DateTime<Utc>,
    ) {
        let mut run = record.run();
        run.claimable_at = claimable_at_of(task, Some(&run), record.lease_expires_at, now);
        run.status = task.status;
        if run != record.run() {
            self.repair_run(task_id, record, &["status", "claimable_at"], &run)
                .await;
        }
    }

    /// Writes `fields` of a record that has not changed since it was read.
    async fn repair_run(&self, task_id: &str, record: &StoredRun, fields: &[&str], run: &TaskRun) {
        let Ok(unchanged) = unchanged_since(record.stored_at) else {
            return;
        };
        let written = self
            .db
            .fluent()
            .update()
            .fields(fields.iter().copied())
            .in_col(COL_TASK_RUNS)
            .precondition(unchanged)
            .document_id(task_id)
            .object(&StoredRun::from(run))
            .execute::<serde_json::Value>()
            .await;
        if let Err(err) = written {
            // The next poll tries again.
            tracing::debug!(error = %err, "a run record was not repaired");
        }
    }
}

const COL_PROJECTS: &str = "projects";
const COL_PROJECT_SLUGS: &str = "project_slugs";
const COL_PROJECT_COUNTERS: &str = "project_counters";
/// The documents of [`COL_PROJECT_COUNTERS`].
const DOC_COUNTER: &str = "hub";
const DOC_BACKFILL: &str = "backfill";

#[derive(serde::Serialize, serde::Deserialize)]
struct SlugOwner {
    project_id: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ProjectRef {
    #[serde(default)]
    project_id: Option<String>,
    /// Filled in by the client library when a document is read.
    #[serde(default, rename = "_firestore_updated", skip_serializing)]
    stored_at: Option<DateTime<Utc>>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct BackfillMarks {
    #[serde(skip_serializing_if = "Option::is_none")]
    backfilled_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    backfill_failed_at: Option<DateTime<Utc>>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct AcceptedFiles {
    accepted: BTreeSet<String>,
}

#[derive(serde::Deserialize)]
struct AgentSlug {
    id: String,
    slug: String,
    status: AgentStatus,
}

fn collection_of(kind: ContentKind) -> &'static str {
    match kind {
        ContentKind::Thread => COL_THREADS,
        ContentKind::Task => COL_TASKS,
        ContentKind::Agent => COL_AGENTS,
        ContentKind::Memory => COL_MEMORIES,
    }
}

/// What the reads and staged writes of a transaction leave to do.
enum End<T> {
    Commit(T),
    Rollback(T),
}

/// The one place where a transaction built from [`End`] ends: also after an
/// error, because a dropped transaction keeps its locks.
async fn end_tx<T>(
    tx: FirestoreTransaction<'_>,
    staged: Result<End<T>, DomainError>,
) -> Result<T, DomainError> {
    match staged {
        Ok(End::Commit(value)) => {
            tx.commit().await.map_err(map_fs_err)?;
            Ok(value)
        }
        Ok(End::Rollback(value)) => {
            let _ = tx.rollback().await;
            Ok(value)
        }
        Err(err) => {
            let _ = tx.rollback().await;
            Err(err)
        }
    }
}

/// Reads a document in the transaction that `tx_db` belongs to.
async fn read_in<T>(
    tx_db: &FirestoreDb,
    collection: &str,
    id: &str,
) -> Result<Option<T>, DomainError>
where
    for<'de> T: serde::Deserialize<'de> + Send,
{
    tx_db
        .fluent()
        .select()
        .by_id_in(collection)
        .obj::<T>()
        .one(id)
        .await
        .map_err(map_fs_err)
}

impl FirestoreRepository {
    async fn begin_tx(&self) -> Result<(FirestoreTransaction<'_>, FirestoreDb), DomainError> {
        let tx = self.db.begin_transaction().await.map_err(map_fs_err)?;
        let tx_db =
            self.db
                .clone_with_consistency_selector(FirestoreConsistencySelector::Transaction(
                    tx.transaction_id().clone(),
                ));
        Ok((tx, tx_db))
    }

    fn stage_new<T>(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        collection: &str,
        id: &str,
        document: &T,
    ) -> Result<(), DomainError>
    where
        T: serde::Serialize + Sync + Send,
        for<'de> T: serde::Deserialize<'de>,
    {
        self.db
            .fluent()
            .update()
            .in_col(collection)
            .precondition(FirestoreWritePrecondition::Exists(false))
            .document_id(id)
            .object(document)
            .add_to_transaction(tx)
            .map(drop)
            .map_err(map_fs_err)
    }

    fn stage_set<T>(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        collection: &str,
        id: &str,
        document: &T,
    ) -> Result<(), DomainError>
    where
        T: serde::Serialize + Sync + Send,
        for<'de> T: serde::Deserialize<'de>,
    {
        self.db
            .fluent()
            .update()
            .in_col(collection)
            .document_id(id)
            .object(document)
            .add_to_transaction(tx)
            .map(drop)
            .map_err(map_fs_err)
    }

    /// Refuses work in an archived project. Read in the transaction of the
    /// write that depends on it, so that an archive comes before or after.
    async fn ensure_open_in(
        &self,
        tx_db: &FirestoreDb,
        project_id: &str,
    ) -> Result<(), DomainError> {
        let id = if project_id.is_empty() {
            DEFAULT_PROJECT_ID
        } else {
            project_id
        };
        if !can_be_document_id(id) {
            return Ok(());
        }
        let project: Option<Project> = read_in(tx_db, COL_PROJECTS, id).await?;
        #[cfg(any(test, feature = "test-hooks"))]
        self.hold_if_asked().await;
        ensure_project_open(project.as_ref())
    }

    /// One transaction of `create_project`. Errors split as in `try_put_memory`.
    async fn try_create_project(
        &self,
        project: Project,
        candidates: &[String],
    ) -> Result<Result<Project, DomainError>, DomainError> {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = self
            .stage_project(&mut tx, &tx_db, project, candidates)
            .await;
        end_tx(tx, staged).await
    }

    async fn stage_project(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        mut project: Project,
        candidates: &[String],
    ) -> Result<End<Result<Project, DomainError>>, DomainError> {
        if read_in::<Project>(tx_db, COL_PROJECTS, &project.id)
            .await?
            .is_some()
        {
            return Ok(End::Rollback(Err(project_exists(&project.id))));
        }
        let Some(slug) = Self::free_slug(tx_db, candidates).await? else {
            return Ok(End::Rollback(Err(no_free_slug())));
        };
        project.slug = slug;
        self.stage_project_and_slug(tx, &project)?;
        Ok(End::Commit(Ok(project)))
    }

    /// The first of `candidates` that no project holds.
    async fn free_slug(
        tx_db: &FirestoreDb,
        candidates: &[String],
    ) -> Result<Option<String>, DomainError> {
        for slug in candidates {
            if read_in::<SlugOwner>(tx_db, COL_PROJECT_SLUGS, slug)
                .await?
                .is_none()
            {
                return Ok(Some(slug.clone()));
            }
        }
        Ok(None)
    }

    fn stage_project_and_slug(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        project: &Project,
    ) -> Result<(), DomainError> {
        let owner = SlugOwner {
            project_id: project.id.clone(),
        };
        self.stage_new(tx, COL_PROJECTS, &project.id, project)?;
        self.stage_new(tx, COL_PROJECT_SLUGS, &project.slug, &owner)
    }

    async fn try_ensure_default_project(&self, now: DateTime<Utc>) -> Result<bool, DomainError> {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = async {
            if read_in::<Project>(&tx_db, COL_PROJECTS, DEFAULT_PROJECT_ID)
                .await?
                .is_some()
            {
                return Ok(End::Rollback(false));
            }
            self.stage_project_and_slug(&mut tx, &default_project(now))?;
            Ok(End::Commit(true))
        }
        .await;
        end_tx(tx, staged).await
    }

    /// Reads the counter and all projects in one transaction.
    async fn try_ensure_project_counter(&self) -> Result<bool, DomainError> {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = async {
            if read_in::<ProjectCounter>(&tx_db, COL_PROJECT_COUNTERS, DOC_COUNTER)
                .await?
                .is_some()
            {
                return Ok(End::Rollback(false));
            }
            let projects: Vec<Project> = tx_db
                .fluent()
                .select()
                .from(COL_PROJECTS)
                .obj()
                .query()
                .await
                .map_err(map_fs_err)?;
            let counter = count_projects(projects.iter());
            self.stage_new(&mut tx, COL_PROJECT_COUNTERS, DOC_COUNTER, &counter)?;
            Ok(End::Commit(true))
        }
        .await;
        end_tx(tx, staged).await
    }

    async fn try_accept_files(
        &self,
        hashes: &BTreeSet<String>,
    ) -> Result<Result<(), DomainError>, DomainError> {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = async {
            let stored = read_in::<AcceptedFiles>(&tx_db, COL_PROJECT_COUNTERS, DOC_BACKFILL)
                .await?
                .unwrap_or_default();
            let accepted = match accepted_with(&stored.accepted, hashes) {
                Ok(accepted) => accepted,
                Err(refused) => return Ok(End::Rollback(Err(refused))),
            };
            self.stage_set(
                &mut tx,
                COL_PROJECT_COUNTERS,
                DOC_BACKFILL,
                &AcceptedFiles { accepted },
            )?;
            Ok(End::Commit(Ok(())))
        }
        .await;
        end_tx(tx, staged).await
    }

    /// Writes only `project_id`, and only to a document that still exists
    /// without one: the same id may have been stored again since it was listed.
    /// `true` if it was written.
    async fn set_default_project(&self, collection: &str, id: &str) -> Result<bool, DomainError> {
        match self.without_project_since(collection, id).await? {
            Some(read_at) => self.write_default_project(collection, id, read_at).await,
            None => Ok(false),
        }
    }

    /// The `update_time` of a document that exists and names no project.
    async fn without_project_since(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<Option<DateTime<Utc>>, DomainError> {
        let Some(stored) = read_in::<ProjectRef>(&self.db, collection, id).await? else {
            return Ok(None);
        };
        if stored.project_id.is_some_and(|id| !id.is_empty()) {
            return Ok(None);
        }
        stored
            .stored_at
            .map(Some)
            .ok_or_else(|| DomainError::Internal("a document without update_time".into()))
    }

    /// The write of [`Self::set_default_project`]. It requires that the document
    /// did not change since `read_at`, and holds no lock, so it never makes a
    /// write of the server fail.
    async fn write_default_project(
        &self,
        collection: &str,
        id: &str,
        read_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let outcome = self
            .db
            .fluent()
            .update()
            .fields(["project_id"])
            .in_col(collection)
            .precondition(FirestoreWritePrecondition::UpdateTime(read_at))
            .document_id(id)
            .object(&ProjectRef {
                project_id: Some(DEFAULT_PROJECT_ID.to_owned()),
                stored_at: None,
            })
            .execute::<ProjectRef>()
            .await
            .map(drop)
            .map_err(map_fs_err);
        written_unless_gone(outcome)
    }
}

/// `false` for a document that is gone: the backfill leaves it out. A store
/// may also refuse the condition instead, which is a conflict and is retried.
fn written_unless_gone(outcome: Result<(), DomainError>) -> Result<bool, DomainError> {
    match outcome {
        Ok(()) => Ok(true),
        Err(DomainError::NotFound(_)) => Ok(false),
        Err(err) => Err(err),
    }
}

#[async_trait]
impl ProjectStore for FirestoreRepository {
    async fn create_project(&self, new: NewProject) -> Result<Project, DomainError> {
        let (project, candidates) = prepare_project(new)?;
        retry_contention(|| self.try_create_project(project.clone(), &candidates)).await?
    }

    async fn get_project(&self, id: &str) -> Result<Option<Project>, DomainError> {
        read_in(&self.db, COL_PROJECTS, id).await
    }

    async fn ensure_default_project(&self, now: DateTime<Utc>) -> Result<bool, DomainError> {
        retry_contention(|| self.try_ensure_default_project(now)).await
    }

    async fn ensure_project_counter(&self) -> Result<bool, DomainError> {
        retry_contention(|| self.try_ensure_project_counter()).await
    }

    async fn project_counter(&self) -> Result<Option<ProjectCounter>, DomainError> {
        read_in(&self.db, COL_PROJECT_COUNTERS, DOC_COUNTER).await
    }

    async fn record_backfill(&self, complete: bool, now: DateTime<Utc>) -> Result<(), DomainError> {
        // A field in the mask and not in the object is removed.
        let (fields, marks) = if complete {
            (
                vec!["backfilled_at", "backfill_failed_at"],
                BackfillMarks {
                    backfilled_at: Some(now),
                    backfill_failed_at: None,
                },
            )
        } else {
            (
                vec!["backfill_failed_at"],
                BackfillMarks {
                    backfilled_at: None,
                    backfill_failed_at: Some(now),
                },
            )
        };
        self.db
            .fluent()
            .update()
            .fields(fields)
            .in_col(COL_PROJECTS)
            .precondition(FirestoreWritePrecondition::Exists(true))
            .document_id(DEFAULT_PROJECT_ID)
            .object(&marks)
            .execute::<BackfillMarks>()
            .await
            .map(drop)
            .map_err(map_fs_err)
    }

    async fn accepted_files(&self) -> Result<BTreeSet<String>, DomainError> {
        let stored: Option<AcceptedFiles> =
            read_in(&self.db, COL_PROJECT_COUNTERS, DOC_BACKFILL).await?;
        Ok(stored.unwrap_or_default().accepted)
    }

    async fn accept_files(&self, hashes: &BTreeSet<String>) -> Result<(), DomainError> {
        retry_contention(|| self.try_accept_files(hashes)).await?
    }

    async fn ids_without_project(&self, kind: ContentKind) -> Result<Vec<String>, DomainError> {
        // Only this field is read, so no content reaches the command.
        let documents = self
            .db
            .fluent()
            .select()
            .fields(["project_id"])
            .from(collection_of(kind))
            .query()
            .await
            .map_err(map_fs_err)?;
        let mut ids = Vec::new();
        for document in &documents {
            let read: ProjectRef = FirestoreDb::deserialize_doc_to(document).map_err(map_fs_err)?;
            if read.project_id.is_none_or(|id| id.is_empty())
                && let Some((_, id)) = document.name.rsplit_once('/')
            {
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    async fn add_default_project(
        &self,
        kind: ContentKind,
        ids: &[String],
    ) -> Result<usize, DomainError> {
        let collection = collection_of(kind);
        let mut written = 0;
        for id in ids {
            let wrote = retry_contention(|| self.set_default_project(collection, id)).await?;
            written += usize::from(wrote);
        }
        Ok(written)
    }

    async fn active_agents_with_slug(&self, slugs: &[&str]) -> Result<Vec<String>, DomainError> {
        let agents: Vec<AgentSlug> = self
            .db
            .fluent()
            .select()
            .fields(["id", "slug", "status"])
            .from(COL_AGENTS)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        let mut ids: Vec<String> = agents
            .into_iter()
            .filter(|a| a.status == AgentStatus::Active && slugs.contains(&a.slug.as_str()))
            .map(|a| a.id)
            .collect();
        ids.sort();
        Ok(ids)
    }
}

mod agent_keys;
mod enrollment;
mod projects;

#[cfg(test)]
#[path = "firestore_repo/run_write_tests.rs"]
mod run_write_tests;

#[cfg(test)]
#[path = "firestore_repo/backfill_write_tests.rs"]
mod backfill_write_tests;

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration as StdDuration;

    use tokio::time::Instant;

    use super::*;

    #[test]
    fn storage_error_text_stays_out_of_the_error() {
        for code in [
            "NotFound",
            "Aborted",
            "PermissionDenied",
            "Unauthenticated",
            "InvalidArgument",
            "Unavailable",
        ] {
            let raw =
                FirestoreError::DatabaseError(firestore::errors::FirestoreDatabaseError::new(
                    firestore::errors::FirestoreErrorPublicGenericDetails::new(code.to_owned()),
                    "projects/some-project/databases/x".to_owned(),
                    false,
                ));
            let shown = map_fs_err(raw).to_api_body().message;
            assert!(!shown.contains("some-project"), "{code}: {shown}");
        }
    }

    #[test]
    fn a_closed_transaction_is_a_lost_one() {
        let error = |details: &str| {
            map_fs_err(FirestoreError::DatabaseError(
                firestore::errors::FirestoreDatabaseError::new(
                    firestore::errors::FirestoreErrorPublicGenericDetails::new(
                        "InvalidArgument".to_owned(),
                    ),
                    details.to_owned(),
                    false,
                ),
            ))
        };
        let closed = error("message: \"Transaction is invalid or closed.\"");
        assert!(matches!(closed, DomainError::Conflict(_)), "{closed:?}");
        let other = error("message: \"bad value\"");
        assert!(!matches!(other, DomainError::Conflict(_)), "{other:?}");
    }

    /// A store error as the crate reports it: the code is the `Debug` form of
    /// the gRPC code, such as `FailedPrecondition`.
    fn store_error(code: &str, details: &str) -> DomainError {
        map_fs_err(FirestoreError::DatabaseError(
            firestore::errors::FirestoreDatabaseError::new(
                firestore::errors::FirestoreErrorPublicGenericDetails::new(code.to_owned()),
                details.to_owned(),
                false,
            ),
        ))
    }

    #[test]
    fn codes_are_read_as_the_crate_spells_them() {
        let status = |code| store_error(code, "").status_code();
        assert_eq!(status("FailedPrecondition"), 409);
        assert_eq!(status("AlreadyExists"), 409);
        assert_eq!(status("Aborted"), 409);
        assert_eq!(status("NotFound"), 404);
        assert_eq!(status("InvalidArgument"), 400);
        // The server's own access to the store, not the caller's.
        assert_eq!(status("PermissionDenied"), 500);
        assert_eq!(status("Unauthenticated"), 500);
        // A query without its index is a deployment fault, not a lost write.
        let missing = store_error("FailedPrecondition", "The query requires an index.");
        assert_eq!(missing.status_code(), 500);
        let missing = store_error(
            "FailedPrecondition",
            "The query requires a COLLECTION_GROUP_ASC index for collection messages.",
        );
        assert_eq!(missing.status_code(), 500);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_precondition_is_retried() {
        let calls = AtomicU32::new(0);
        let outcome = retry_contention(|| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                match call {
                    0 => Err(store_error("FailedPrecondition", "stale")),
                    _ => Ok(()),
                }
            }
        })
        .await;
        assert_eq!((outcome, calls.into_inner()), (Ok(()), 2));
    }

    #[test]
    fn only_an_invalid_argument_reports_a_closed_transaction() {
        let error = store_error("Internal", "Transaction is invalid or closed.");
        assert_eq!(error.status_code(), 500, "{error:?}");
    }

    #[test]
    fn a_missing_document_is_reported_in_plain_words() {
        let shown = store_error("NotFound", "projects/some-project").to_api_body();
        assert_eq!(shown.message, "not found: the requested item");
    }

    fn lost() -> DomainError {
        DomainError::Conflict("Aborted: Transaction lock timeout.".into())
    }

    /// Runs an attempt that fails `failures` times, then returns `then`.
    async fn run(failures: u32, then: Result<(), DomainError>) -> (Result<(), DomainError>, u32) {
        let calls = AtomicU32::new(0);
        let outcome = retry_contention(|| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let then = then.clone();
            async move { if call < failures { Err(lost()) } else { then } }
        })
        .await;
        (outcome, calls.into_inner())
    }

    #[tokio::test(start_paused = true)]
    async fn contention_is_retried() {
        let (outcome, calls) = run(2, Ok(())).await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(calls, 3);
    }

    #[tokio::test(start_paused = true)]
    async fn other_errors_are_not_retried() {
        let broken = DomainError::Internal("broken".into());
        let (outcome, calls) = run(0, Err(broken.clone())).await;
        assert_eq!(outcome, Err(broken));
        assert_eq!(calls, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn giving_up_says_retry_later_and_not_that_the_id_is_taken() {
        let started = Instant::now();
        let (outcome, calls) = run(u32::MAX, Ok(())).await;
        let error = outcome.expect_err("never succeeds");
        assert_eq!((error.status_code(), error.error_code()), (503, "BUSY"));
        assert!((2..=8).contains(&calls), "{calls} attempts");
        assert!(started.elapsed() <= StdDuration::from_secs(2));
    }

    /// Two writers that the store aborts whenever their transactions overlap, as
    /// the emulator does. Equal waits keep them in step until both give up.
    #[tokio::test(start_paused = true)]
    async fn writers_that_collide_do_not_stay_in_step() {
        const TRANSACTION: StdDuration = StdDuration::from_millis(2);
        let started_at: Mutex<[Option<Instant>; 2]> = Mutex::new([None; 2]);
        let writer = |me: usize| {
            let started_at = &started_at;
            retry_contention(move || async move {
                let now = Instant::now();
                started_at.lock().unwrap()[me] = Some(now);
                tokio::time::sleep(TRANSACTION).await;
                let other = started_at.lock().unwrap()[1 - me];
                match other {
                    Some(other) if other.max(now) - other.min(now) < TRANSACTION => Err(lost()),
                    _ => Ok(()),
                }
            })
        };
        let (first, second) = tokio::join!(writer(0), writer(1));
        assert_eq!((first, second), (Ok(()), Ok(())));
    }
}

/// What `backfill-runs` did with one task.
#[derive(Debug, Default)]
pub(crate) struct RunStep {
    pub(crate) created: bool,
    pub(crate) changed: bool,
    /// Of the task, if there is one.
    pub(crate) status: Option<TaskStatus>,
}

/// The statuses that have work left.
const OPEN_STATUSES: [&str; 3] = ["queued", "running", "waiting_approval"];

/// The run record to write, if the stored one does not follow from the task.
/// `None` also for an ended task that never had one.
fn backfilled(
    task: &Task,
    stored: Option<&StoredRun>,
    agents: &[AgentProfile],
    now: DateTime<Utc>,
) -> Option<TaskRun> {
    if stored.is_none() && task.status.is_terminal() {
        return None;
    }
    let mut run = run_of(task, agents);
    run.claimable_at = claimable_at_of(
        task,
        stored.map(StoredRun::run).as_ref(),
        stored.and_then(|stored| stored.lease_expires_at),
        now,
    );
    (stored.map(StoredRun::run).as_ref() != Some(&run)).then_some(run)
}

fn run_step(task: Option<&Task>, stored: bool, run: Option<&TaskRun>) -> RunStep {
    RunStep {
        created: run.is_some() && !stored,
        changed: run.is_some() && stored,
        status: task.map(|task| task.status),
    }
}

impl FirestoreRepository {
    /// Every task that is open, and every task whose record says it is.
    pub(crate) async fn open_task_ids(&self) -> Result<BTreeSet<String>, DomainError> {
        let mut ids = BTreeSet::new();
        for collection in [COL_TASKS, COL_TASK_RUNS] {
            let documents = self
                .db
                .fluent()
                .select()
                .fields(["status"])
                .from(collection)
                .filter(|q| q.field("status").is_in(OPEN_STATUSES.to_vec()))
                .query()
                .await
                .map_err(map_fs_err)?;
            ids.extend(
                documents
                    .iter()
                    .filter_map(|d| d.name.rsplit_once('/'))
                    .map(|(_, id)| id.to_owned()),
            );
        }
        Ok(ids)
    }

    /// What [`Self::backfill_run`] would write, without writing it.
    pub(crate) async fn plan_run(
        &self,
        task_id: &str,
        now: DateTime<Utc>,
    ) -> Result<RunStep, DomainError> {
        let task: Option<Task> = read_in(&self.db, COL_TASKS, task_id).await?;
        let stored: Option<StoredRun> = read_in(&self.db, COL_TASK_RUNS, task_id).await?;
        let Some(task) = task else {
            return Ok(RunStep::default());
        };
        let agents = self.agents_for(&self.db, &task).await?;
        let run = backfilled(&task, stored.as_ref(), &agents, now);
        Ok(run_step(Some(&task), stored.is_some(), run.as_ref()))
    }

    /// Brings the run record of one task in step with it.
    pub(crate) async fn backfill_run(
        &self,
        task_id: &str,
        now: DateTime<Utc>,
    ) -> Result<RunStep, DomainError> {
        retry_contention(|| self.try_backfill_run(task_id, now, async {})).await
    }

    /// One transaction of [`Self::backfill_run`], which reads the task and the
    /// record. `between` runs after the reads and before the write.
    pub(crate) async fn try_backfill_run(
        &self,
        task_id: &str,
        now: DateTime<Utc>,
        between: impl Future<Output = ()>,
    ) -> Result<RunStep, DomainError> {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = async {
            let task: Option<Task> = read_in(&tx_db, COL_TASKS, task_id).await?;
            let stored: Option<StoredRun> = read_in(&tx_db, COL_TASK_RUNS, task_id).await?;
            let agents = match &task {
                Some(task) => self.agents_for(&tx_db, task).await?,
                None => Vec::new(),
            };
            between.await;
            let run = task
                .as_ref()
                .and_then(|task| backfilled(task, stored.as_ref(), &agents, now));
            if let Some(run) = &run {
                self.stage_run(&mut tx, task_id, run)?;
            }
            Ok::<_, DomainError>(run_step(task.as_ref(), stored.is_some(), run.as_ref()))
        }
        .await;
        match staged {
            Ok(step) if step.created || step.changed => {
                tx.commit().await.map_err(map_fs_err)?;
                Ok(step)
            }
            ended => {
                let _ = tx.rollback().await;
                ended
            }
        }
    }
}
