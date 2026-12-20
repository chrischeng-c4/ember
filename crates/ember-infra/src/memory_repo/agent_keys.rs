//! The key documents of the in-memory repository.

#[cfg(test)]
mod harness {
    use ember_domain::{AgentProfile, AgentSecret, DomainError, KeyState};

    use super::super::InMemoryRepository;
    use crate::agent_key_tests::Harness;

    #[async_trait::async_trait]
    impl Harness for InMemoryRepository {
        async fn key_state(&self, _key_hash: &str) -> Option<KeyState> {
            todo!()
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

        async fn register(&self, _agent: AgentProfile, _key_hash: &str) {
            todo!()
        }

        async fn adopt(&self, _agent_id: &str, _key_hash: &str) -> Result<(), DomainError> {
            todo!()
        }
    }
}
