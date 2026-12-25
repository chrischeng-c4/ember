//! What both repositories write and refuse for `agent_keys`
//! (`docs/design/agent-enrollment.md`, section 5.2). They only read and write.

use ember_domain::enrollment::{AuditAction, AuditEvent, Machine};
use ember_domain::{
    AgentKey, AgentProfile, AgentSecret, AgentStatus, DomainError, KeyCheck, KeySetBy, KeyState,
    RevokedBy, check_agent_key, is_registered_agent, verify_hash_ct,
};

use crate::repo::KeyAdoption;

pub(crate) fn unknown_key() -> DomainError {
    DomainError::Unauthorized("unknown agent API key".into())
}

pub(crate) fn revoked_key() -> DomainError {
    DomainError::Unauthorized("agent API key is revoked".into())
}

pub(crate) fn key_in_use() -> DomainError {
    DomainError::KeyInUse("this key belongs to another agent".into())
}

/// The refusal of a key that is, or has just become, `state`.
pub(crate) fn refusal(state: KeyState) -> DomainError {
    match state {
        KeyState::Revoked => revoked_key(),
        KeyState::Active | KeyState::Replaced => unknown_key(),
    }
}

/// The active document of a key of `agent` that is its `version`th.
pub(crate) fn active_key(agent: &AgentProfile, version: u64) -> AgentKey {
    AgentKey {
        agent_id: agent.id.clone(),
        machine_id: agent.machine_id.clone(),
        key_version: version,
        state: KeyState::Active,
    }
}

pub(crate) fn key_version(agent: &AgentProfile) -> u64 {
    agent.key_version.unwrap_or(1)
}

/// What the first request of an existing agent does, with `secret` and the
/// document `key` of `key_hash` as they are now: the document to create, or
/// none if another request was faster.
pub(crate) fn adopt(
    key_hash: &str,
    agent: Option<&AgentProfile>,
    secret: Option<&AgentSecret>,
    key: Option<&AgentKey>,
) -> Result<Option<AgentKey>, DomainError> {
    let (Some(agent), Some(secret)) = (agent, secret) else {
        return Err(unknown_key());
    };
    // A registered agent is never looked up through `agent_secrets`.
    if !verify_hash_ct(&secret.key_hash, key_hash) || is_registered_agent(agent) {
        return Err(unknown_key());
    }
    if agent.status != AgentStatus::Active || secret.revoked_at.is_some() {
        return Err(revoked_key());
    }
    match key {
        None => Ok(Some(active_key(agent, key_version(agent)))),
        Some(key) if key.state == KeyState::Active && key.agent_id == agent.id => Ok(None),
        Some(_) => Err(unknown_key()),
    }
}

/// What `backfill-keys` has to do with one agent. `key` is the document of the
/// hash in `secret`.
pub(crate) fn adoption(
    agent: &AgentProfile,
    secret: Option<&AgentSecret>,
    key: Option<&AgentKey>,
) -> KeyAdoption {
    if is_registered_agent(agent) || agent.status != AgentStatus::Active {
        return KeyAdoption::NotNeeded;
    }
    if secret.is_none_or(|secret| secret.revoked_at.is_some()) {
        return KeyAdoption::NoKey;
    }
    match key {
        None => KeyAdoption::Created,
        Some(key) if key.state == KeyState::Active && key.agent_id == agent.id => {
            KeyAdoption::Present
        }
        Some(_) => KeyAdoption::Missing,
    }
}

/// One document of `agent_keys` to write.
pub(crate) struct KeyWrite {
    pub(crate) hash: String,
    pub(crate) key: AgentKey,
    /// It must not exist yet.
    pub(crate) new: bool,
}

/// The writes of a replacement or a revoke of `agent`: every active document
/// becomes `to`, and so does the present hash of `agent_secrets` if it has
/// none. `present` is that hash with its document.
pub(crate) fn end_keys(
    agent: &AgentProfile,
    present: Option<(&str, Option<&AgentKey>)>,
    active: Vec<(String, AgentKey)>,
    to: KeyState,
) -> Vec<KeyWrite> {
    let mut writes: Vec<KeyWrite> = active
        .into_iter()
        .map(|(hash, key)| KeyWrite {
            hash,
            key: AgentKey { state: to, ..key },
            new: false,
        })
        .collect();
    if let Some((hash, None)) = present {
        writes.push(KeyWrite {
            hash: hash.to_owned(),
            key: AgentKey {
                state: to,
                ..active_key(agent, key_version(agent))
            },
            new: true,
        });
    }
    writes
}

/// Whether a replacement with `key_hash`, whose document is `key`, has been
/// done already: only if it is the present key of the agent.
pub(crate) fn is_repeat(
    key_hash: &str,
    key: &AgentKey,
    agent: &AgentProfile,
    secret: Option<&AgentSecret>,
) -> bool {
    key.agent_id == agent.id
        && check_agent_key(key_hash, key, Some(agent), secret) == KeyCheck::Accepted
}

/// What a revoke by a person does to the record of a registered agent and its
/// machine: the place is free again, once. Gives the event if it was active.
pub(crate) fn release_revoked(
    agent: &mut AgentProfile,
    machine: Option<&mut Machine>,
    uid: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<AuditEvent> {
    let machine = machine?;
    if agent.status == AgentStatus::Revoked {
        return None;
    }
    if std::mem::take(&mut agent.registration.holds_place) {
        machine.places_used = machine.places_used.saturating_sub(1);
    }
    agent.registration.dormant_at = None;
    agent.registration.revoked_by = Some(RevokedBy::Person);
    let mut event = AuditEvent::new(AuditAction::AgentRevoked, uid, &machine.id, now);
    event.agent_id = Some(agent.id.clone());
    event.project_id = Some(agent.project_id.clone());
    Some(event)
}

/// Changes `agent` for a replacement with `secret`, or refuses it.
pub(crate) fn replace_key(
    agent: &mut AgentProfile,
    old: Option<&AgentSecret>,
    secret: &AgentSecret,
    uid: &str,
) -> Result<Option<AuditEvent>, DomainError> {
    let secret_revoked =
        !is_registered_agent(agent) && old.is_some_and(|old| old.revoked_at.is_some());
    if agent.status == AgentStatus::Revoked || secret_revoked {
        return Err(DomainError::Conflict(format!(
            "agent {} is revoked",
            agent.id
        )));
    }
    // Only a person comes here for a registered agent, its owner.
    if is_registered_agent(agent) {
        agent.registration.key_set_by = Some(KeySetBy::Owner);
    }
    agent.key_version = Some(key_version(agent) + 1);
    agent.key_prefix.clone_from(&secret.key_prefix);
    agent.updated_at = secret.created_at;
    Ok(agent.machine_id.as_ref().map(|machine| {
        let action = AuditAction::AgentKeyReplaced;
        let mut event = AuditEvent::new(action, uid, machine, secret.created_at);
        event.agent_id = Some(agent.id.clone());
        event.project_id = Some(agent.project_id.clone());
        event
    }))
}
