use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::Utc;
use ember_domain::{
    AgentProfile, AskApprovalRequest, AttachmentRef, CheckpointTaskRequest, ClaimTaskRequest,
    CompleteTaskRequest, DomainError, FailTaskRequest, Message, MessageRole, PollResponse,
    PostMessageRequest, Task, clamp_lease_secs, parse_mentions,
};
use ember_infra::PushEvent;
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::AuthedAgent;
use crate::error::ApiError;
use crate::state::AppState;

const POLL_MENTIONS_LIMIT: usize = 50;

pub async fn agent_me(AuthedAgent(agent): AuthedAgent) -> Json<AgentProfile> {
    Json(agent)
}

pub async fn agent_poll(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
) -> Result<Json<PollResponse>, ApiError> {
    let now = Utc::now();
    let prev_last_polled_at = agent.last_polled_at;

    let updated_agent = state.repo.touch_agent_poll(&agent.id, now).await?;
    let tasks = state.repo.poll_claimable_tasks(&agent.id, now).await?;
    let unread_mentions = state
        .repo
        .list_recent_mentions(&agent.slug, prev_last_polled_at, POLL_MENTIONS_LIMIT)
        .await?;

    Ok(Json(PollResponse {
        agent: updated_agent,
        tasks,
        unread_mentions,
        server_time: now,
    }))
}

pub async fn claim_task(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    body: Option<Json<ClaimTaskRequest>>,
) -> Result<Json<Task>, ApiError> {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let lease_secs = clamp_lease_secs(req.lease_secs);
    let task = state
        .repo
        .claim_task(&task_id, &agent.id, lease_secs, Utc::now())
        .await?;
    Ok(Json(task))
}

pub async fn checkpoint_task(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    Json(req): Json<CheckpointTaskRequest>,
) -> Result<Json<Task>, ApiError> {
    let task = state
        .repo
        .checkpoint_task(&task_id, &agent.id, req, Utc::now())
        .await?;
    Ok(Json(task))
}

pub async fn ask_approval(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    Json(req): Json<AskApprovalRequest>,
) -> Result<Json<Task>, ApiError> {
    let summary = req.summary.clone();
    let task = state
        .repo
        .request_task_approval(&task_id, &agent.id, req, Utc::now())
        .await?;

    let uids = state
        .notification_uids_for_thread(&task.thread_id, None)
        .await;
    state
        .notify_best_effort(
            &uids,
            PushEvent {
                title: format!("Approval needed: {}", task.title),
                body: summary,
                thread_id: Some(task.thread_id.clone()),
                task_id: Some(task.id.clone()),
                event_type: "task_waiting_approval".to_owned(),
            },
        )
        .await;

    Ok(Json(task))
}

#[derive(Debug, Default, Deserialize)]
pub struct CompleteTaskQuery {
    #[serde(default)]
    pub post_to_thread: Option<bool>,
}

pub async fn complete_task(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    Query(query): Query<CompleteTaskQuery>,
    Json(req): Json<CompleteTaskRequest>,
) -> Result<Json<Task>, ApiError> {
    let now = Utc::now();
    let summary = req.result_summary.clone();
    let task = state
        .repo
        .complete_task(&task_id, &agent.id, req, now)
        .await?;

    let uids = state
        .notification_uids_for_thread(&task.thread_id, None)
        .await;

    if query.post_to_thread == Some(true) {
        // A task has the project of its thread.
        let (content, content_offloaded, attachments) = state
            .maybe_offload_message(&summary, Vec::new(), &agent.id, &task.project_id)
            .await?;
        let msg = Message {
            id: Uuid::new_v4().to_string(),
            thread_id: task.thread_id.clone(),
            role: MessageRole::Agent,
            author_id: agent.id.clone(),
            author_name: agent.name.clone(),
            mentions: parse_mentions(&summary),
            content,
            content_offloaded,
            attachments,
            task_id: Some(task.id.clone()),
            created_at: Utc::now(),
        };
        let _ = state.repo.append_message(msg, &uids).await;
    }

    state
        .notify_best_effort(
            &uids,
            PushEvent {
                title: format!("Task completed: {}", task.title),
                body: summary,
                thread_id: Some(task.thread_id.clone()),
                task_id: Some(task.id.clone()),
                event_type: "task_completed".to_owned(),
            },
        )
        .await;

    Ok(Json(task))
}

pub async fn fail_task(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    Json(req): Json<FailTaskRequest>,
) -> Result<Json<Task>, ApiError> {
    let error_msg = req.error_msg.clone();
    let task = state
        .repo
        .fail_task(&task_id, &agent.id, req, Utc::now())
        .await?;

    let uids = state
        .notification_uids_for_thread(&task.thread_id, None)
        .await;
    state
        .notify_best_effort(
            &uids,
            PushEvent {
                title: format!("Task failed: {}", task.title),
                body: error_msg,
                thread_id: Some(task.thread_id.clone()),
                task_id: Some(task.id.clone()),
                event_type: "task_failed".to_owned(),
            },
        )
        .await;

    Ok(Json(task))
}

/// An agent's message may name a task of the same thread that is not another
/// agent's.
async fn check_message_task(
    state: &AppState,
    agent_id: &str,
    thread_id: &str,
    task_id: &str,
) -> Result<(), DomainError> {
    let task = match state.repo.get_task(task_id).await {
        Ok(task) if task.thread_id == thread_id => task,
        Ok(_) | Err(DomainError::NotFound(_)) => {
            return Err(DomainError::InvalidInput(
                "task_id is not a task of this thread".into(),
            ));
        }
        Err(err) => return Err(err),
    };
    let mut holders = [&task.assigned_agent_id, &task.claimed_by_agent_id]
        .into_iter()
        .flatten();
    if holders.any(|holder| holder != agent_id) {
        return Err(DomainError::Forbidden(
            "the task belongs to another agent".into(),
        ));
    }
    Ok(())
}

const MAX_ATTACHMENTS: usize = 20;

/// Each attachment must name a stored artifact, and is described by what is
/// stored, not by what the agent sent.
async fn stored_attachments(
    state: &AppState,
    requested: Vec<AttachmentRef>,
) -> Result<Vec<AttachmentRef>, DomainError> {
    if requested.len() > MAX_ATTACHMENTS {
        return Err(DomainError::InvalidInput(format!(
            "at most {MAX_ATTACHMENTS} attachments are allowed"
        )));
    }
    let mut stored: Vec<AttachmentRef> = Vec::with_capacity(requested.len());
    for attachment in requested {
        let same = |a: &&AttachmentRef| a.artifact_id == attachment.artifact_id;
        if let Some(read) = stored.iter().find(same) {
            stored.push(read.clone());
            continue;
        }
        let meta = match state.artifacts.meta(&attachment.artifact_id).await {
            Ok(meta) => meta,
            Err(DomainError::NotFound(_)) => {
                return Err(DomainError::InvalidInput(
                    "attachment is not a stored artifact".into(),
                ));
            }
            Err(err) => return Err(err),
        };
        stored.push(AttachmentRef {
            artifact_id: meta.id,
            filename: meta.filename,
            content_type: meta.content_type,
            size_bytes: meta.size_bytes,
            gcs_uri: meta.gcs_uri,
        });
    }
    Ok(stored)
}

pub async fn post_agent_message(
    AuthedAgent(agent): AuthedAgent,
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
    if let Some(task_id) = req.task_id.as_deref() {
        check_message_task(&state, &agent.id, &thread_id, task_id).await?;
    }
    let attachments = stored_attachments(&state, req.attachments).await?;

    let mentions = parse_mentions(&req.content);
    let (content, content_offloaded, attachments) = state
        .maybe_offload_message(&req.content, attachments, &agent.id, &thread.project_id)
        .await?;

    let unread_uids = state.notification_uids_for_thread(&thread_id, None).await;
    let msg = Message {
        id: Uuid::new_v4().to_string(),
        thread_id: thread_id.clone(),
        role: MessageRole::Agent,
        author_id: agent.id.clone(),
        author_name: agent.name.clone(),
        mentions,
        content: content.clone(),
        content_offloaded,
        attachments,
        task_id: req.task_id,
        created_at: Utc::now(),
    };

    let saved = state.repo.append_message(msg, &unread_uids).await?;

    state
        .notify_best_effort(
            &unread_uids,
            PushEvent {
                title: format!("{} replied", agent.name),
                body: content,
                thread_id: Some(thread_id),
                task_id: saved.task_id.clone(),
                event_type: "agent_message".to_owned(),
            },
        )
        .await;

    Ok((StatusCode::CREATED, Json(saved)))
}
