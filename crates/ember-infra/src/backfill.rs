//! `hub projects backfill`. See `docs/design/projects.md`, section 8.2.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use ember_domain::{DEFAULT_PROJECT_ID, DomainError, RESERVED_AGENT_SLUGS};
use sha2::{Digest, Sha256};

use crate::artifacts::{FileBackfill, FileState};
use crate::projects::{ContentKind, ProjectStore, accepted_with};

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
    /// Where the files are: `local` or `gcs`.
    pub file_store: &'static str,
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

    fn left(&self) -> usize {
        self.missing.values().map(Vec::len).sum::<usize>() + self.files_left.len()
    }

    /// Counts only, never content. With `list`, also the ids of what is left.
    pub fn render(&self, list: bool) -> String {
        let per_kind = |count: &dyn Fn(ContentKind) -> usize| {
            ContentKind::ALL
                .map(|kind| format!("{} {}", kind.label(), count(kind)))
                .join(", ")
        };
        let mut lines = vec![
            format!("file store: {}", self.file_store),
            format!(
                "documents filled: {}",
                per_kind(&|kind| self.filled.get(&kind).copied().unwrap_or(0))
            ),
            format!(
                "documents without project_id: {}",
                per_kind(&|kind| self.missing.get(&kind).map_or(0, Vec::len))
            ),
            format!(
                "files: filled {}, deleted while running {}, left {}, accepted {}, \
                 content without metadata {}",
                self.files_filled,
                self.files_deleted,
                self.files_left.len(),
                self.files_accepted.len(),
                self.content_only
            ),
            format!(
                "active agents with a reserved slug: {}",
                self.reserved_agents.len()
            ),
        ];
        let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
        for reason in self.files_left.values() {
            *reasons.entry(reason).or_default() += 1;
        }
        lines.extend(
            reasons
                .iter()
                .map(|(reason, count)| format!("files left, {reason}: {count}")),
        );
        if list {
            for (kind, ids) in &self.missing {
                lines.extend(ids.iter().map(|id| format!("{} {id}", kind.label())));
            }
            lines.extend(self.files_left.keys().map(|id| format!("file {id}")));
            lines.extend(
                self.files_accepted
                    .iter()
                    .map(|id| format!("accepted_file {id}")),
            );
            lines.extend(
                self.reserved_agents
                    .iter()
                    .map(|id| format!("reserved_agent {id}")),
            );
        }
        lines.join("\n") + "\n"
    }
}

fn hash(id: &str) -> String {
    Sha256::digest(id.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Adds the field wherever it is missing. Gives the reasons of the files that
/// could not be changed.
async fn fill(
    store: &dyn ProjectStore,
    files: &dyn FileBackfill,
    accept: &BTreeSet<String>,
    report: &mut Report,
    now: DateTime<Utc>,
) -> Result<BTreeMap<String, String>, DomainError> {
    // Refuses a list that is too long before anything is written.
    if !accept.is_empty() {
        accepted_with(&store.accepted_files().await?, accept)?;
    }
    store.ensure_default_project(now).await?;
    store.ensure_project_counter().await?;
    if !accept.is_empty() {
        store.accept_files(accept).await?;
    }
    for kind in ContentKind::ALL {
        let ids = store.ids_without_project(kind).await?;
        for batch in ids.chunks(BATCH_SIZE) {
            let written = store.add_default_project(kind, batch).await?;
            *report.filled.entry(kind).or_default() += written;
        }
    }
    let mut reasons = BTreeMap::new();
    for id in files.list_files().await?.ids {
        match files.fill_project(&id, true).await? {
            FileState::Filled => report.files_filled += 1,
            FileState::Deleted => report.files_deleted += 1,
            FileState::Unchangeable(reason) => {
                reasons.insert(id, reason);
            }
            FileState::Present | FileState::Missing => {}
        }
    }
    Ok(reasons)
}

pub async fn backfill(
    store: &dyn ProjectStore,
    files: &dyn FileBackfill,
    options: &Options,
    now: DateTime<Utc>,
) -> Result<Report, DomainError> {
    if options.mode != Mode::Run && !options.accept.is_empty() {
        return Err(DomainError::InvalidInput(
            "files are accepted only by a run".into(),
        ));
    }
    let accept: BTreeSet<String> = options.accept.iter().map(|id| hash(id)).collect();
    let mut report = Report {
        file_store: files.kind(),
        ..Report::default()
    };
    let reasons = if options.mode == Mode::Run {
        fill(store, files, &accept, &mut report, now).await?
    } else {
        BTreeMap::new()
    };

    // What is left, read again from the start.
    for kind in ContentKind::ALL {
        let ids = store.ids_without_project(kind).await?;
        report.missing.insert(kind, ids);
    }
    let accepted = store.accepted_files().await?;
    let list = files.list_files().await?;
    report.content_only = list.content_only;
    for id in list.ids {
        let reason = match files.fill_project(&id, false).await? {
            FileState::Present | FileState::Filled => continue,
            FileState::Deleted => {
                report.files_deleted += usize::from(options.mode != Mode::Run);
                continue;
            }
            FileState::Missing => reasons
                .get(&id)
                .cloned()
                .unwrap_or_else(|| "no project_id".to_owned()),
            FileState::Unchangeable(reason) => reasons.get(&id).cloned().unwrap_or(reason),
        };
        if accepted.contains(&hash(&id)) {
            report.files_accepted.push(id);
        } else {
            report.files_left.insert(id, reason);
        }
    }
    report.reserved_agents = store.active_agents_with_slug(&RESERVED_AGENT_SLUGS).await?;

    let left = report.left();
    let left_message = || format!("{left} left without a project_id");
    match options.mode {
        Mode::DryRun => {}
        Mode::Run => {
            store.record_backfill(left == 0, now).await?;
            if left > 0 {
                report.failures.push(left_message());
            }
        }
        Mode::Check => {
            if left > 0 {
                report.failures.push(left_message());
            }
            let general = store.get_project(DEFAULT_PROJECT_ID).await?;
            if general.as_ref().and_then(|p| p.backfilled_at).is_none() {
                report
                    .failures
                    .push("backfilled_at is not set: no run was complete".into());
            }
            if general.and_then(|p| p.backfill_failed_at).is_some() {
                report
                    .failures
                    .push("backfill_failed_at is set: the last run was not complete".into());
            }
        }
    }
    Ok(report)
}

pub const USAGE: &str = "usage: ember-hub                        start the server
       ember-hub projects backfill [--dry-run | --check] [--list]
       ember-hub projects backfill [--list] [--accept-files <path>]";

/// The arguments after the name of the executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub mode: Mode,
    pub list: bool,
    pub accept_files: Option<String>,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut args = args.iter().map(String::as_str);
    if (args.next(), args.next()) != (Some("projects"), Some("backfill")) {
        return Err("unknown command".into());
    }
    let mut parsed = Args {
        mode: Mode::Run,
        list: false,
        accept_files: None,
    };
    while let Some(arg) = args.next() {
        match arg {
            "--dry-run" | "--check" if parsed.mode != Mode::Run => {
                return Err("use only one of --dry-run and --check".into());
            }
            "--dry-run" => parsed.mode = Mode::DryRun,
            "--check" => parsed.mode = Mode::Check,
            "--list" => parsed.list = true,
            "--accept-files" => {
                let path = args.next().ok_or("--accept-files needs a path")?;
                parsed.accept_files = Some(path.to_owned());
            }
            _ => return Err("unknown argument".into()),
        }
    }
    if parsed.mode != Mode::Run && parsed.accept_files.is_some() {
        return Err("--accept-files cannot be used with --dry-run or --check".into());
    }
    Ok(parsed)
}

/// The file ids in the text of `--accept-files`.
pub fn parse_accept_list(text: &str) -> Result<Vec<String>, DomainError> {
    let mut ids = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let id = line.strip_prefix("file ").unwrap_or(line);
        if !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            // The line is not repeated: the file may not be a list of ids.
            return Err(DomainError::InvalidInput(format!(
                "line {} of the accept list is not a file id",
                number + 1
            )));
        }
        ids.push(id.to_owned());
    }
    Ok(ids)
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
