//! Storage of projects, and what the backfill needs from the database.

use std::collections::BTreeSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ember_domain::{
    DEFAULT_PROJECT_ID, DomainError, NewProject, Project, ProjectCounter, ProjectStatus,
    clean_name, project_slug_candidates,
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
