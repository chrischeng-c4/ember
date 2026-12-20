//! `hub tasks backfill-runs`. See `docs/design/agent-connector-protocol.md`,
//! section 16.1.

use chrono::{DateTime, Utc};
use ember_domain::{DomainError, TaskStatus};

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
        let (create, change) = if self.dry_run {
            ("to create", "to change")
        } else {
            ("created", "changed")
        };
        format!(
            "run records {create}: {}\nrun records {change}: {}\n\
             tasks running: {}\ntasks waiting_approval: {}\n",
            self.created, self.changed, self.running, self.waiting_approval
        )
    }
}

pub const USAGE: &str = "       ember-hub tasks backfill-runs [--dry-run]";

/// The arguments after `tasks`: whether it is a dry run.
pub fn parse_args(args: &[String]) -> Result<bool, String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["backfill-runs"] => Ok(false),
        ["backfill-runs", "--dry-run"] => Ok(true),
        _ => Err("unknown command".into()),
    }
}

/// Writes the run record of every open task, and closes the open record of an
/// ended one. It never writes a task, a claim or a slot.
pub async fn backfill_runs(
    repo: &FirestoreRepository,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<Report, DomainError> {
    let mut report = Report {
        dry_run,
        ..Report::default()
    };
    for id in repo.open_task_ids().await? {
        let step = if dry_run {
            repo.plan_run(&id, now).await?
        } else {
            repo.backfill_run(&id, now).await?
        };
        report.created += usize::from(step.created);
        report.changed += usize::from(step.changed);
        report.running += usize::from(step.status == Some(TaskStatus::Running));
        report.waiting_approval += usize::from(step.status == Some(TaskStatus::WaitingApproval));
    }
    Ok(report)
}
