//! `hub tasks backfill-runs`. See `docs/design/agent-connector-protocol.md`,
//! section 16.1.

use chrono::{DateTime, Utc};
use ember_domain::DomainError;

use crate::firestore_repo::FirestoreRepository;

/// Counts only, never content.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub dry_run: bool,
    pub created: usize,
    pub changed: usize,
    pub running: usize,
    pub waiting_approval: usize,
}

impl Report {
    #[must_use]
    pub fn render(&self) -> String {
        String::new()
    }
}

pub async fn backfill_runs(
    _repo: &FirestoreRepository,
    dry_run: bool,
    _now: DateTime<Utc>,
) -> Result<Report, DomainError> {
    Ok(Report {
        dry_run,
        ..Report::default()
    })
}
