//! The API of projects, the archive, and which projects a list shows
//! (`docs/design/projects.md`, sections 2, 9 and 11).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

// The clock of tokio, which a test can pause.
use tokio::time::Instant;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ember_domain::{
    DEFAULT_PROJECT_ID, DomainError, NewProject, Project, ProjectStatus, clean_name,
    ensure_same_archive, is_new_project_id,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::HumanUser;
use crate::error::ApiError;
use crate::state::AppState;

/// One archive request stops after this many cancelled tasks, or this long.
const ARCHIVE_TASKS: usize = 50;
const ARCHIVE_TIME: Duration = Duration::from_secs(10);

/// General, as people see it before its document exists. Its times say nothing.
pub(crate) fn general_without_document() -> Project {
    Project {
        id: DEFAULT_PROJECT_ID.into(),
        name: "General".into(),
        slug: "general".into(),
        status: ProjectStatus::Active,
        created_by: "system".into(),
        created_at: DateTime::UNIX_EPOCH,
        updated_at: DateTime::UNIX_EPOCH,
        archived_at: None,
        archived_by: None,
        cleanup_pending: false,
        archive_seq: 0,
        backfilled_at: None,
        backfill_failed_at: None,
        created_machines: Vec::new(),
    }
}

/// A project as the API answers it.
#[derive(Debug, Serialize)]
pub struct ProjectView {
    #[serde(flatten)]
    project: Project,
    is_default: bool,
    /// Only in the list: whether a project can be created here (section 5.7).
    #[serde(skip_serializing_if = "Option::is_none")]
    can_create: Option<bool>,
}

impl From<Project> for ProjectView {
    fn from(mut project: Project) -> Self {
        // The marks of the backfill are for the operator.
        project.backfilled_at = None;
        project.backfill_failed_at = None;
        // Only for telling a repeat of the creation.
        project.created_machines = Vec::new();
        let is_default = project.id == DEFAULT_PROJECT_ID;
        Self {
            project,
            is_default,
            can_create: None,
        }
    }
}

/// `?project_id=` of a list.
#[derive(Debug, Default, Deserialize)]
pub struct ProjectFilter {
    #[serde(default)]
    project_id: Option<String>,
}

/// The projects whose content a list shows to a person.
pub(crate) enum Shown {
    Only(String),
    /// All active ones: all but these.
    AllBut(HashSet<String>),
}

impl Shown {
    pub(crate) async fn read(
        state: &AppState,
        filter: &ProjectFilter,
    ) -> Result<Self, DomainError> {
        if let Some(id) = filter.project_id.as_deref().filter(|id| !id.is_empty()) {
            return Ok(Self::Only(state.named_project(id).await?.id));
        }
        let projects = state.repo.list_projects().await?;
        Ok(Self::AllBut(
            projects
                .into_iter()
                .filter(|p| p.status == ProjectStatus::Archived)
                .map(|p| p.id)
                .collect(),
        ))
    }

    pub(crate) fn has(&self, project_id: &str) -> bool {
        match self {
            Self::Only(id) => ember_domain::same_project(project_id, id),
            Self::AllBut(archived) => !archived.contains(project_id),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    include: Option<String>,
}

pub async fn list_projects(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<ProjectView>>, ApiError> {
    let mut projects = state.repo.list_projects().await?;
    if !projects.iter().any(|p| p.id == DEFAULT_PROJECT_ID) {
        projects.push(general_without_document());
    }
    let can_create = state.config.projects_enabled
        && projects
            .iter()
            .any(|p| p.id == DEFAULT_PROJECT_ID && p.backfilled_at.is_some());
    if query.include.as_deref() != Some("archived") {
        projects.retain(|p| p.status == ProjectStatus::Active);
    }
    projects.sort_by(|a, b| (&a.name, &a.slug).cmp(&(&b.name, &b.slug)));
    let listed = projects.into_iter().map(|project| ProjectView {
        can_create: Some(can_create),
        ..ProjectView::from(project)
    });
    Ok(Json(listed.collect()))
}

#[derive(Debug, Deserialize)]
pub struct CreateProject {
    #[serde(default)]
    id: Option<String>,
    name: String,
    /// Machines of the caller that may register agents in it.
    #[serde(default)]
    machine_ids: Vec<String>,
}

pub async fn create_project(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateProject>,
) -> Result<(StatusCode, Json<ProjectView>), ApiError> {
    if !state.config.projects_enabled {
        return Err(DomainError::ProjectsDisabled("projects are not turned on".into()).into());
    }
    let name = clean_name(&req.name)?;
    let id = match req.id {
        Some(id) if is_new_project_id(&id) => id,
        Some(_) => {
            return Err(DomainError::InvalidInput("id must be a lower-case UUID".into()).into());
        }
        None => Uuid::new_v4().to_string(),
    };
    let new = NewProject {
        id,
        name,
        created_by: user.uid().to_owned(),
        created_at: Utc::now(),
    };
    let (project, created) = state
        .repo
        .create_project_with_machines(new, &req.machine_ids)
        .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(project.into())))
}

pub async fn get_project(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<ProjectView>, ApiError> {
    Ok(Json(state.named_project(&id).await?.into()))
}

#[derive(Debug, Deserialize)]
pub struct RenameProject {
    name: String,
}

pub async fn rename_project(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<RenameProject>,
) -> Result<Json<ProjectView>, ApiError> {
    let project = state
        .repo
        .rename_project(&id, &req.name, Utc::now())
        .await?;
    state.forget_project(&id);
    Ok(Json(project.into()))
}

#[derive(Debug, Default, Deserialize)]
struct ArchiveRequest {
    #[serde(default)]
    archive_seq: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct Archived {
    #[serde(flatten)]
    project: ProjectView,
    cancelled_tasks: usize,
    remaining_tasks: usize,
}

/// Cancels open tasks, round by round, until one round finds none. It stops at
/// the limits of one request, or when a round got nowhere. Gives the project and
/// the number cancelled.
async fn cancel_open_tasks(
    state: &AppState,
    mut project: Project,
) -> Result<(Project, usize), DomainError> {
    let (id, seq) = (project.id.clone(), project.archive_seq);
    let deadline = Instant::now() + ARCHIVE_TIME;
    let mut cancelled = 0;
    // Each task once in a request, so that one that fails is not in the way.
    let mut tried = HashSet::new();
    loop {
        let mut tasks = state.repo.open_task_ids_in(&id).await?;
        if tasks.is_empty() {
            project = state.repo.finish_archive(&id, seq, Utc::now()).await?;
            break;
        }
        tasks.retain(|task_id| !tried.contains(task_id));
        if tasks.is_empty() {
            break;
        }
        // Failures can use up the time of a request; other ones go first then.
        tasks.sort_by_cached_key(|_| Uuid::new_v4());
        for task_id in tasks {
            if cancelled >= ARCHIVE_TASKS || Instant::now() >= deadline {
                return Ok((project, cancelled));
            }
            tried.insert(task_id.clone());
            match state
                .repo
                .cancel_task_for_archive(&task_id, &id, seq, Utc::now())
                .await
            {
                Ok(done) => cancelled += usize::from(done),
                Err(err) => {
                    if let Some(stored) = state.repo.get_project(&id).await? {
                        ensure_same_archive(&stored, seq)?;
                    }
                    tracing::warn!(%err, %task_id, "a task was not cancelled");
                }
            }
        }
    }
    Ok((project, cancelled))
}

pub async fn archive_project(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Archived>, ApiError> {
    // Read whatever `Content-Type` says: a request with a number must never be
    // taken for one without it.
    let req: ArchiveRequest = if body.is_empty() {
        ArchiveRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| DomainError::InvalidInput("the body is not {archive_seq?}".into()))?
    };
    let mut project = state
        .repo
        .archive_project(&id, req.archive_seq, user.uid(), Utc::now())
        .await?;
    state.forget_project(&id);
    let mut cancelled_tasks = 0;
    let mut remaining_tasks = 0;
    if project.cleanup_pending {
        (project, cancelled_tasks) = cancel_open_tasks(&state, project).await?;
        remaining_tasks = state.repo.open_task_ids_in(&id).await?.len();
    }
    Ok(Json(Archived {
        project: project.into(),
        cancelled_tasks,
        remaining_tasks,
    }))
}

pub async fn unarchive_project(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<ProjectView>, ApiError> {
    let project = state.repo.unarchive_project(&id, Utc::now()).await?;
    state.forget_project(&id);
    Ok(Json(project.into()))
}
