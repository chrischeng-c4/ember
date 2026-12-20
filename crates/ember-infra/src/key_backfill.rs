//! `ember-hub agents backfill-keys` (`docs/design/agent-enrollment.md`,
//! section 5.2): adds the key documents of agents that send no request.

use chrono::{DateTime, Utc};
use ember_domain::DomainError;

use crate::repo::{KeyAdoption, Repository};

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
        let create = if self.dry_run { "to create" } else { "created" };
        format!(
            "key documents {create}: {}\nhand-made agents without a key: {}\n\
             hand-made agents without an active key document: {}\nagents that failed: {}\n",
            self.created, self.without_key, self.missing, self.failures
        )
    }

    /// Nothing is left: the mark is set, unless this was a dry run.
    #[must_use]
    pub fn success(&self) -> bool {
        self.missing == 0 && self.failures == 0
    }
}

/// The arguments after `agents`: whether it is a dry run.
pub fn parse_args(args: &[String]) -> Result<bool, String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["backfill-keys"] => Ok(false),
        ["backfill-keys", "--dry-run"] => Ok(true),
        _ => Err("unknown command".into()),
    }
}

/// Removes the mark, adds the document of every hand-made agent that is not
/// revoked, and sets the mark if a second pass finds none without one. A dry run
/// writes nothing.
pub async fn backfill_keys(
    repo: &dyn Repository,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<Report, DomainError> {
    let mut report = Report {
        dry_run,
        ..Report::default()
    };
    if !dry_run {
        repo.set_agent_keys_mark(None).await?;
    }
    for id in repo.agent_ids().await? {
        match repo.adopt_agent_key(&id, dry_run).await {
            Ok(KeyAdoption::Created) => report.created += 1,
            Ok(KeyAdoption::NoKey) => report.without_key += 1,
            Ok(KeyAdoption::Missing) if dry_run => report.missing += 1,
            Ok(KeyAdoption::NotNeeded | KeyAdoption::Present | KeyAdoption::Missing) => {}
            // One agent does not stop the others.
            Err(err) => {
                tracing::warn!(agent = %id, %err, "the key document was not checked");
                if dry_run {
                    report.failures += 1;
                }
            }
        }
    }
    if dry_run {
        return Ok(report);
    }
    // Read again: keys can have changed meanwhile.
    for id in repo.agent_ids().await? {
        match repo.adopt_agent_key(&id, true).await {
            Ok(KeyAdoption::Created | KeyAdoption::Missing) => report.missing += 1,
            Ok(KeyAdoption::NotNeeded | KeyAdoption::NoKey | KeyAdoption::Present) => {}
            Err(err) => {
                tracing::warn!(agent = %id, %err, "the key document was not checked");
                report.failures += 1;
            }
        }
    }
    if report.success() {
        repo.set_agent_keys_mark(Some(now)).await?;
    }
    Ok(report)
}
