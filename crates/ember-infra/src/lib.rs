//! Infrastructure adapters for Ember (Firestore, GCS, FCM, Auth).

#[cfg(test)]
mod agent_key_tests;
mod agent_keys;
pub mod artifacts;
pub mod auth;
pub mod backfill;
pub mod config;
pub mod enrollment;
#[cfg(test)]
mod enrollment_tests;
pub mod firestore_repo;
pub mod key_backfill;
pub mod log_redact;
pub mod memory_repo;
pub mod projects;
pub mod push;
pub mod repo;
pub mod run_backfill;
#[cfg(test)]
mod test_wait;
#[cfg(test)]
mod test_wait_tests;

pub use artifacts::{
    ArtifactStore, FileBackfill, FileList, FileState, GcsArtifactStore, LocalArtifactStore,
};
pub use auth::{AgentAuth, HumanAuth};
pub use config::{EmberInfra, EmberRuntimeConfig};
pub use enrollment::{Decided, EnrollmentStore, TimeSource};
pub use firestore_repo::FirestoreRepository;
pub use memory_repo::{Gate, InMemoryRepository, Refusals};
pub use projects::{ContentKind, ProjectAdmin, ProjectStore};
pub use push::{FcmNotifier, PushEvent, PushNotifier, RecordingNotifier};
pub use repo::{KeyAdoption, POLL_TASK_LIMIT, Polled, Repository};
pub use weave_firebase::{AuthError, FirebaseAuth, FirebaseAuthClaims};

/// Installs the default rustls `aws-lc-rs` crypto provider once per process.
///
/// Safe to call repeatedly; ignores the error if a provider is already installed.
pub fn install_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}
