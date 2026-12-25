use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::OnceCell;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ember_domain::{
    AgentMe, AgentPresence, AgentProfile, AgentScope, AskApprovalRequest, AttachmentRef,
    CheckpointTaskRequest, ClaimTaskRequest, CompleteTaskRequest, DomainError, FailTaskRequest,
    Message, MessageRole, PollResponse, PollState, PostMessageRequest, ProjectStatus,
    RESERVED_AGENT_SLUGS, Task, clamp_lease_secs, ensure_project_open, in_project,
    is_registered_agent, same_project, task_artifact_ids,
};
use ember_infra::PushEvent;
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::AuthedAgent;
use crate::error::ApiError;
use crate::input::{Body, OptionalBody};
use crate::state::AppState;

const POLL_MENTIONS_LIMIT: usize = 50;

pub async fn agent_me(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
) -> Result<Json<AgentMe>, ApiError> {
    // A registered agent without a project is in none, not in General
    // (agent enrollment, section 5.4).
    let project = if is_registered_agent(&agent) && agent.project_id.is_empty() {
        None
    } else {
        state.project_summary(&agent.project_id).await?
    };
    Ok(Json(AgentMe { agent, project }))
}

/// Messages that call this agent, only from threads of its project.
async fn unread_mentions(
    state: &AppState,
    agent: AgentScope<'_>,
    slug: &str,
    since: Option<DateTime<Utc>>,
) -> Result<Vec<Message>, DomainError> {
    // A reserved word calls nobody, also not an agent that has it.
    if RESERVED_AGENT_SLUGS.contains(&slug) {
        return Ok(Vec::new());
    }
    let found = state
        .repo
        .list_recent_mentions(slug, since, POLL_MENTIONS_LIMIT)
        .await?;
    let mut own_threads: HashMap<String, bool> = HashMap::new();
    let mut messages = Vec::with_capacity(found.len());
    for message in found {
        let own = match own_threads.get(&message.thread_id) {
            Some(own) => *own,
            None => {
                let own = match state.repo.get_thread(&message.thread_id).await {
                    Ok(thread) => same_project(&thread.project_id, agent.project_id),
                    Err(DomainError::NotFound(_)) => false,
                    Err(err) => return Err(err),
                };
                own_threads.insert(message.thread_id.clone(), own);
                own
            }
        };
        if own {
            messages.push(message);
        }
    }
    Ok(messages)
}

/// What a connector says in a poll (connector protocol, section 7.2). A CLI
/// command says nothing.
#[derive(Debug, Default, Deserialize)]
pub struct PollQuery {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub slots: Option<String>,
}

fn poll_query(query: PollQuery) -> Result<(Option<PollState>, Option<u8>), DomainError> {
    let state = match query.state.as_deref() {
        None => None,
        Some("idle") => Some(PollState::Idle),
        Some("busy") => Some(PollState::Busy),
        Some("no_session") => Some(PollState::NoSession),
        Some(_) => {
            return Err(DomainError::InvalidInput(
                "state must be idle, busy or no_session".into(),
            ));
        }
    };
    let slots = match query.slots.as_deref() {
        None => None,
        Some("0") => Some(0),
        Some("1") => Some(1),
        Some(_) => return Err(DomainError::InvalidInput("slots must be 0 or 1".into())),
    };
    Ok((state, slots))
}

pub async fn agent_poll(
    AuthedAgent(mut agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
    Query(query): Query<PollQuery>,
) -> Result<Json<PollResponse>, ApiError> {
    let now = Utc::now();
    let (poll_state, slots) = poll_query(query)?;
    let project = state.project_summary(&agent.project_id).await?;
    let archived = project
        .as_ref()
        .is_some_and(|p| p.status == ProjectStatus::Archived);
    let tasks = if slots == Some(0) || archived {
        Vec::new()
    } else {
        state.repo.poll_claimable_tasks(&agent, now).await?.tasks
    };
    // A registered agent gets no mentions, an archived project none.
    let unread_mentions = if agent.machine_id.is_some() || archived {
        Vec::new()
    } else {
        // The later one: a record from before the cursor has only the poll
        // time, and an older version, after a rollback, moves only that.
        let since = agent.mentions_read_at.max(agent.last_polled_at);
        unread_mentions(&state, AgentScope::from(&agent), &agent.slug, since).await?
    };
    let presence = AgentPresence {
        last_seen_at: now,
        state: poll_state,
        slots,
    };
    state.seen(&agent.id, presence).await;
    // Last, so that a failure above loses no mention. Only a response with a
    // message moves the cursor: an idle poll does not write the agent.
    if let Some(newest) = unread_mentions.iter().map(|m| m.created_at).max() {
        state.repo.mark_mentions_read(&agent.id, newest).await?;
        agent.mentions_read_at = Some(newest);
    }
    agent.last_polled_at = Some(now);

    Ok(Json(PollResponse {
        agent,
        tasks,
        unread_mentions,
        server_time: now,
        project,
    }))
}

pub async fn claim_task(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    OptionalBody(body): OptionalBody<ClaimTaskRequest>,
) -> Result<Json<Task>, ApiError> {
    let req = body.unwrap_or_default();
    let lease_secs = clamp_lease_secs(req.lease_secs);
    let task = state
        .repo
        .claim_task(&task_id, (&agent).into(), lease_secs, Utc::now())
        .await?;
    Ok(Json(task))
}

pub async fn checkpoint_task(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    Body(req): Body<CheckpointTaskRequest>,
) -> Result<Json<Task>, ApiError> {
    let task = state
        .repo
        .checkpoint_task(&task_id, (&agent).into(), req, Utc::now())
        .await?;
    Ok(Json(task))
}

pub async fn ask_approval(
    AuthedAgent(agent): AuthedAgent,
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<String>,
    Body(req): Body<AskApprovalRequest>,
) -> Result<Json<Task>, ApiError> {
    let summary = req.summary.clone();
    let task = state
        .repo
        .request_task_approval(&task_id, (&agent).into(), req, Utc::now())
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
                project_id: Some(task.project_id.clone()),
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
    Body(mut req): Body<CompleteTaskRequest>,
) -> Result<Json<Task>, ApiError> {
    let now = Utc::now();
    let summary = req.result_summary.clone();
    let scope = AgentScope::from(&agent);
    if !req.artifact_ids.is_empty() {
        // The task comes first, so that a foreign one is reported as missing.
        scope.ensure_task(&state.repo.get_task(&task_id).await?)?;
        state.ensure_open(&agent.project_id).await?;
        req.artifact_ids = task_artifact_ids(std::mem::take(&mut req.artifact_ids))?;
        let tasks = OnceCell::new();
        for artifact_id in &req.artifact_ids {
            let file = state.file_for_agent(artifact_id, &agent, &tasks).await?;
            if file.is_none() {
                return Err(DomainError::InvalidInput(
                    "artifact_ids must be stored files of this project".into(),
                )
                .into());
            }
        }
    }
    let task = state.repo.complete_task(&task_id, scope, req, now).await?;

    let uids = state
        .notification_uids_for_thread(&task.thread_id, None)
        .await;

    // The task stays completed if its project was archived just now; only the
    // message is left out (section 9).
    let mut post = query.post_to_thread == Some(true);
    if post {
        let project = state.repo.get_project(&task.project_id).await;
        if project.is_ok_and(|p| ensure_project_open(p.as_ref()).is_err()) {
            tracing::info!(task_id = %task.id, "the project is archived: no message is posted");
            state.forget_project(&task.project_id);
            post = false;
        }
    }

    if post {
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
            // The task is completed already: a failed lookup only loses the mentions.
            mentions: mentions_of(&state, &agent, &summary, &task.project_id)
                .await
                .inspect_err(|err| tracing::warn!(%err, "mentions were not looked up"))
                .unwrap_or_default(),
            content,
            content_offloaded,
            attachments,
            task_id: Some(task.id.clone()),
            created_at: Utc::now(),
        };
        let _ = state
            .repo
            .append_message_in(&agent.project_id, msg, &uids)
            .await;
    }

    state
        .notify_best_effort(
            &uids,
            PushEvent {
                title: format!("Task completed: {}", task.title),
                body: summary,
                thread_id: Some(task.thread_id.clone()),
                task_id: Some(task.id.clone()),
                project_id: Some(task.project_id.clone()),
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
    Body(req): Body<FailTaskRequest>,
) -> Result<Json<Task>, ApiError> {
    let error_msg = req.error_msg.clone();
    let task = state
        .repo
        .fail_task(&task_id, (&agent).into(), req, Utc::now())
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
                project_id: Some(task.project_id.clone()),
                event_type: "task_failed".to_owned(),
            },
        )
        .await;

    Ok(Json(task))
}

/// The slugs that a text of this agent calls. What a registered agent writes
/// calls nobody (section 8.2).
async fn mentions_of(
    state: &AppState,
    agent: &AgentProfile,
    content: &str,
    project_id: &str,
) -> Result<Vec<String>, DomainError> {
    if is_registered_agent(agent) {
        return Ok(Vec::new());
    }
    let called = state.mentions_in(content, project_id).await?;
    Ok(called.into_iter().map(|(slug, _)| slug).collect())
}

/// An agent's message may name a task of the same thread that is not another
/// agent's.
async fn check_message_task(
    state: &AppState,
    agent_id: &str,
    thread_id: &str,
    task_id: &str,
    project_id: &str,
) -> Result<(), DomainError> {
    let task = match state.repo.get_task(task_id).await {
        Ok(task)
            if task.thread_id == thread_id
                && in_project(agent_id, project_id, &task.project_id) =>
        {
            task
        }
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

/// Each attachment must name a stored artifact of the project, and is described
/// by what is stored, not by what the agent sent.
async fn stored_attachments(
    state: &AppState,
    requested: Vec<AttachmentRef>,
    agent: &AgentProfile,
    own_tasks: &OnceCell<Vec<Task>>,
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
        let Some(meta) = state
            .file_for_agent(&attachment.artifact_id, agent, own_tasks)
            .await?
        else {
            return Err(DomainError::InvalidInput(
                "attachment is not a stored artifact".into(),
            ));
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
    Body(req): Body<PostMessageRequest>,
) -> Result<(StatusCode, Json<Message>), ApiError> {
    if req.content.trim().is_empty() && req.attachments.is_empty() {
        return Err(
            DomainError::InvalidInput("message content or attachments required".into()).into(),
        );
    }

    let thread = state.repo.get_thread(&thread_id).await?;
    if !in_project(&agent.id, &agent.project_id, &thread.project_id) {
        return Err(DomainError::NotFound(format!("thread {thread_id}")).into());
    }
    state.ensure_open(&agent.project_id).await?;
    let own_tasks = OnceCell::new();
    if is_registered_agent(&agent) {
        let tasks = state.tasks_of(&agent, &own_tasks).await?;
        if !tasks.iter().any(|task| task.thread_id == thread_id) {
            return Err(DomainError::Forbidden(
                "this agent writes only in threads with a task for it".into(),
            )
            .into());
        }
    }
    if let Some(task_id) = req.task_id.as_deref() {
        check_message_task(&state, &agent.id, &thread_id, task_id, &thread.project_id).await?;
    }
    let attachments = stored_attachments(&state, req.attachments, &agent, &own_tasks).await?;

    let mentions = mentions_of(&state, &agent, &req.content, &thread.project_id).await?;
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

    let saved = state
        .repo
        .append_message_in(&agent.project_id, msg, &unread_uids)
        .await?;

    state
        .notify_best_effort(
            &unread_uids,
            PushEvent {
                title: format!("{} replied", agent.name),
                body: content,
                thread_id: Some(thread_id),
                task_id: saved.task_id.clone(),
                project_id: Some(agent.project_id.clone()),
                event_type: "agent_message".to_owned(),
            },
        )
        .await;

    Ok((StatusCode::CREATED, Json(saved)))
}
