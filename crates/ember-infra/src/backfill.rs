//! `hub projects backfill`. See `docs/design/projects.md`, section 8.2.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ember_domain::DomainError;

use crate::artifacts::FileBackfill;
use crate::projects::{ContentKind, ProjectStore};

pub const BATCH_SIZE: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    DryRun,
    Run,
    Check,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub mode: Mode,
    /// File ids to accept, from `--accept-files`.
    pub accept: Vec<String>,
}

impl Options {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            accept: Vec::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Report {
    /// Documents that got the field.
    pub filled: BTreeMap<ContentKind, usize>,
    /// Documents that are still without it.
    pub missing: BTreeMap<ContentKind, Vec<String>>,
    pub files_filled: usize,
    pub files_deleted: usize,
    /// Files that are left and not accepted, with the reason.
    pub files_left: BTreeMap<String, String>,
    pub files_accepted: Vec<String>,
    pub content_only: usize,
    pub reserved_agents: Vec<String>,
    /// Why the run or the check did not succeed.
    pub failures: Vec<String>,
}

impl Report {
    pub fn success(&self) -> bool {
        self.failures.is_empty()
    }

    /// Counts only, never content. With `list`, also the ids of what is left.
    pub fn render(&self, _list: bool) -> String {
        String::new()
    }
}

pub async fn backfill(
    _store: &dyn ProjectStore,
    _files: &dyn FileBackfill,
    _options: &Options,
    _now: DateTime<Utc>,
) -> Result<Report, DomainError> {
    Err(DomainError::Internal("not implemented".into()))
}

/// The arguments after the name of the executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub mode: Mode,
    pub list: bool,
    pub accept_files: Option<String>,
}

pub fn parse_args(_args: &[String]) -> Result<Args, String> {
    Err("not implemented".into())
}

/// The file ids in the text of `--accept-files`.
pub fn parse_accept_list(_text: &str) -> Result<Vec<String>, DomainError> {
    Err(DomainError::Internal("not implemented".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Result<Args, String> {
        let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        parse_args(&args)
    }

    #[test]
    fn the_three_forms_and_list() {
        let run = args("projects backfill").expect("run");
        assert_eq!(
            (run.mode, run.list, run.accept_files),
            (Mode::Run, false, None)
        );
        let dry = args("projects backfill --dry-run --list").expect("dry");
        assert_eq!((dry.mode, dry.list), (Mode::DryRun, true));
        let check = args("projects backfill --check").expect("check");
        assert_eq!(check.mode, Mode::Check);
        let accept = args("projects backfill --accept-files ids.txt").expect("accept");
        assert_eq!(accept.accept_files.as_deref(), Some("ids.txt"));
    }

    #[test]
    fn an_accept_list_takes_ids_and_file_lines() {
        let text = "# broken\n\nfile 1a-b\n  c_d  \n";
        assert_eq!(parse_accept_list(text).expect("ids"), ["1a-b", "c_d"]);
        for bad in ["thread t1", "../x", "two words"] {
            assert!(
                matches!(parse_accept_list(bad), Err(DomainError::InvalidInput(_))),
                "{bad}"
            );
        }
    }
}
