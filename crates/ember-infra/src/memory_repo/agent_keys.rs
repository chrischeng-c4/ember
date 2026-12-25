//! The key documents of the in-memory repository. One lock makes each of these
//! one transaction.

use chrono::{DateTime, Utc};
use ember_domain::{
    AgentProfile, AgentSecret, AgentStatus, DomainError, KeyCheck, KeyState, check_agent_key,
    is_registered_agent,
};

use super::StoreState;
use crate::agent_keys::{
    KeyWrite, active_key, adopt, adoption, end_keys, is_repeat, key_in_use, key_version, refusal,
    replace_key, revoked_key, unknown_key,
};
use crate::repo::KeyAdoption;

impl StoreState {
    /// Whether another agent has `key_hash` in `agent_secrets`.
    pub(super) fn holds_hash(&self, key_hash: &str, agent_id: &str) -> bool {
        self.agent_secrets
            .values()
            .any(|secret| secret.key_hash == key_hash && secret.agent_id != agent_id)
    }

    fn adopt_key(&mut self, agent_id: &str, key_hash: &str) -> Result<AgentProfile, DomainError> {
        let agent = self.agents.get(agent_id);
        let new = adopt(
            key_hash,
            agent,
            self.agent_secrets.get(agent_id),
            self.agent_keys.get(key_hash),
        )?;
        let agent = agent.ok_or_else(unknown_key)?.clone();
        if let Some(new) = new {
            self.agent_keys.insert(key_hash.to_owned(), new);
        }
        Ok(agent)
    }

    pub(super) fn authenticate(&mut self, key_hash: &str) -> Result<AgentProfile, DomainError> {
        let Some(key) = self.agent_keys.get(key_hash).cloned() else {
            let found = self
                .agent_secrets
                .values()
                .find(|secret| secret.key_hash == key_hash)
                .map(|secret| secret.agent_id.clone())
                .ok_or_else(unknown_key)?;
            return self.adopt_key(&found, key_hash);
        };
        let agent = self.agents.get(&key.agent_id);
        let secret = self.agent_secrets.get(&key.agent_id);
        match check_agent_key(key_hash, &key, agent, secret) {
            KeyCheck::Accepted => agent.cloned().ok_or_else(unknown_key),
            KeyCheck::Unknown => Err(unknown_key()),
            KeyCheck::Revoked => Err(revoked_key()),
            KeyCheck::Stale(state) => {
                self.agent_keys
                    .insert(key_hash.to_owned(), ember_domain::AgentKey { state, ..key });
                Err(refusal(state))
            }
        }
    }

    pub(super) fn backfill_key(&mut self, agent_id: &str, dry_run: bool) -> KeyAdoption {
        let Some(agent) = self.agents.get(agent_id) else {
            return KeyAdoption::NotNeeded;
        };
        let secret = self.agent_secrets.get(agent_id);
        let key = secret.and_then(|secret| self.agent_keys.get(&secret.key_hash));
        let step = adoption(agent, secret, key);
        if step == KeyAdoption::Created
            && !dry_run
            && let Some(secret) = secret
        {
            let new = active_key(agent, key_version(agent));
            self.agent_keys.insert(secret.key_hash.clone(), new);
        }
        step
    }

    fn active_keys(&self, agent_id: &str) -> Vec<(String, ember_domain::AgentKey)> {
        self.agent_keys
            .iter()
            .filter(|(_, key)| key.agent_id == agent_id && key.state == KeyState::Active)
            .map(|(hash, key)| (hash.clone(), key.clone()))
            .collect()
    }

    /// The keys of a registration: every active one ends, and the new one is
    /// the only one.
    pub(super) fn register_key(&mut self, agent: &AgentProfile, key_hash: &str) {
        let ended = end_keys(agent, None, self.active_keys(&agent.id), KeyState::Replaced);
        self.write_keys(ended);
        let new = active_key(agent, key_version(agent));
        self.agent_keys.insert(key_hash.to_owned(), new);
    }

    fn write_keys(&mut self, writes: Vec<KeyWrite>) {
        for write in writes {
            self.agent_keys.insert(write.hash, write.key);
        }
    }

    pub(super) fn rotate_key(
        &mut self,
        agent_id: &str,
        uid: &str,
        new_secret: AgentSecret,
    ) -> Result<AgentProfile, DomainError> {
        let mut agent = self
            .agents
            .get(agent_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound(format!("agent {agent_id}")))?;
        if let Some(key) = self.agent_keys.get(&new_secret.key_hash) {
            // The same replacement again writes nothing.
            let old = self.agent_secrets.get(agent_id);
            let repeat = is_repeat(&new_secret.key_hash, key, &agent, old);
            return if repeat { Ok(agent) } else { Err(key_in_use()) };
        }
        if self.holds_hash(&new_secret.key_hash, agent_id) {
            return Err(key_in_use());
        }
        let registered = is_registered_agent(&agent);
        let old = self.agent_secrets.get(agent_id);
        let present = old
            .filter(|_| !registered)
            .map(|old| (old.key_hash.as_str(), self.agent_keys.get(&old.key_hash)));
        let mut writes = end_keys(
            &agent,
            present,
            self.active_keys(agent_id),
            KeyState::Replaced,
        );
        let event = replace_key(&mut agent, old, &new_secret, uid)?;
        writes.push(KeyWrite {
            hash: new_secret.key_hash.clone(),
            key: active_key(&agent, key_version(&agent)),
            new: true,
        });
        self.write_keys(writes);
        self.agents.insert(agent_id.to_owned(), agent.clone());
        if !registered {
            self.agent_secrets.insert(agent_id.to_owned(), new_secret);
        }
        self.enrollment.events.extend(event);
        Ok(agent)
    }

    pub(super) fn revoke_key(
        &mut self,
        agent_id: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Result<AgentProfile, DomainError> {
        let mut agent = self
            .agents
            .get(agent_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound(format!("agent {agent_id}")))?;
        // A revoke of a revoked agent changes nothing (section 7.2).
        if agent.status == AgentStatus::Revoked {
            return Ok(agent);
        }
        let secret = self
            .agent_secrets
            .get(agent_id)
            .filter(|_| !is_registered_agent(&agent));
        let present = secret.map(|secret| {
            (
                secret.key_hash.as_str(),
                self.agent_keys.get(&secret.key_hash),
            )
        });
        let writes = end_keys(
            &agent,
            present,
            self.active_keys(agent_id),
            KeyState::Revoked,
        );
        self.write_keys(writes);
        if !is_registered_agent(&agent)
            && let Some(secret) = self.agent_secrets.get_mut(agent_id)
        {
            secret.revoked_at = Some(now);
        }
        self.enrollment.revoked(&mut agent, uid, now);
        agent.status = AgentStatus::Revoked;
        agent.revoked_at = Some(now);
        agent.updated_at = now;
        self.agents.insert(agent_id.to_owned(), agent.clone());
        Ok(agent)
    }
}

#[cfg(test)]
mod harness {
    use ember_domain::{AgentProfile, AgentSecret, DomainError, KeyState};

    use super::super::InMemoryRepository;
    use crate::agent_key_tests::Harness;
    use crate::agent_keys::{active_key, key_version};

    #[async_trait::async_trait]
    impl Harness for InMemoryRepository {
        async fn key_state(&self, key_hash: &str) -> Option<KeyState> {
            let state = self.state.read().await;
            state.agent_keys.get(key_hash).map(|key| key.state)
        }

        async fn secret_of(&self, agent_id: &str) -> Option<AgentSecret> {
            self.state.read().await.agent_secrets.get(agent_id).cloned()
        }

        async fn older_release_writes(&self, agent: AgentProfile, secret: Option<AgentSecret>) {
            let mut state = self.state.write().await;
            if let Some(secret) = secret {
                state.agent_secrets.insert(agent.id.clone(), secret);
            }
            state.agents.insert(agent.id.clone(), agent);
        }

        async fn register(&self, agent: AgentProfile, key_hash: &str) {
            let key = active_key(&agent, key_version(&agent));
            let mut state = self.state.write().await;
            state.agent_keys.insert(key_hash.to_owned(), key);
            state.agents.insert(agent.id.clone(), agent);
        }

        async fn adopt(&self, agent_id: &str, key_hash: &str) -> Result<(), DomainError> {
            let mut state = self.state.write().await;
            state.adopt_key(agent_id, key_hash).map(drop)
        }
    }
}
