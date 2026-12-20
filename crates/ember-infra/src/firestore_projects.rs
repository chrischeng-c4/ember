//! The Firestore side of the projects API. Only reading the list is done; the
//! transactions follow once the changes to `firestore_repo` of E1 are merged.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ember_domain::{DomainError, NewProject, Project};

use crate::firestore_repo::FirestoreRepository;
use crate::projects::ProjectAdmin;

fn not_yet<T>() -> Result<T, DomainError> {
    Err(DomainError::Internal(
        "the projects API is not available on Firestore yet".into(),
    ))
}

#[async_trait]
impl ProjectAdmin for FirestoreRepository {
    async fn create_project_as(&self, _new: NewProject) -> Result<(Project, bool), DomainError> {
        not_yet()
    }

    async fn list_projects(&self) -> Result<Vec<Project>, DomainError> {
        self.db()
            .fluent()
            .select()
            .from("projects")
            .obj()
            .query()
            .await
            .map_err(|err| DomainError::Internal(format!("list projects: {err}")))
    }

    async fn rename_project(
        &self,
        _id: &str,
        _name: &str,
        _now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        not_yet()
    }

    async fn archive_project(
        &self,
        _id: &str,
        _expected: Option<u64>,
        _by: &str,
        _now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        not_yet()
    }

    async fn open_task_ids_in(&self, _project_id: &str) -> Result<Vec<String>, DomainError> {
        not_yet()
    }

    async fn cancel_task_for_archive(
        &self,
        _task_id: &str,
        _project_id: &str,
        _archive_seq: u64,
        _now: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        not_yet()
    }

    async fn finish_archive(
        &self,
        _id: &str,
        _archive_seq: u64,
        _now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        not_yet()
    }

    async fn unarchive_project(
        &self,
        _id: &str,
        _now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        not_yet()
    }
}
