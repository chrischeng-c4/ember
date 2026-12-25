//! The key documents and the slugs of agents in Firestore
//! (`docs/design/agent-enrollment.md`, sections 5.2 and 5.3).

use chrono::{DateTime, Utc};
use ember_domain::{
    AgentKey, AgentProfile, AgentSecret, AgentStatus, DomainError, KeyCheck, KeyState,
    check_agent_key, is_registered_agent,
};
use firestore::{FirestoreDb, FirestoreTransaction};
use tracing::warn;

use super::enrollment::COL_MACHINES;
use super::{
    COL_AGENT_SECRETS, COL_AGENTS, End, FirestoreRepository, end_tx, map_fs_err, read_in,
    retry_contention,
};
use crate::agent_keys::{
    KeyWrite, active_key, adopt, adoption, end_keys, is_repeat, key_in_use, key_version, refusal,
    release_revoked, replace_key, revoked_key, unknown_key,
};
use crate::repo::KeyAdoption;
use ember_domain::enrollment::{AGENT_COUNT_FIELDS, Machine};

pub(super) const COL_AGENT_KEYS: &str = "agent_keys";
pub(super) const COL_AGENT_SLUGS: &str = "agent_slugs";
const COL_SYSTEM: &str = "system";
const KEYS_MARK: &str = "agent_keys";

/// What a transaction did: the outer error is the store's and may be retried,
/// the inner one is a refusal.
type Outcome = Result<Result<AgentProfile, DomainError>, DomainError>;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct SlugHolder {
    pub(super) agent_id: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct KeysMark {
    #[serde(default)]
    complete_at: Option<DateTime<Utc>>,
}

#[derive(serde::Deserialize)]
struct StoredKey {
    #[serde(rename = "_firestore_id")]
    hash: String,
    #[serde(flatten)]
    key: AgentKey,
}

impl FirestoreRepository {
    /// `agent_secrets` of the agents that hold `key_hash`, at most one.
    pub(super) async fn secrets_of_hash(
        db: &FirestoreDb,
        key_hash: &str,
    ) -> Result<Vec<AgentSecret>, DomainError> {
        db.fluent()
            .select()
            .from(COL_AGENT_SECRETS)
            .filter(|q| q.field("key_hash").eq(key_hash))
            .limit(1)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)
    }

    pub(super) fn stage_keys(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        writes: &[KeyWrite],
    ) -> Result<(), DomainError> {
        for write in writes {
            if write.new {
                self.stage_new(tx, COL_AGENT_KEYS, &write.hash, &write.key)?;
            } else {
                self.stage_set(tx, COL_AGENT_KEYS, &write.hash, &write.key)?;
            }
        }
        Ok(())
    }

    /// Creates the agent, its slug, its key document and, for a hand-made one,
    /// its secret, together.
    pub(super) async fn try_create_agent(
        &self,
        profile: &AgentProfile,
        secret: &AgentSecret,
    ) -> Outcome {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = self.stage_agent(&mut tx, &tx_db, profile, secret).await;
        end_tx(tx, staged).await
    }

    async fn stage_agent(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        profile: &AgentProfile,
        secret: &AgentSecret,
    ) -> Result<End<Result<AgentProfile, DomainError>>, DomainError> {
        let refused = async {
            self.ensure_open_in(tx_db, &profile.project_id).await?;
            if read_in::<AgentProfile>(tx_db, COL_AGENTS, &profile.id)
                .await?
                .is_some()
            {
                return Ok(Some(DomainError::Conflict(format!(
                    "agent {} already exists",
                    profile.id
                ))));
            }
            // Agents from before have no slug document.
            let taken = read_in::<SlugHolder>(tx_db, COL_AGENT_SLUGS, &profile.slug)
                .await?
                .is_some();
            let found: Vec<AgentProfile> = tx_db
                .fluent()
                .select()
                .from(COL_AGENTS)
                .filter(|q| q.field("slug").eq(&profile.slug))
                .limit(1)
                .obj()
                .query()
                .await
                .map_err(map_fs_err)?;
            if taken || !found.is_empty() {
                return Ok(Some(DomainError::Conflict(format!(
                    "agent slug {} already exists",
                    profile.slug
                ))));
            }
            let held = read_in::<AgentKey>(tx_db, COL_AGENT_KEYS, &secret.key_hash)
                .await?
                .is_some()
                || !Self::secrets_of_hash(tx_db, &secret.key_hash)
                    .await?
                    .is_empty();
            Ok::<_, DomainError>(held.then(key_in_use))
        }
        .await?;
        if let Some(refused) = refused {
            return Ok(End::Rollback(Err(refused)));
        }

        let mut profile = profile.clone();
        // A registered agent has its keys only in `agent_keys`.
        if is_registered_agent(&profile) {
            profile.key_version = Some(key_version(&profile));
        } else {
            self.stage_new(tx, COL_AGENT_SECRETS, &profile.id, secret)?;
        }
        self.stage_new(tx, COL_AGENTS, &profile.id, &profile)?;
        let holder = SlugHolder {
            agent_id: profile.id.clone(),
        };
        self.stage_new(tx, COL_AGENT_SLUGS, &profile.slug, &holder)?;
        let key = active_key(&profile, key_version(&profile));
        self.stage_new(tx, COL_AGENT_KEYS, &secret.key_hash, &key)?;
        Ok(End::Commit(Ok(profile)))
    }

    /// The active documents of an agent, read in the transaction of `tx_db`.
    pub(super) async fn active_keys(
        tx_db: &FirestoreDb,
        agent_id: &str,
    ) -> Result<Vec<(String, AgentKey)>, DomainError> {
        let found: Vec<StoredKey> = tx_db
            .fluent()
            .select()
            .from(COL_AGENT_KEYS)
            .filter(|q| {
                q.for_all([
                    q.field("agent_id").eq(agent_id),
                    q.field("state").eq("active"),
                ])
            })
            .obj()
            .query()
            .await
            .map_err(map_fs_err)?;
        Ok(found
            .into_iter()
            .map(|stored| (stored.hash, stored.key))
            .collect())
    }

    /// One transaction of `rotate_agent_key`. `between` runs after the reads
    /// and before the writes.
    pub(super) async fn try_rotate_agent_key_between(
        &self,
        agent_id: &str,
        uid: &str,
        new_secret: &AgentSecret,
        between: impl Future<Output = ()>,
    ) -> Outcome {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = self
            .stage_replacement(&mut tx, &tx_db, agent_id, uid, new_secret, between)
            .await;
        end_tx(tx, staged).await
    }

    async fn stage_replacement(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        agent_id: &str,
        uid: &str,
        new_secret: &AgentSecret,
        between: impl Future<Output = ()>,
    ) -> Result<End<Result<AgentProfile, DomainError>>, DomainError> {
        let new_hash = new_secret.key_hash.as_str();
        let planned = async {
            let Some(mut agent) = read_in::<AgentProfile>(tx_db, COL_AGENTS, agent_id).await?
            else {
                return Ok(Err(DomainError::NotFound(format!("agent {agent_id}"))));
            };
            let old: Option<AgentSecret> = read_in(tx_db, COL_AGENT_SECRETS, agent_id).await?;
            if let Some(key) = read_in::<AgentKey>(tx_db, COL_AGENT_KEYS, new_hash).await? {
                // The same replacement again writes nothing.
                return Ok(if is_repeat(new_hash, &key, &agent, old.as_ref()) {
                    Ok((agent, None))
                } else {
                    Err(key_in_use())
                });
            }
            let holders = Self::secrets_of_hash(tx_db, new_hash).await?;
            if holders.iter().any(|holder| holder.agent_id != agent_id) {
                return Ok(Err(key_in_use()));
            }
            let registered = is_registered_agent(&agent);
            let present = old.as_ref().filter(|_| !registered);
            let present_key = match present {
                Some(old) => read_in(tx_db, COL_AGENT_KEYS, &old.key_hash).await?,
                None => None,
            };
            let active = Self::active_keys(tx_db, agent_id).await?;
            let mut writes = end_keys(
                &agent,
                present.map(|old| (old.key_hash.as_str(), present_key.as_ref())),
                active,
                KeyState::Replaced,
            );
            let event = match replace_key(&mut agent, old.as_ref(), new_secret, uid) {
                Ok(event) => event,
                Err(refused) => return Ok(Err(refused)),
            };
            writes.push(KeyWrite {
                hash: new_hash.to_owned(),
                key: active_key(&agent, key_version(&agent)),
                new: true,
            });
            Ok::<_, DomainError>(Ok((agent, Some((writes, registered, event)))))
        }
        .await?;
        between.await;
        match planned {
            Ok((agent, Some((writes, registered, event)))) => {
                if let Some(event) = event {
                    self.stage_event(tx, event)?;
                }
                self.stage_keys(tx, &writes)?;
                self.stage_set(tx, COL_AGENTS, agent_id, &agent)?;
                if !registered {
                    self.stage_set(tx, COL_AGENT_SECRETS, agent_id, new_secret)?;
                }
                Ok(End::Commit(Ok(agent)))
            }
            Ok((agent, None)) => Ok(End::Rollback(Ok(agent))),
            Err(refused) => Ok(End::Rollback(Err(refused))),
        }
    }

    /// One transaction of `revoke_agent`.
    pub(super) async fn try_revoke_agent_between(
        &self,
        agent_id: &str,
        uid: &str,
        now: DateTime<Utc>,
        between: impl Future<Output = ()>,
    ) -> Outcome {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = self
            .stage_revoke(&mut tx, &tx_db, agent_id, uid, now, between)
            .await;
        end_tx(tx, staged).await
    }

    async fn stage_revoke(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        agent_id: &str,
        uid: &str,
        now: DateTime<Utc>,
        between: impl Future<Output = ()>,
    ) -> Result<End<Result<AgentProfile, DomainError>>, DomainError> {
        let planned = async {
            let Some(mut agent) = read_in::<AgentProfile>(tx_db, COL_AGENTS, agent_id).await?
            else {
                return Ok(None);
            };
            // A revoke of a revoked agent changes nothing (section 7.2).
            if agent.status == AgentStatus::Revoked {
                return Ok(Some(Err(agent)));
            }
            let mut secret: Option<AgentSecret> = if is_registered_agent(&agent) {
                None
            } else {
                read_in(tx_db, COL_AGENT_SECRETS, agent_id).await?
            };
            let present_key: Option<AgentKey> = match &secret {
                Some(secret) => read_in(tx_db, COL_AGENT_KEYS, &secret.key_hash).await?,
                None => None,
            };
            let writes = end_keys(
                &agent,
                secret
                    .as_ref()
                    .map(|secret| (secret.key_hash.as_str(), present_key.as_ref())),
                Self::active_keys(tx_db, agent_id).await?,
                KeyState::Revoked,
            );
            // A registered agent gives its place back, once.
            let mut machine: Option<Machine> = match agent.machine_id.as_deref() {
                Some(id) => read_in(tx_db, COL_MACHINES, id).await?,
                None => None,
            };
            let event = release_revoked(&mut agent, machine.as_mut(), uid, now);
            let released = event.map(|event| (machine, event));
            agent.status = AgentStatus::Revoked;
            agent.revoked_at = Some(now);
            agent.updated_at = now;
            if let Some(secret) = secret.as_mut() {
                secret.revoked_at = Some(now);
            }
            Ok::<_, DomainError>(Some(Ok((agent, secret, writes, released))))
        }
        .await?;
        between.await;
        let Some(planned) = planned else {
            let missing = DomainError::NotFound(format!("agent {agent_id}"));
            return Ok(End::Rollback(Err(missing)));
        };
        let (agent, secret, writes, released) = match planned {
            Ok(planned) => planned,
            Err(unchanged) => return Ok(End::Rollback(Ok(unchanged))),
        };
        if let Some((machine, event)) = released {
            if let Some(machine) = machine {
                self.stage_machine_fields(tx, &machine, &AGENT_COUNT_FIELDS)?;
            }
            self.stage_event(tx, event)?;
        }
        self.stage_keys(tx, &writes)?;
        self.stage_set(tx, COL_AGENTS, agent_id, &agent)?;
        if let Some(secret) = &secret {
            self.stage_set(tx, COL_AGENT_SECRETS, agent_id, secret)?;
        }
        Ok(End::Commit(Ok(agent)))
    }

    /// One transaction that adds the document of a key found in
    /// `agent_secrets`, after reading everything again.
    pub(super) async fn try_adopt_key(
        &self,
        agent_id: &str,
        key_hash: &str,
        between: impl Future<Output = ()>,
    ) -> Outcome {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = self
            .stage_adoption(&mut tx, &tx_db, agent_id, key_hash, between)
            .await;
        end_tx(tx, staged).await
    }

    async fn stage_adoption(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        agent_id: &str,
        key_hash: &str,
        between: impl Future<Output = ()>,
    ) -> Result<End<Result<AgentProfile, DomainError>>, DomainError> {
        let secret: Option<AgentSecret> = read_in(tx_db, COL_AGENT_SECRETS, agent_id).await?;
        let agent: Option<AgentProfile> = read_in(tx_db, COL_AGENTS, agent_id).await?;
        let key: Option<AgentKey> = read_in(tx_db, COL_AGENT_KEYS, key_hash).await?;
        between.await;
        let outcome = adopt(key_hash, agent.as_ref(), secret.as_ref(), key.as_ref())
            .and_then(|new| Ok((agent.ok_or_else(unknown_key)?, new)));
        match outcome {
            Ok((agent, Some(new))) => {
                self.stage_new(tx, COL_AGENT_KEYS, key_hash, &new)?;
                Ok(End::Commit(Ok(agent)))
            }
            Ok((agent, None)) => Ok(End::Rollback(Ok(agent))),
            Err(refused) => Ok(End::Rollback(Err(refused))),
        }
    }

    pub(super) async fn authenticate(&self, key_hash: &str) -> Result<AgentProfile, DomainError> {
        retry_contention(|| self.try_authenticate(key_hash)).await?
    }

    /// One attempt. After a lost transaction the next one reads the document
    /// again: another request has likely added it, and then nothing is locked.
    async fn try_authenticate(&self, key_hash: &str) -> Outcome {
        if let Some(key) = read_in::<AgentKey>(&self.db, COL_AGENT_KEYS, key_hash).await? {
            return Ok(self.judge(key_hash, &key).await);
        }
        // An agent from before the key documents, or one that an older server
        // made.
        let secrets = Self::secrets_of_hash(&self.db, key_hash).await?;
        let Some(secret) = secrets.first() else {
            return Ok(Err(unknown_key()));
        };
        let agent: Option<AgentProfile> = read_in(&self.db, COL_AGENTS, &secret.agent_id).await?;
        // A key that is refused anyway, for example one that was revoked before
        // the upgrade, locks nothing.
        if let Err(refused) = adopt(key_hash, agent.as_ref(), Some(secret), None) {
            return Ok(Err(refused));
        }
        // Transactions that add the same document abort each other until all
        // give up. In one server they wait for their turn instead, and then
        // find the document.
        let turn = self.thread_turn(key_hash).await;
        if let Some(key) = read_in::<AgentKey>(&self.db, COL_AGENT_KEYS, key_hash).await? {
            drop(turn);
            return Ok(self.judge(key_hash, &key).await);
        }
        let between = async {
            #[cfg(any(test, feature = "test-hooks"))]
            self.hold_if_asked().await;
        };
        self.try_adopt_key(&secret.agent_id, key_hash, between)
            .await
    }

    /// Whether a key that has a document may be used.
    async fn judge(&self, key_hash: &str, key: &AgentKey) -> Result<AgentProfile, DomainError> {
        let (agent, check) = self.check_key(&self.db, key_hash, key).await?;
        match check {
            KeyCheck::Accepted => agent.ok_or_else(unknown_key),
            KeyCheck::Unknown => Err(unknown_key()),
            KeyCheck::Revoked => Err(revoked_key()),
            KeyCheck::Stale(state) => {
                // The key is refused either way; the next request tries again.
                if let Err(err) = self.try_end_stale_key(key_hash).await {
                    warn!(%err, "a stale key document was not ended");
                }
                Err(refusal(state))
            }
        }
    }

    async fn check_key(
        &self,
        db: &FirestoreDb,
        key_hash: &str,
        key: &AgentKey,
    ) -> Result<(Option<AgentProfile>, KeyCheck), DomainError> {
        let agent: Option<AgentProfile> = read_in(db, COL_AGENTS, &key.agent_id).await?;
        let secret: Option<AgentSecret> = match &agent {
            Some(agent) if !is_registered_agent(agent) => {
                read_in(db, COL_AGENT_SECRETS, &agent.id).await?
            }
            _ => None,
        };
        let check = check_agent_key(key_hash, key, agent.as_ref(), secret.as_ref());
        Ok((agent, check))
    }

    /// Ends a document that still says `active` for a key that an older server
    /// replaced or revoked.
    async fn try_end_stale_key(&self, key_hash: &str) -> Result<(), DomainError> {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = self.stage_stale_key(&mut tx, &tx_db, key_hash).await;
        end_tx(tx, staged).await
    }

    async fn stage_stale_key(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        key_hash: &str,
    ) -> Result<End<()>, DomainError> {
        if let Some(key) = read_in::<AgentKey>(tx_db, COL_AGENT_KEYS, key_hash).await?
            && let (_, KeyCheck::Stale(state)) = self.check_key(tx_db, key_hash, &key).await?
        {
            self.stage_set(tx, COL_AGENT_KEYS, key_hash, &AgentKey { state, ..key })?;
            return Ok(End::Commit(()));
        }
        Ok(End::Rollback(()))
    }

    pub(super) async fn every_agent_id(&self) -> Result<Vec<String>, DomainError> {
        let documents = self
            .db
            .fluent()
            .select()
            .fields(["status"])
            .from(COL_AGENTS)
            .query()
            .await
            .map_err(map_fs_err)?;
        Ok(documents
            .iter()
            .filter_map(|d| d.name.rsplit_once('/'))
            .map(|(_, id)| id.to_owned())
            .collect())
    }

    /// One transaction of `adopt_agent_key`.
    pub(super) async fn try_backfill_key(
        &self,
        agent_id: &str,
        dry_run: bool,
    ) -> Result<KeyAdoption, DomainError> {
        let (mut tx, tx_db) = self.begin_tx().await?;
        let staged = self
            .stage_backfill(&mut tx, &tx_db, agent_id, dry_run)
            .await;
        end_tx(tx, staged).await
    }

    async fn stage_backfill(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        agent_id: &str,
        dry_run: bool,
    ) -> Result<End<KeyAdoption>, DomainError> {
        let Some(agent) = read_in::<AgentProfile>(tx_db, COL_AGENTS, agent_id).await? else {
            return Ok(End::Rollback(KeyAdoption::NotNeeded));
        };
        let secret: Option<AgentSecret> = read_in(tx_db, COL_AGENT_SECRETS, agent_id).await?;
        let key: Option<AgentKey> = match &secret {
            Some(secret) => read_in(tx_db, COL_AGENT_KEYS, &secret.key_hash).await?,
            None => None,
        };
        let step = adoption(&agent, secret.as_ref(), key.as_ref());
        match secret {
            Some(secret) if step == KeyAdoption::Created && !dry_run => {
                let new = active_key(&agent, key_version(&agent));
                self.stage_new(tx, COL_AGENT_KEYS, &secret.key_hash, &new)?;
                Ok(End::Commit(step))
            }
            _ => Ok(End::Rollback(step)),
        }
    }

    pub(super) async fn write_keys_mark(
        &self,
        at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        self.db
            .fluent()
            .update()
            .in_col(COL_SYSTEM)
            .document_id(KEYS_MARK)
            .object(&KeysMark { complete_at: at })
            .execute::<KeysMark>()
            .await
            .map(drop)
            .map_err(map_fs_err)
    }

    pub(super) async fn read_keys_mark(&self) -> Result<bool, DomainError> {
        let mark: Option<KeysMark> = read_in(&self.db, COL_SYSTEM, KEYS_MARK).await?;
        Ok(mark.is_some_and(|mark| mark.complete_at.is_some()))
    }
}

#[cfg(test)]
mod tests;
