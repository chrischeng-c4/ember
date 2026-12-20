//! Filling `project_id` into the metadata of stored files. See
//! `docs/design/projects.md`, section 8.2.

use async_trait::async_trait;
use ember_domain::DomainError;

use super::{GcsArtifactStore, LocalArtifactStore};

/// What is below `artifacts/`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FileList {
    /// Ids that have metadata.
    pub ids: Vec<String>,
    /// Content without metadata, from uploads that stopped in the middle.
    pub content_only: usize,
}

/// The state of one metadata object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    /// It names a project.
    Present,
    /// It names none, and nothing was asked to be written.
    Missing,
    /// The field was added now.
    Filled,
    /// It was deleted after it was listed.
    Deleted,
    /// It cannot be read or changed. The reason names no content.
    Unchangeable(String),
}

#[async_trait]
pub trait FileBackfill: Send + Sync {
    async fn list_files(&self) -> Result<FileList, DomainError>;

    /// The state of the metadata of `id`. With `write`, adds `project_id` where
    /// it is missing, keeping all other fields.
    async fn fill_project(&self, id: &str, write: bool) -> Result<FileState, DomainError>;
}

fn todo_error() -> DomainError {
    DomainError::Internal("not implemented".into())
}

#[async_trait]
impl FileBackfill for LocalArtifactStore {
    async fn list_files(&self) -> Result<FileList, DomainError> {
        Err(todo_error())
    }

    async fn fill_project(&self, _id: &str, _write: bool) -> Result<FileState, DomainError> {
        Err(todo_error())
    }
}

#[async_trait]
impl FileBackfill for GcsArtifactStore {
    async fn list_files(&self) -> Result<FileList, DomainError> {
        Err(todo_error())
    }

    async fn fill_project(&self, _id: &str, _write: bool) -> Result<FileState, DomainError> {
        Err(todo_error())
    }
}

#[cfg(test)]
#[path = "backfill_tests.rs"]
mod tests;
