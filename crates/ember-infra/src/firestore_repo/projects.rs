//! Projects in Firestore (`docs/design/projects.md`, sections 4 and 9).

#[cfg(test)]
use super::FirestoreRepository;

#[cfg(test)]
impl FirestoreRepository {
    /// The next transaction that checks the status of a project waits after it
    /// has read it, before it writes.
    fn pause_at_project_check(&self) -> crate::memory_repo::Gate {
        let gate = crate::memory_repo::Gate::default();
        *self.held.lock().expect("gate") = Some(gate.clone());
        gate
    }
}

#[cfg(test)]
mod tests;
