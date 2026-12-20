//! `ember-hub agents backfill-keys` (`docs/design/agent-enrollment.md`,
//! section 5.2): adds the key documents of agents that send no request.

use chrono::{DateTime, Utc};
use ember_domain::DomainError;

use crate::repo::Repository;

pub const USAGE: &str = "       ember-hub agents backfill-keys [--dry-run]";

/// Counts only, never a key or a hash.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub dry_run: bool,
    /// Added, or to add in a dry run.
    pub created: usize,
    /// Hand-made agents without a key that works.
    pub without_key: usize,
    /// Hand-made agents whose present key has no active document.
    pub missing: usize,
    pub failures: usize,
}

impl Report {
    #[must_use]
    pub fn render(&self) -> String {
        todo!()
    }

    #[must_use]
    pub fn success(&self) -> bool {
        todo!()
    }
}

/// The arguments after `agents`: whether it is a dry run.
pub fn parse_args(_args: &[String]) -> Result<bool, String> {
    todo!()
}

pub async fn backfill_keys(
    _repo: &dyn Repository,
    _dry_run: bool,
    _now: DateTime<Utc>,
) -> Result<Report, DomainError> {
    todo!()
}
