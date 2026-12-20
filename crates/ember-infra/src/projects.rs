//! Storage of projects, and what the backfill needs from the database.

use std::collections::BTreeSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ember_domain::{DomainError, NewProject, Project, ProjectCounter};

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
