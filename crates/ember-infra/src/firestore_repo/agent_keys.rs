//! The key documents and the slugs of agents in Firestore
//! (`docs/design/agent-enrollment.md`, sections 5.2 and 5.3).

use chrono::{DateTime, Utc};
use ember_domain::{AgentProfile, AgentSecret, DomainError};

use super::FirestoreRepository;

#[cfg(test)]
impl FirestoreRepository {
    async fn try_adopt_key(
        &self,
        _agent_id: &str,
        _key_hash: &str,
        _between: impl Future<Output = ()>,
    ) -> Result<Result<AgentProfile, DomainError>, DomainError> {
        todo!()
    }

    async fn try_rotate_agent_key_between(
        &self,
        _agent_id: &str,
        _new_secret: &AgentSecret,
        _between: impl Future<Output = ()>,
    ) -> Result<Result<AgentProfile, DomainError>, DomainError> {
        todo!()
    }

    async fn try_revoke_agent_between(
        &self,
        _agent_id: &str,
        _now: DateTime<Utc>,
        _between: impl Future<Output = ()>,
    ) -> Result<Result<AgentProfile, DomainError>, DomainError> {
        todo!()
    }
}

#[cfg(test)]
mod tests;
