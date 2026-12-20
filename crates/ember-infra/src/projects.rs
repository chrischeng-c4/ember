//! Storage of projects, and what the backfill needs from the database.

use std::collections::BTreeSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ember_domain::{
    DEFAULT_PROJECT_ID, DomainError, MAX_ACTIVE_PROJECTS, MAX_PROJECTS, NewProject, Project,
    ProjectCounter, ProjectStatus, clean_name, project_slug_candidates,
};

/// The kinds of documents that have a `project_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContentKind {
    Thread,
    Task,
    Agent,
    Memory,
}

impl ContentKind {
    pub const ALL: [Self; 4] = [Self::Thread, Self::Task, Self::Agent, Self::Memory];

    pub fn label(self) -> &'static str {
        match self {
            Self::Thread => "thread",
            Self::Task => "task",
            Self::Agent => "agent",
            Self::Memory => "memory",
        }
    }
}

const MAX_ACCEPTED_FILES: usize = 1000;

/// The record of a new project, still without a slug, and the slugs to try.
pub(crate) fn prepare_project(new: NewProject) -> Result<(Project, Vec<String>), DomainError> {
    if new.id == DEFAULT_PROJECT_ID {
        return Err(project_exists(&new.id));
    }
    let name = clean_name(&new.name)?;
    let candidates = project_slug_candidates(&name, &new.id);
    let project = record(new.id, name, String::new(), new.created_by, new.created_at);
    Ok((project, candidates))
}

pub(crate) fn default_project(now: DateTime<Utc>) -> Project {
    record(
        DEFAULT_PROJECT_ID.into(),
        "General".into(),
        "general".into(),
        "system".into(),
        now,
    )
}

fn record(id: String, name: String, slug: String, by: String, at: DateTime<Utc>) -> Project {
    Project {
        id,
        name,
        slug,
        status: ProjectStatus::Active,
        created_by: by,
        created_at: at,
        updated_at: at,
        archived_at: None,
        archived_by: None,
        cleanup_pending: false,
        archive_seq: 0,
        backfilled_at: None,
        backfill_failed_at: None,
        created_machines: Vec::new(),
    }
}

pub(crate) fn project_exists(id: &str) -> DomainError {
    DomainError::Conflict(format!("project {id} already exists"))
}

pub(crate) fn no_free_slug() -> DomainError {
    DomainError::Conflict("no free slug for this project".into())
}

pub(crate) fn count_projects<'a>(projects: impl Iterator<Item = &'a Project>) -> ProjectCounter {
    projects.fold(
        ProjectCounter {
            active: 0,
            total: 0,
        },
        |counter, project| ProjectCounter {
            active: counter.active + u64::from(project.status == ProjectStatus::Active),
            total: counter.total + 1,
        },
    )
}

pub(crate) fn project_not_found(id: &str) -> DomainError {
    DomainError::NotFound(format!("project {id}"))
}

pub(crate) fn backfill_required() -> DomainError {
    DomainError::BackfillRequired("run the backfill of projects first".into())
}

pub(crate) fn project_limit() -> DomainError {
    DomainError::ProjectLimit(format!(
        "at most {MAX_ACTIVE_PROJECTS} active projects and {MAX_PROJECTS} in total"
    ))
}

/// What a creation with a used id gets: the stored project if it is a repeat.
pub(crate) fn repeated_creation(stored: &Project, new: &Project) -> Result<Project, DomainError> {
    if stored.name == new.name
        && stored.created_by == new.created_by
        && stored.created_machines == new.created_machines
    {
        Ok(stored.clone())
    } else {
        Err(project_exists(&new.id))
    }
}

/// The counter with one more project, if there may be one. `general` is the
/// stored default project.
pub(crate) fn room_for_project(
    general: Option<&Project>,
    counter: Option<ProjectCounter>,
) -> Result<ProjectCounter, DomainError> {
    let counter = counter
        .filter(|_| general.is_some_and(|p| p.backfilled_at.is_some()))
        .ok_or_else(backfill_required)?;
    if counter.active >= MAX_ACTIVE_PROJECTS || counter.total >= MAX_PROJECTS {
        return Err(project_limit());
    }
    Ok(ProjectCounter {
        active: counter.active + 1,
        total: counter.total + 1,
    })
}

/// The checks of an archive that come before its project is read.
pub(crate) fn archivable(
    id: &str,
    counter: Option<ProjectCounter>,
) -> Result<ProjectCounter, DomainError> {
    if id == DEFAULT_PROJECT_ID {
        return Err(DomainError::ProjectIsDefault(
            "General cannot be archived".into(),
        ));
    }
    counter.ok_or_else(backfill_required)
}

/// The accepted files with `more`, within the limit.
pub(crate) fn accepted_with(
    stored: &BTreeSet<String>,
    more: &BTreeSet<String>,
) -> Result<BTreeSet<String>, DomainError> {
    let all: BTreeSet<String> = stored.union(more).cloned().collect();
    if all.len() > MAX_ACCEPTED_FILES {
        return Err(DomainError::InvalidInput(format!(
            "at most {MAX_ACCEPTED_FILES} files can be accepted"
        )));
    }
    Ok(all)
}

/// What the projects API and the archive need. Each method is one transaction
/// or one read.
#[async_trait]
pub trait ProjectAdmin: Send + Sync {
    /// Stores a new project with its slug and counts it. A repeat with the same
    /// id, name and creator gives the stored one and `false`.
    async fn create_project_as(&self, new: NewProject) -> Result<(Project, bool), DomainError> {
        self.create_project_with_machines(new, &[]).await
    }

    /// [`Self::create_project_as`], and adds the project to the lists of these
    /// machines of the creator, all or nothing. A repeat changes no machine
    /// and must name the same ones.
    async fn create_project_with_machines(
        &self,
        new: NewProject,
        machine_ids: &[String],
    ) -> Result<(Project, bool), DomainError>;

    /// The stored projects. General is missing until its document exists.
    async fn list_projects(&self) -> Result<Vec<Project>, DomainError>;

    async fn rename_project(
        &self,
        id: &str,
        name: &str,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError>;

    /// Step 1 of an archive. See [`ember_domain::start_archive`].
    async fn archive_project(
        &self,
        id: &str,
        expected: Option<u64>,
        by: &str,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError>;

    /// Ids of the tasks of the project that have not ended.
    async fn open_task_ids_in(&self, project_id: &str) -> Result<Vec<String>, DomainError>;

    /// Cancels one task, if the project is still archived with `archive_seq`.
    /// `false` if the task had ended already.
    async fn cancel_task_for_archive(
        &self,
        task_id: &str,
        project_id: &str,
        archive_seq: u64,
        now: DateTime<Utc>,
    ) -> Result<bool, DomainError>;

    /// Clears `cleanup_pending`, if the project is still archived with
    /// `archive_seq`.
    async fn finish_archive(
        &self,
        id: &str,
        archive_seq: u64,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError>;

    async fn unarchive_project(&self, id: &str, now: DateTime<Utc>)
    -> Result<Project, DomainError>;
}

#[async_trait]
pub trait ProjectStore: Send + Sync {
    /// Stores a project and reserves its slug, in one transaction.
    async fn create_project(&self, new: NewProject) -> Result<Project, DomainError>;

    async fn get_project(&self, id: &str) -> Result<Option<Project>, DomainError>;

    /// Creates the project "General" and its slug if missing. `true` if it did.
    async fn ensure_default_project(&self, now: DateTime<Utc>) -> Result<bool, DomainError>;

    /// Creates the counter from the number of projects, only if there is none.
    async fn ensure_project_counter(&self) -> Result<bool, DomainError>;

    async fn project_counter(&self) -> Result<Option<ProjectCounter>, DomainError>;

    /// Writes the marks of a run on the default project, and no other field.
    async fn record_backfill(&self, complete: bool, now: DateTime<Utc>) -> Result<(), DomainError>;

    /// SHA-256 of the ids of the files that the operator accepted.
    async fn accepted_files(&self) -> Result<BTreeSet<String>, DomainError>;

    /// Adds to the accepted files. Refuses more than 1,000 in total.
    async fn accept_files(&self, hashes: &BTreeSet<String>) -> Result<(), DomainError>;

    /// Ids of the documents without a `project_id`.
    async fn ids_without_project(&self, kind: ContentKind) -> Result<Vec<String>, DomainError>;

    /// Writes `project_id: default` and nothing else to these documents. A
    /// document that does not exist any more is left out. Gives the number
    /// written.
    async fn add_default_project(
        &self,
        kind: ContentKind,
        ids: &[String],
    ) -> Result<usize, DomainError>;

    /// Ids of the active agents whose slug is one of `slugs`.
    async fn active_agents_with_slug(&self, slugs: &[&str]) -> Result<Vec<String>, DomainError>;
}
