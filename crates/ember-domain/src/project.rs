//! Projects. See `docs/design/projects.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

use crate::agent_key::is_registered_id;
use crate::error::DomainError;
use crate::model::{AgentProfile, Task, TaskStatus};
use crate::rules::{parse_mentions, slugify_agent_name};

/// The id of the project "General". It never changes.
pub const DEFAULT_PROJECT_ID: &str = "default";

const MAX_NAME_CHARS: usize = 64;
const MAX_SLUG_CHARS: usize = 40;
/// Never given to a new project. `general` belongs to the default one.
const RESERVED_PROJECT_SLUGS: [&str; 3] = ["all", "default", "general"];

/// The value of `project_id` for what was stored before projects. Only for
/// reading: code that creates something must name its project.
pub(crate) fn default_project_id() -> String {
    DEFAULT_PROJECT_ID.to_owned()
}

/// Reads a stored `project_id` that may also be `null` or empty.
pub(crate) fn stored_project_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|id| !id.is_empty())
        .unwrap_or_else(default_project_id))
}

/// Whether two stored `project_id` values name the same project. Every check of
/// a project uses this one function.
///
/// Until P6 a missing or empty one means General (section 8.3). From then on it
/// is equal to nothing.
pub fn same_project(one: &str, other: &str) -> bool {
    fn until_p6(id: &str) -> &str {
        if id.is_empty() {
            DEFAULT_PROJECT_ID
        } else {
            id
        }
    }
    until_p6(one) == until_p6(other)
}

/// Whether content of the project `content` is in the project of an agent. For
/// a registered agent a missing project is equal to nothing, also before P6.
pub fn in_project(agent_id: &str, agent_project: &str, content: &str) -> bool {
    if is_registered_id(agent_id) {
        !agent_project.is_empty() && agent_project == content
    } else {
        same_project(agent_project, content)
    }
}

/// An agent as the access rules see it: who it is and its one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentScope<'a> {
    pub id: &'a str,
    pub project_id: &'a str,
}

impl<'a> From<&'a AgentProfile> for AgentScope<'a> {
    fn from(agent: &'a AgentProfile) -> Self {
        Self {
            id: &agent.id,
            project_id: &agent.project_id,
        }
    }
}

impl AgentScope<'_> {
    /// Refuses a task of another project exactly like one that does not exist.
    pub fn ensure_task(&self, task: &Task) -> Result<(), DomainError> {
        if in_project(self.id, self.project_id, &task.project_id) {
            Ok(())
        } else {
            Err(DomainError::NotFound(format!("task {}", task.id)))
        }
    }
}

/// Whether a store can have a document with this id. No agent has another one.
pub fn can_be_document_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 1500
        && !id.contains('/')
        && id != "."
        && id != ".."
        && !(id.len() >= 4 && id.starts_with("__") && id.ends_with("__"))
}

/// Refuses to assign work in `project_id` to an agent of another project, or
/// to one that does not exist.
pub fn ensure_assignable(
    agent: Option<&AgentProfile>,
    project_id: &str,
) -> Result<(), DomainError> {
    if agent.is_some_and(|agent| in_project(&agent.id, &agent.project_id, project_id)) {
        Ok(())
    } else {
        Err(DomainError::AgentNotInProject(
            "this agent is not in the project of the thread".into(),
        ))
    }
}

/// The files of a completed task: each id once, in the order given.
pub fn task_artifact_ids(ids: Vec<String>) -> Result<Vec<String>, DomainError> {
    let mut seen = HashSet::new();
    let ids: Vec<String> = ids
        .into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect();
    if ids.len() > MAX_TASK_ARTIFACTS {
        return Err(DomainError::InvalidInput(format!(
            "a task takes at most {MAX_TASK_ARTIFACTS} artifact_ids"
        )));
    }
    Ok(ids)
}

/// What an agent learns about its own project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub status: ProjectStatus,
}

impl ProjectSummary {
    /// General, as it is before its document exists.
    pub fn general() -> Self {
        Self {
            id: DEFAULT_PROJECT_ID.into(),
            name: "General".into(),
            slug: "general".into(),
            status: ProjectStatus::Active,
        }
    }
}

impl From<Project> for ProjectSummary {
    fn from(project: Project) -> Self {
        Self {
            id: project.id,
            name: project.name,
            slug: project.slug,
            status: project.status,
        }
    }
}

/// At most this many different slugs of one text are looked up.
const MAX_MENTION_LOOKUPS: usize = 20;
/// How many files a completed task can name, after repeats are removed.
pub const MAX_TASK_ARTIFACTS: usize = 100;

/// The slugs of `content` that can call an agent: without the reserved words,
/// and at most 20.
pub fn mention_candidates(content: &str) -> Vec<String> {
    parse_mentions(content)
        .into_iter()
        .filter(|slug| !RESERVED_AGENT_SLUGS.contains(&slug.as_str()))
        .take(MAX_MENTION_LOOKUPS)
        .collect()
}

/// How many active projects there can be, and how many in total.
pub const MAX_ACTIVE_PROJECTS: u64 = 100;
pub const MAX_PROJECTS: u64 = 500;
/// The `cancel_reason` of a task that an archive cancelled.
pub const CANCEL_REASON_PROJECT_ARCHIVED: &str = "project_archived";
/// The states of a task that is not ended.
pub const OPEN_TASK_STATUSES: [TaskStatus; 3] = [
    TaskStatus::Queued,
    TaskStatus::Running,
    TaskStatus::WaitingApproval,
];

/// Refuses work in an archived project. A project without a document is active.
pub fn ensure_project_open(project: Option<&Project>) -> Result<(), DomainError> {
    match project {
        Some(project) if project.status == ProjectStatus::Archived => Err(
            DomainError::ProjectArchived("this project is archived".into()),
        ),
        _ => Ok(()),
    }
}

/// The project of new content of a person: the one named, else General while
/// there is nothing to choose from.
pub fn choose_project(
    named: Option<&str>,
    counter: Option<ProjectCounter>,
) -> Result<String, DomainError> {
    if let Some(named) = named.filter(|id| !id.is_empty()) {
        return Ok(named.to_owned());
    }
    if counter.is_some_and(|counter| counter.active > 1) {
        return Err(DomainError::ProjectNotChosen(
            "Reload this page to choose a project.".into(),
        ));
    }
    Ok(DEFAULT_PROJECT_ID.to_owned())
}

/// Whether a client may give a new project this id.
pub fn is_new_project_id(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => matches!(c, '0'..='9' | 'a'..='f'),
        })
}

/// The first step of an archive request. `expected` is the `archive_seq` of the
/// request: with it, the request only continues that archive. `true` if the
/// project was changed.
pub fn start_archive(
    project: &mut Project,
    expected: Option<u64>,
    by: &str,
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let over = || DomainError::Conflict("this archive is over".into());
    if project.status == ProjectStatus::Archived {
        return match expected {
            Some(seq) if seq != project.archive_seq => Err(over()),
            _ => Ok(false),
        };
    }
    if expected.is_some() {
        return Err(over());
    }
    project.status = ProjectStatus::Archived;
    project.cleanup_pending = true;
    project.archive_seq += 1;
    project.archived_at = Some(now);
    project.archived_by = Some(by.to_owned());
    project.updated_at = now;
    Ok(true)
}

/// Every later transaction of an archive goes on only if it is still that one.
pub fn ensure_same_archive(project: &Project, archive_seq: u64) -> Result<(), DomainError> {
    if project.status == ProjectStatus::Archived && project.archive_seq == archive_seq {
        Ok(())
    } else {
        Err(DomainError::Conflict("this archive is over".into()))
    }
}

/// `true` if the project was changed.
pub fn unarchive(project: &mut Project, now: DateTime<Utc>) -> Result<bool, DomainError> {
    if project.status == ProjectStatus::Active {
        return Ok(false);
    }
    if project.cleanup_pending {
        return Err(DomainError::ProjectCleanupPending(
            "tasks of this project are still being cancelled".into(),
        ));
    }
    project.status = ProjectStatus::Active;
    project.archived_at = None;
    project.archived_by = None;
    project.updated_at = now;
    Ok(true)
}

/// Cancels a task of an archived project. `false` if it has ended already.
pub fn cancel_for_archive(task: &mut Task, now: DateTime<Utc>) -> bool {
    if task.status.is_terminal() {
        return false;
    }
    task.cancelled_while_running = task.status == TaskStatus::Running;
    task.cancel_reason = Some(CANCEL_REASON_PROJECT_ARCHIVED.to_owned());
    task.status = TaskStatus::Cancelled;
    task.claimed_by_agent_id = None;
    task.lease_expires_at = None;
    task.updated_at = now;
    true
}

/// The `candidates` that name an agent of `project_id`, in their order, each
/// with that agent's id. `found` are the agents that have one of the slugs.
pub fn mentioned_in_project(
    candidates: Vec<String>,
    found: &[AgentProfile],
    project_id: &str,
) -> Vec<(String, String)> {
    candidates
        .into_iter()
        .filter_map(|slug| {
            let agent = found
                .iter()
                .find(|a| a.slug == slug && same_project(&a.project_id, project_id))?;
            Some((slug, agent.id.clone()))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    Active,
    Archived,
}

/// The record `projects/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub status: ProjectStatus,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub archived_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub archived_by: Option<String>,
    #[serde(default)]
    pub cleanup_pending: bool,
    #[serde(default)]
    pub archive_seq: u64,
    /// Only on the default project: when a backfill run was last complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backfilled_at: Option<DateTime<Utc>>,
    /// Only on the default project: a later run that could not finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backfill_failed_at: Option<DateTime<Utc>>,
    /// The machines that got the project when it was created, so that a
    /// repeat of that request can be told from another one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_machines: Vec<String>,
}

/// What a project is stored from. The repository gives it its slug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProject {
    pub id: String,
    pub name: String,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

/// The document `project_counters/hub`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCounter {
    pub active: u64,
    pub total: u64,
}

/// Slugs that no agent gets and that call nobody in a text.
pub const RESERVED_AGENT_SLUGS: [&str; 5] = ["all", "everyone", "here", "system", "ember"];

/// The slugs to try for a new project, the best one first.
pub fn project_slug_candidates(name: &str, id: &str) -> Vec<String> {
    let part = |count: usize| id.chars().take(count).collect::<String>();
    let mut base: String = slugify_agent_name(name)
        .chars()
        .take(MAX_SLUG_CHARS)
        .collect();
    base.truncate(base.trim_end_matches('-').len());
    if base.is_empty() {
        base = format!("project-{}", part(8));
    }
    let plain = (!RESERVED_PROJECT_SLUGS.contains(&base.as_str())).then(|| base.clone());
    plain
        .into_iter()
        .chain([4, 8].map(|count| format!("{base}-{}", part(count))))
        .collect()
}

/// Characters with the Unicode property `Bidi_Control`.
fn changes_direction(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Spaces, `Default_Ignorable_Code_Point`, the interlinear annotation
/// characters and the empty Braille pattern.
fn is_invisible(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFB}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

/// Cleans a name that people read: removes control characters and characters
/// that change the text direction, then spaces at both ends, and normalizes to
/// NFC. Then 1 to 64 Unicode scalar values must be left, one of them visible.
pub fn clean_name(raw: &str) -> Result<String, DomainError> {
    let kept: String = raw
        .chars()
        .filter(|&c| !c.is_control() && !changes_direction(c))
        .collect();
    let name: String = kept.trim().nfc().collect();
    if !(1..=MAX_NAME_CHARS).contains(&name.chars().count()) {
        return Err(DomainError::InvalidInput(format!(
            "a name must have 1 to {MAX_NAME_CHARS} characters"
        )));
    }
    if name.chars().all(is_invisible) {
        return Err(DomainError::InvalidInput(
            "a name must have a visible character".into(),
        ));
    }
    Ok(name)
}
