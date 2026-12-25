use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::Utc;
use ember_domain::{
    AgentProfile, AgentSecret, AgentStatus, ClientConfig, CreateAgentRequest, CreateAgentResponse,
    CreateTaskRequest, CreateThreadRequest, DecideApprovalRequest, DeviceRegistration, DomainError,
    EnrollmentError, HandMadeAgents, MeResponse, Message, MessageRole, PostMessageRequest,
    RESERVED_AGENT_SLUGS, RegisterDeviceRequest, Registration, RotateKeyResponse, Task, TaskStatus,
    Thread, ThreadStatus, UpdateThreadRequest, clamp_max_steps, clean_name, device_id_for_token,
    generate_api_key, is_registered_agent, is_registered_id, person_agent_slug, truncate_fcm_text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::HumanUser;
use crate::error::ApiError;
use crate::projects::{ProjectFilter, Shown};
use crate::state::AppState;

const DEFAULT_MESSAGES_LIMIT: usize = 200;
const MAX_MESSAGES_LIMIT: usize = 500;
const DEFAULT_DISPATCH_TITLE_MAX_BYTES: usize = 120;

/// Public `GET /config` handler returning browser-safe Firebase and emulator settings.
pub async fn get_config(State(state): State<Arc<AppState>>) -> Json<ClientConfig> {
    Json(state.client_config.clone())
}

/// Says who is signed in. It reads no workspace data, so a refusal is the allowlist's.
pub async fn get_me(user: HumanUser) -> Json<MeResponse> {
    Json(MeResponse {
        uid: user.0.uid,
        email: user.0.email,
    })
}

/// An id that a request really names.
fn named(id: Option<&str>) -> Option<&str> {
    id.filter(|id| !id.trim().is_empty())
}

// -----------------------------------------------------------------------------
// Agents
// -----------------------------------------------------------------------------

pub async fn list_agents(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Query(filter): Query<ProjectFilter>,
) -> Result<Json<Vec<AgentCard>>, ApiError> {
    let shown = Shown::read(&state, &filter).await?;
    let mut agents = state.repo.list_agents().await?;
    agents.retain(|agent| shown.has(&agent.project_id));
    let presence = state.repo.list_presence().await?;
    for agent in &mut agents {
        let seen = presence.get(&agent.id).map(|seen| seen.last_seen_at);
        agent.last_polled_at = agent.last_polled_at.max(seen);
    }
    let off = state.rules.hand_made == HandMadeAgents::Off;
    Ok(Json(
        agents
            .into_iter()
            .map(|agent| AgentCard {
                turned_off: off && !is_registered_agent(&agent),
                agent,
            })
            .collect(),
    ))
}

/// An agent in the list of the people.
#[derive(Serialize)]
pub struct AgentCard {
    #[serde(flatten)]
    agent: AgentProfile,
    /// Its key is refused because hand-made agents are turned off. Computed:
    /// the record is unchanged.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    turned_off: bool,
}

/// Refuses to make a hand-made agent, or a key for one, while they are off.
fn ensure_hand_made(state: &AppState) -> Result<(), DomainError> {
    match state.rules.hand_made {
        HandMadeAgents::On => Ok(()),
        HandMadeAgents::Off => Err(EnrollmentError::HandMadeDisabled { assigning: false }.into()),
    }
}

pub async fn create_agent(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateAgentRequest>,
) -> Result<(StatusCode, Json<CreateAgentResponse>), ApiError> {
    ensure_hand_made(&state)?;
    let name = clean_name(&req.name)?;
    let id = Uuid::new_v4().to_string();
    let slug = person_agent_slug(&name, &id);
    if RESERVED_AGENT_SLUGS.contains(&slug.as_str()) {
        return Err(DomainError::InvalidInput(
            "This name is reserved. Choose another name.".into(),
        )
        .into());
    }

    let project_id = state.new_content_project(req.project_id.as_deref()).await?;
    let (raw_key, key_prefix, key_hash) = generate_api_key();
    let now = Utc::now();

    let profile = AgentProfile {
        id: id.clone(),
        project_id,
        name,
        slug,
        description: req.description,
        capabilities: req.capabilities,
        status: AgentStatus::Active,
        key_prefix: key_prefix.clone(),
        last_polled_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
        mentions_read_at: None,
        machine_id: None,
        created_by: Some(user.uid().to_owned()),
        key_version: None,
        registration: Registration::default(),
    };
    let secret = AgentSecret {
        agent_id: id,
        key_hash,
        key_prefix,
        created_at: now,
        revoked_at: None,
    };

    let created = state.repo.create_agent(profile, secret).await?;
    Ok((
        StatusCode::CREATED,
        Json(CreateAgentResponse {
            agent: created,
            api_key: raw_key,
        }),
    ))
}

pub async fn rotate_agent_key(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(agent_id): Path<String>,
) -> Result<Json<RotateKeyResponse>, ApiError> {
    // The id tells a registered agent, so another one is not read for this.
    if !is_registered_id(&agent_id) {
        ensure_hand_made(&state)?;
    } else {
        // Neither the owner nor the machine of an agent changes.
        let present = state.repo.get_agent(&agent_id).await?;
        if present.created_by.as_deref() != Some(user.uid()) {
            return Err(DomainError::from(EnrollmentError::NotAgentOwner).into());
        }
    }
    let (raw_key, key_prefix, key_hash) = generate_api_key();
    let new_secret = AgentSecret {
        agent_id: agent_id.clone(),
        key_hash,
        key_prefix,
        created_at: Utc::now(),
        revoked_at: None,
    };
    let agent = state
        .repo
        .rotate_agent_key_as(&agent_id, user.uid(), new_secret)
        .await?;
    Ok(Json(RotateKeyResponse {
        agent: state.with_presence(agent).await,
        api_key: raw_key,
    }))
}

pub async fn revoke_agent(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(agent_id): Path<String>,
) -> Result<Json<AgentProfile>, ApiError> {
    let agent = state
        .repo
        .revoke_agent_as(&agent_id, user.uid(), Utc::now())
        .await?;
    Ok(Json(state.with_presence(agent).await))
}

// -----------------------------------------------------------------------------
// Threads & Messages
// -----------------------------------------------------------------------------

pub async fn list_threads(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Query(filter): Query<ProjectFilter>,
) -> Result<Json<Vec<Thread>>, ApiError> {
    let shown = Shown::read(&state, &filter).await?;
    let mut threads = state.repo.list_threads().await?;
    threads.retain(|thread| shown.has(&thread.project_id));
    Ok(Json(threads))
}

pub async fn create_thread(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateThreadRequest>,
) -> Result<(StatusCode, Json<Thread>), ApiError> {
    let title = req.title.trim();
    if title.is_empty() {
        return Err(DomainError::InvalidInput("thread title must not be empty".into()).into());
    }

    let mut participants = Vec::new();
    for uid in req.participants {
        let trimmed = uid.trim();
        if !trimmed.is_empty() && !participants.iter().any(|p| p == trimmed) {
            participants.push(trimmed.to_owned());
        }
    }
    if !participants.iter().any(|p| p == user.uid()) {
        participants.push(user.uid().to_owned());
    }
    for allowed in &state.config.allowed_uids {
        if !participants.contains(allowed) {
            participants.push(allowed.clone());
        }
    }

    let project_id = state.new_content_project(req.project_id.as_deref()).await?;
    if let Some(agent_id) = named(req.active_agent_id.as_deref()) {
        state.ensure_agent_in_project(agent_id, &project_id).await?;
    }

    let now = Utc::now();
    let thread = Thread {
        id: Uuid::new_v4().to_string(),
        project_id,
        title: title.to_owned(),
        participants,
        active_agent_id: req.active_agent_id,
        status: ThreadStatus::Open,
        last_message_at: None,
        last_message_preview: None,
        unread_by: BTreeMap::new(),
        created_by: user.uid().to_owned(),
        created_at: now,
        updated_at: now,
    };

    let created = state.repo.create_thread(thread).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn get_thread(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
) -> Result<Json<Thread>, ApiError> {
    let thread = state.repo.get_thread(&thread_id).await?;
    Ok(Json(thread))
}

pub async fn update_thread(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Json(req): Json<UpdateThreadRequest>,
) -> Result<Json<Thread>, ApiError> {
    if req.project_id.is_some() {
        return Err(
            DomainError::ProjectFixed("the project of a thread cannot change".into()).into(),
        );
    }
    // Neither the thread nor the agent can change its project.
    let thread = state.repo.get_thread(&thread_id).await?;
    state.ensure_open(&thread.project_id).await?;
    if let Some(agent_id) = named(req.active_agent_id.as_deref()) {
        state
            .ensure_agent_in_project(agent_id, &thread.project_id)
            .await?;
    }
    let thread = state
        .repo
        .update_thread(&thread_id, req, Utc::now())
        .await?;
    Ok(Json(thread))
}

pub async fn mark_thread_read(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
) -> Result<Json<Thread>, ApiError> {
    let thread = state.repo.mark_thread_read(&thread_id, user.uid()).await?;
    Ok(Json(thread))
}

#[derive(Debug, Default, Deserialize)]
pub struct ListMessagesQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn list_messages(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Query(query): Query<ListMessagesQuery>,
) -> Result<Json<Vec<Message>>, ApiError> {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_MESSAGES_LIMIT)
        .clamp(1, MAX_MESSAGES_LIMIT);
    let messages = state.repo.list_messages(&thread_id, limit).await?;
    Ok(Json(messages))
}

pub async fn post_human_message(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Json(req): Json<PostMessageRequest>,
) -> Result<(StatusCode, Json<Message>), ApiError> {
    if req.content.trim().is_empty() && req.attachments.is_empty() {
        return Err(
            DomainError::InvalidInput("message content or attachments required".into()).into(),
        );
    }

    let thread = state.repo.get_thread(&thread_id).await?;
    state.ensure_open(&thread.project_id).await?;
    // Everything is checked before anything is written, also the long message.
    let mut checked = HashSet::new();
    for attachment in &req.attachments {
        if checked.insert(attachment.artifact_id.as_str())
            && state
                .file_in_project(&attachment.artifact_id, &thread.project_id)
                .await?
                .is_none()
        {
            return Err(
                DomainError::InvalidInput("attachment is not a stored artifact".into()).into(),
            );
        }
    }
    let called = state.mentions_in(&req.content, &thread.project_id).await?;
    if let Some(opts) = &req.dispatch_task
        && let Some(agent_id) = named(opts.assigned_agent_id.as_deref())
            .map(str::trim)
            .or_else(|| called.first().map(|(_, id)| id.as_str()))
    {
        state
            .ensure_may_assign(agent_id, &thread.project_id, user.uid())
            .await?;
    }
    // A mention starts no work of a turned-off agent, and the thread says so.
    let turned_off: Vec<String> = if state.rules.hand_made == HandMadeAgents::Off {
        called
            .iter()
            .filter(|(_, id)| !is_registered_id(id))
            .map(|(slug, _)| format!("@{slug}"))
            .collect()
    } else {
        Vec::new()
    };
    let (content, content_offloaded, attachments) = state
        .maybe_offload_message(
            &req.content,
            req.attachments,
            user.uid(),
            &thread.project_id,
        )
        .await?;

    let now = Utc::now();
    let mut task_id = req.task_id;

    if let Some(opts) = req.dispatch_task {
        let assigned_agent_id = opts
            .assigned_agent_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| called.first().map(|(_, id)| id.clone()));

        let title = opts
            .title
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| truncate_fcm_text(&req.content, DEFAULT_DISPATCH_TITLE_MAX_BYTES));

        let task = Task {
            id: Uuid::new_v4().to_string(),
            started_by_uid: assigned_agent_id.as_ref().map(|_| user.uid().to_owned()),
            project_id: thread.project_id.clone(),
            thread_id: thread_id.clone(),
            title,
            description: content.clone(),
            assigned_agent_id,
            idempotency_key: opts.idempotency_key,
            status: TaskStatus::Queued,
            step_count: 0,
            max_steps: clamp_max_steps(opts.max_steps),
            checkpoint_state: None,
            approval_request: None,
            approval_decision: None,
            claimed_by_agent_id: None,
            lease_expires_at: None,
            result_summary: None,
            artifact_ids: Vec::new(),
            error_msg: None,
            cancel_reason: None,
            cancelled_while_running: false,
            created_by: user.uid().to_owned(),
            created_at: now,
            updated_at: now,
        };
        let created_task = state.repo.create_task(task).await?;
        task_id = Some(created_task.id);
    }

    let msg = Message {
        id: Uuid::new_v4().to_string(),
        thread_id,
        role: MessageRole::Human,
        author_id: user.uid().to_owned(),
        author_name: user.display_name(),
        mentions: called.into_iter().map(|(slug, _)| slug).collect(),
        content,
        content_offloaded,
        attachments,
        task_id,
        created_at: now,
    };

    let unread_uids: Vec<String> = thread
        .participants
        .into_iter()
        .filter(|uid| uid != user.uid())
        .collect();

    let saved = state.repo.append_message(msg, &unread_uids).await?;
    if !turned_off.is_empty() {
        let notice = Message {
            id: Uuid::new_v4().to_string(),
            thread_id: saved.thread_id.clone(),
            role: MessageRole::System,
            author_id: "system".into(),
            author_name: "System".into(),
            mentions: Vec::new(),
            content: format!(
                "{} is turned off in this hub: no task was created for it.",
                turned_off.join(", ")
            ),
            content_offloaded: false,
            attachments: Vec::new(),
            task_id: None,
            created_at: Utc::now(),
        };
        // The message of the person is stored, so the request has succeeded.
        if let Err(err) = state.repo.append_message(notice, &[]).await {
            tracing::warn!(%err, "the notice about turned-off agents was not stored");
        }
    }
    Ok((StatusCode::CREATED, Json(saved)))
}

// -----------------------------------------------------------------------------
// Tasks
// -----------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct ListTasksQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
}

fn parse_task_status(raw: &str) -> Result<TaskStatus, DomainError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "queued" => Ok(TaskStatus::Queued),
        "running" => Ok(TaskStatus::Running),
        "waiting_approval" => Ok(TaskStatus::WaitingApproval),
        "completed" => Ok(TaskStatus::Completed),
        "failed" => Ok(TaskStatus::Failed),
        "cancelled" => Ok(TaskStatus::Cancelled),
        other => Err(DomainError::InvalidInput(format!(
            "unknown task status: {other}"
        ))),
    }
}

pub async fn list_tasks(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListTasksQuery>,
    Query(filter): Query<ProjectFilter>,
) -> Result<Json<Vec<Task>>, ApiError> {
    let status = match query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_task_status(raw)?),
        None => None,
    };
    let shown = Shown::read(&state, &filter).await?;
    let mut tasks = state
        .repo
        .list_tasks(status, query.thread_id.as_deref())
        .await?;
    tasks.retain(|task| shown.has(&task.project_id));
    Ok(Json(tasks))
}

pub async fn create_task(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateTaskRequest>,
) -> Result<(StatusCode, Json<Task>), ApiError> {
    let title = req.title.trim();
    if title.is_empty() {
        return Err(DomainError::InvalidInput("task title must not be empty".into()).into());
    }
    // The task takes the project of its thread, which never changes.
    let thread = state.repo.get_thread(&req.thread_id).await?;

    let now = Utc::now();
    let task = Task {
        id: Uuid::new_v4().to_string(),
        started_by_uid: named(req.assigned_agent_id.as_deref()).map(|_| user.uid().to_owned()),
        project_id: thread.project_id,
        thread_id: req.thread_id,
        title: title.to_owned(),
        description: req.description,
        assigned_agent_id: req.assigned_agent_id,
        idempotency_key: req.idempotency_key,
        status: TaskStatus::Queued,
        step_count: 0,
        max_steps: clamp_max_steps(req.max_steps),
        checkpoint_state: None,
        approval_request: None,
        approval_decision: None,
        claimed_by_agent_id: None,
        lease_expires_at: None,
        result_summary: None,
        artifact_ids: Vec::new(),
        error_msg: None,
        cancel_reason: None,
        cancelled_while_running: false,
        created_by: user.uid().to_owned(),
        created_at: now,
        updated_at: now,
    };

    let created = state.repo.create_task(task).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn get_task(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
) -> Result<Json<Task>, ApiError> {
    let task = state.repo.get_task(&task_id).await?;
    Ok(Json(task))
}

pub async fn decide_task(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    Json(req): Json<DecideApprovalRequest>,
) -> Result<Json<Task>, ApiError> {
    let task = state
        .repo
        .decide_task_approval(&task_id, user.uid(), req, Utc::now())
        .await?;
    Ok(Json(task))
}

fn extract_optional_comment(body: Option<Json<serde_json::Value>>) -> Option<String> {
    body.and_then(|Json(val)| {
        val.get("comment")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    })
}

pub async fn approve_task(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    body: Option<Json<serde_json::Value>>,
) -> Result<Json<Task>, ApiError> {
    let req = DecideApprovalRequest {
        approved: true,
        comment: extract_optional_comment(body),
    };
    let task = state
        .repo
        .decide_task_approval(&task_id, user.uid(), req, Utc::now())
        .await?;
    Ok(Json(task))
}

pub async fn reject_task(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    body: Option<Json<serde_json::Value>>,
) -> Result<Json<Task>, ApiError> {
    let req = DecideApprovalRequest {
        approved: false,
        comment: extract_optional_comment(body),
    };
    let task = state
        .repo
        .decide_task_approval(&task_id, user.uid(), req, Utc::now())
        .await?;
    Ok(Json(task))
}

pub async fn cancel_task(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
) -> Result<Json<Task>, ApiError> {
    let task = state.repo.cancel_task(&task_id, Utc::now()).await?;
    Ok(Json(task))
}

// -----------------------------------------------------------------------------
// Devices
// -----------------------------------------------------------------------------

pub async fn register_device(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Json(req): Json<RegisterDeviceRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let token = req.fcm_token.trim();
    if token.is_empty() {
        return Err(DomainError::InvalidInput("fcm_token must not be empty".into()).into());
    }

    let reg = DeviceRegistration {
        id: device_id_for_token(token),
        uid: user.uid().to_owned(),
        fcm_token: token.to_owned(),
        platform: req.platform,
        user_agent: req.user_agent,
        last_seen_at: Utc::now(),
    };
    let saved = state.repo.upsert_device(reg).await?;
    // The token stays on the server.
    let reply = json!({
        "id": saved.id,
        "uid": saved.uid,
        "platform": saved.platform,
        "user_agent": saved.user_agent,
        "last_seen_at": saved.last_seen_at,
    });
    Ok((StatusCode::CREATED, Json(reply)))
}

pub async fn delete_device(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(device_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.repo.delete_device(user.uid(), &device_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_status_query_ignores_case_and_padding() {
        assert_eq!(parse_task_status(" Running ").unwrap(), TaskStatus::Running);
        assert_eq!(
            parse_task_status("WAITING_APPROVAL").unwrap(),
            TaskStatus::WaitingApproval
        );
    }

    #[test]
    fn task_status_query_rejects_unknown_text_including_non_ascii() {
        let long = "x".repeat(4096);
        for raw in ["中", "queued🙂", "running中", "", long.as_str()] {
            assert!(
                matches!(parse_task_status(raw), Err(DomainError::InvalidInput(_))),
                "{raw:?}"
            );
        }
    }
}
