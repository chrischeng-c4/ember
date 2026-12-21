//! The projects API and the archive in Firestore
//! (`docs/design/projects.md`, sections 4 and 9).
//!
//! What the rules refuse is the inner error, which is never retried: some of
//! those are conflicts, like a lost transaction.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ember_domain::{
    DEFAULT_PROJECT_ID, DomainError, MAX_ACTIVE_PROJECTS, NewProject, OPEN_TASK_STATUSES, Project,
    ProjectCounter, Task, cancel_for_archive, clean_name, ensure_same_archive, start_archive,
    unarchive,
};
use firestore::{FirestoreDb, FirestoreTransaction};

use super::{
    COL_PROJECT_COUNTERS, COL_PROJECTS, COL_TASKS, DOC_COUNTER, End, FirestoreRepository, end_tx,
    map_fs_err, read_in, retry_contention,
};
use crate::enrollment::machine_set;
use crate::projects::{
    ProjectAdmin, archivable, backfill_required, default_project, no_free_slug, prepare_project,
    project_limit, project_not_found, repeated_creation, room_for_project,
};

/// What a transaction did: the outer error is the store's and may be retried,
/// the inner one is a refusal.
type Outcome<T> = Result<Result<T, DomainError>, DomainError>;
type Staged<T> = Result<End<Result<T, DomainError>>, DomainError>;

fn refuse<T>(refused: DomainError) -> Staged<T> {
    Ok(End::Rollback(Err(refused)))
}

/// Passes a refusal on to the caller of the transaction.
macro_rules! check {
    ($checked:expr) => {
        match $checked {
            Ok(value) => value,
            Err(refused) => return refuse(refused),
        }
    };
}

impl FirestoreRepository {
    async fn project_in(tx_db: &FirestoreDb, id: &str) -> Result<Option<Project>, DomainError> {
        read_in(tx_db, COL_PROJECTS, id).await
    }

    async fn counter_in(tx_db: &FirestoreDb) -> Result<Option<ProjectCounter>, DomainError> {
        read_in(tx_db, COL_PROJECT_COUNTERS, DOC_COUNTER).await
    }

    /// Writes `fields` of a project and leaves all others as they are.
    fn stage_project_fields(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        project: &Project,
        fields: &[&str],
    ) -> Result<(), DomainError> {
        self.db
            .fluent()
            .update()
            .fields(fields.iter().copied())
            .in_col(COL_PROJECTS)
            .document_id(&project.id)
            .object(project)
            .add_to_transaction(tx)
            .map(drop)
            .map_err(map_fs_err)
    }

    async fn stage_creation(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        mut project: Project,
        candidates: &[String],
    ) -> Staged<(Project, bool)> {
        if let Some(stored) = Self::project_in(tx_db, &project.id).await? {
            return Ok(End::Rollback(
                repeated_creation(&stored, &project).map(|stored| (stored, false)),
            ));
        }
        let general = Self::project_in(tx_db, DEFAULT_PROJECT_ID).await?;
        let counter = Self::counter_in(tx_db).await?;
        let counter = check!(room_for_project(general.as_ref(), counter));
        let Some(slug) = Self::free_slug(tx_db, candidates).await? else {
            return refuse(no_free_slug());
        };
        project.slug = slug;
        // Refused machines leave nothing written.
        let machines = check!(
            Self::add_to_machines(
                tx_db,
                &project.created_machines,
                &project.created_by,
                &project.id,
                project.created_at,
            )
            .await?
        );
        self.stage_machines(tx, machines)?;
        self.stage_project_and_slug(tx, &project)?;
        self.stage_set(tx, COL_PROJECT_COUNTERS, DOC_COUNTER, &counter)?;
        Ok(End::Commit(Ok((project, true))))
    }

    async fn stage_rename(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        id: &str,
        name: &str,
        now: DateTime<Utc>,
    ) -> Staged<Project> {
        let (mut project, new) = match Self::project_in(tx_db, id).await? {
            Some(project) => (project, false),
            // General has no document before the first backfill.
            None if id == DEFAULT_PROJECT_ID => (default_project(now), true),
            None => return refuse(project_not_found(id)),
        };
        name.clone_into(&mut project.name);
        project.updated_at = now;
        if new {
            self.stage_project_and_slug(tx, &project)?;
        } else {
            self.stage_project_fields(tx, &project, &["name", "updated_at"])?;
        }
        Ok(End::Commit(Ok(project)))
    }

    async fn stage_archive(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        id: &str,
        expected: Option<u64>,
        by: &str,
        now: DateTime<Utc>,
    ) -> Staged<Project> {
        let mut counter = check!(archivable(id, Self::counter_in(tx_db).await?));
        let Some(mut project) = Self::project_in(tx_db, id).await? else {
            return refuse(project_not_found(id));
        };
        if !check!(start_archive(&mut project, expected, by, now)) {
            return Ok(End::Rollback(Ok(project)));
        }
        counter.active = counter.active.saturating_sub(1);
        self.stage_project_fields(
            tx,
            &project,
            &[
                "status",
                "cleanup_pending",
                "archive_seq",
                "archived_at",
                "archived_by",
                "updated_at",
            ],
        )?;
        self.stage_set(tx, COL_PROJECT_COUNTERS, DOC_COUNTER, &counter)?;
        Ok(End::Commit(Ok(project)))
    }

    async fn stage_cancel(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        task_id: &str,
        project_id: &str,
        archive_seq: u64,
        now: DateTime<Utc>,
    ) -> Staged<bool> {
        let Some(project) = Self::project_in(tx_db, project_id).await? else {
            return refuse(project_not_found(project_id));
        };
        check!(ensure_same_archive(&project, archive_seq));
        let Some(mut task) = read_in::<Task>(tx_db, COL_TASKS, task_id).await? else {
            return refuse(DomainError::NotFound(format!("task {task_id}")));
        };
        if !cancel_for_archive(&mut task, now) {
            return Ok(End::Rollback(Ok(false)));
        }
        // With the run record, as every write of a task.
        self.stage_task_write(tx, tx_db, &task).await?;
        Ok(End::Commit(Ok(true)))
    }

    async fn stage_finish(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        id: &str,
        archive_seq: u64,
        now: DateTime<Utc>,
    ) -> Staged<Project> {
        let Some(mut project) = Self::project_in(tx_db, id).await? else {
            return refuse(project_not_found(id));
        };
        check!(ensure_same_archive(&project, archive_seq));
        project.cleanup_pending = false;
        project.updated_at = now;
        self.stage_project_fields(tx, &project, &["cleanup_pending", "updated_at"])?;
        Ok(End::Commit(Ok(project)))
    }

    async fn stage_unarchive(
        &self,
        tx: &mut FirestoreTransaction<'_>,
        tx_db: &FirestoreDb,
        id: &str,
        now: DateTime<Utc>,
    ) -> Staged<Project> {
        let Some(mut counter) = Self::counter_in(tx_db).await? else {
            return refuse(backfill_required());
        };
        let Some(mut project) = Self::project_in(tx_db, id).await? else {
            return refuse(project_not_found(id));
        };
        if !check!(unarchive(&mut project, now)) {
            return Ok(End::Rollback(Ok(project)));
        }
        if counter.active >= MAX_ACTIVE_PROJECTS {
            return refuse(project_limit());
        }
        counter.active += 1;
        self.stage_project_fields(
            tx,
            &project,
            &["status", "archived_at", "archived_by", "updated_at"],
        )?;
        self.stage_set(tx, COL_PROJECT_COUNTERS, DOC_COUNTER, &counter)?;
        Ok(End::Commit(Ok(project)))
    }
}

/// One attempt of a transaction: `$stage` gets `tx` and `tx_db` of its own.
macro_rules! transaction {
    ($repo:ident, |$tx:ident, $tx_db:ident| $stage:expr) => {
        retry_contention(|| async {
            let (mut $tx, $tx_db) = $repo.begin_tx().await?;
            let staged = $stage.await;
            let outcome: Outcome<_> = end_tx($tx, staged).await;
            outcome
        })
        .await?
    };
}

#[async_trait]
impl ProjectAdmin for FirestoreRepository {
    async fn create_project_with_machines(
        &self,
        new: NewProject,
        machine_ids: &[String],
    ) -> Result<(Project, bool), DomainError> {
        let (mut project, candidates) = prepare_project(new)?;
        project.created_machines = machine_set(machine_ids);
        transaction!(self, |tx, tx_db| self.stage_creation(
            &mut tx,
            &tx_db,
            project.clone(),
            &candidates
        ))
    }

    async fn list_projects(&self) -> Result<Vec<Project>, DomainError> {
        self.db
            .fluent()
            .select()
            .from(COL_PROJECTS)
            .obj()
            .query()
            .await
            .map_err(map_fs_err)
    }

    async fn rename_project(
        &self,
        id: &str,
        name: &str,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        let name = clean_name(name)?;
        transaction!(self, |tx, tx_db| self
            .stage_rename(&mut tx, &tx_db, id, &name, now))
    }

    async fn archive_project(
        &self,
        id: &str,
        expected: Option<u64>,
        by: &str,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        transaction!(self, |tx, tx_db| self
            .stage_archive(&mut tx, &tx_db, id, expected, by, now))
    }

    async fn open_task_ids_in(&self, project_id: &str) -> Result<Vec<String>, DomainError> {
        let mut ids = Vec::new();
        // One query for each status: two equalities need no composite index.
        // Only the ids are read, so that a task that cannot be read is listed.
        for status in OPEN_TASK_STATUSES {
            let status = serde_json::to_value(status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .ok_or_else(|| DomainError::Internal("a task status has no name".into()))?;
            let found = self
                .db
                .fluent()
                .select()
                .fields(["status"])
                .from(COL_TASKS)
                .filter(|q| {
                    q.for_all([
                        q.field("project_id").eq(project_id),
                        q.field("status").eq(status.as_str()),
                    ])
                })
                .query()
                .await
                .map_err(map_fs_err)?;
            ids.extend(
                found
                    .iter()
                    .filter_map(|doc| doc.name.rsplit('/').next().map(str::to_owned)),
            );
        }
        Ok(ids)
    }

    async fn cancel_task_for_archive(
        &self,
        task_id: &str,
        project_id: &str,
        archive_seq: u64,
        now: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        transaction!(self, |tx, tx_db| self.stage_cancel(
            &mut tx,
            &tx_db,
            task_id,
            project_id,
            archive_seq,
            now
        ))
    }

    async fn finish_archive(
        &self,
        id: &str,
        archive_seq: u64,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        transaction!(self, |tx, tx_db| self.stage_finish(
            &mut tx,
            &tx_db,
            id,
            archive_seq,
            now
        ))
    }

    async fn unarchive_project(
        &self,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        transaction!(self, |tx, tx_db| self
            .stage_unarchive(&mut tx, &tx_db, id, now))
    }
}

#[cfg(test)]
mod tests;
