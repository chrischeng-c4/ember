#[path = "support/run.rs"]
mod run;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use run::output_within_limit;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use clap::Parser;
use ember_cli::cli::Cli;
use ember_domain::{
    AgentProfile, AgentStatus, ApiErrorBody, ApprovalRequest, ArtifactMeta, AskApprovalRequest,
    CheckpointTaskRequest, ClaimTaskRequest, CompleteTaskRequest, FailTaskRequest, MemoryEntry,
    MemoryScope, Message, MessageRole, PollResponse, PostMessageRequest, PutMemoryRequest, Task,
    TaskStatus,
};
use serde::Deserialize;
use tokio::net::TcpListener;

const TEST_API_KEY: &str = "emb_12345678_0123456789abcdef0123456789abcdef";

#[derive(Default)]
struct MockStore {
    artifacts: HashMap<String, (ArtifactMeta, Vec<u8>)>,
    next_artifact_num: u32,
    last_complete_post_to_thread: Option<bool>,
    last_complete_req: Option<CompleteTaskRequest>,
    last_checkpoint_req: Option<CheckpointTaskRequest>,
    last_ask_approval_req: Option<AskApprovalRequest>,
    last_fail_req: Option<FailTaskRequest>,
    last_message_req: Option<PostMessageRequest>,
    last_memory_query: Option<MemoryQueryParams>,
    memories: Vec<MemoryEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct MemoryQueryParams {
    scope: Option<String>,
    q: Option<String>,
    tag: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct CompleteQueryParams {
    post_to_thread: Option<bool>,
}

type SharedState = Arc<Mutex<MockStore>>;

fn check_auth(headers: &HeaderMap) -> Result<(), Response> {
    let expected = format!("Bearer {TEST_API_KEY}");
    match headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        Some(v) if v == expected => Ok(()),
        _ => Err((
            StatusCode::UNAUTHORIZED,
            Json(ApiErrorBody {
                code: "UNAUTHORIZED".into(),
                message: "invalid or missing bearer token".into(),
            }),
        )
            .into_response()),
    }
}

fn sample_agent() -> AgentProfile {
    let now = Utc::now();
    AgentProfile {
        id: "agent-1".into(),
        project_id: "default".into(),
        name: "Builder Bot".into(),
        slug: "builder-bot".into(),
        description: "Runs builds".into(),
        capabilities: vec!["build".into(), "test".into()],
        status: AgentStatus::Active,
        key_prefix: "emb_12345678".into(),
        last_polled_at: Some(now),
        created_at: now,
        updated_at: now,
        revoked_at: None,
        mentions_read_at: None,
        machine_id: None,
        created_by: None,
        key_version: None,
        registration: Default::default(),
    }
}

fn sample_task(id: &str, status: TaskStatus) -> Task {
    let now = Utc::now();
    Task {
        id: id.into(),
        project_id: "default".into(),
        thread_id: "thread-1".into(),
        title: "Compile workspace".into(),
        description: "Build all crates".into(),
        assigned_agent_id: Some("agent-1".into()),
        idempotency_key: None,
        status,
        step_count: 1,
        max_steps: 15,
        checkpoint_state: None,
        approval_request: None,
        approval_decision: None,
        claimed_by_agent_id: Some("agent-1".into()),
        lease_expires_at: None,
        result_summary: None,
        artifact_ids: Vec::new(),
        error_msg: None,
        cancel_reason: None,
        cancelled_while_running: false,
        started_by_uid: None,
        created_by: "user-1".into(),
        created_at: now,
        updated_at: now,
    }
}

async fn handle_me(headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    Json(sample_agent()).into_response()
}

async fn handle_poll(headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let now = Utc::now();
    Json(PollResponse {
        agent: sample_agent(),
        tasks: vec![sample_task("task-1", TaskStatus::Queued)],
        unread_mentions: vec![Message {
            id: "msg-1".into(),
            thread_id: "thread-1".into(),
            role: MessageRole::Human,
            author_id: "user-1".into(),
            author_name: "Alice".into(),
            mentions: vec!["builder-bot".into()],
            content: "@builder-bot please build".into(),
            content_offloaded: false,
            attachments: Vec::new(),
            task_id: Some("task-1".into()),
            created_at: now,
        }],
        server_time: now,
        project: None,
    })
    .into_response()
}

async fn handle_claim(
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(_req): Json<ClaimTaskRequest>,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    if task_id == "task-conflict" {
        return (
            StatusCode::CONFLICT,
            Json(ApiErrorBody {
                code: "CONFLICT".into(),
                message: "task task-conflict is currently leased by another agent".into(),
            }),
        )
            .into_response();
    }
    Json(sample_task(&task_id, TaskStatus::Running)).into_response()
}

async fn handle_checkpoint(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(req): Json<CheckpointTaskRequest>,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let mut task = sample_task(&task_id, TaskStatus::Running);
    task.step_count = 2;
    task.checkpoint_state = req.checkpoint_state.clone();
    state.lock().unwrap().last_checkpoint_req = Some(req);
    Json(task).into_response()
}

async fn handle_ask_approval(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(req): Json<AskApprovalRequest>,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let mut task = sample_task(&task_id, TaskStatus::WaitingApproval);
    task.approval_request = Some(ApprovalRequest {
        summary: req.summary.clone(),
        action_type: req.action_type.clone(),
        payload: req.payload.clone(),
        requested_at: Utc::now(),
    });
    state.lock().unwrap().last_ask_approval_req = Some(req);
    Json(task).into_response()
}

async fn handle_complete(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(query): Query<CompleteQueryParams>,
    Json(req): Json<CompleteTaskRequest>,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let mut task = sample_task(&task_id, TaskStatus::Completed);
    task.result_summary = Some(req.result_summary.clone());
    task.artifact_ids = req.artifact_ids.clone();
    {
        let mut store = state.lock().unwrap();
        store.last_complete_post_to_thread = query.post_to_thread;
        store.last_complete_req = Some(req);
    }
    Json(task).into_response()
}

async fn handle_fail(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(req): Json<FailTaskRequest>,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let mut task = sample_task(&task_id, TaskStatus::Failed);
    task.error_msg = Some(req.error_msg.clone());
    state.lock().unwrap().last_fail_req = Some(req);
    Json(task).into_response()
}

async fn handle_post_message(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
    Json(req): Json<PostMessageRequest>,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let msg = Message {
        id: "msg-reply-1".into(),
        thread_id,
        role: MessageRole::Agent,
        author_id: "agent-1".into(),
        author_name: "Builder Bot".into(),
        mentions: Vec::new(),
        content: req.content.clone(),
        content_offloaded: false,
        attachments: req.attachments.clone(),
        task_id: req.task_id.clone(),
        created_at: Utc::now(),
    };
    state.lock().unwrap().last_message_req = Some(req);
    Json(msg).into_response()
}

async fn handle_upload_artifact(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let filename = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unnamed.bin")
        .to_owned();
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();

    let mut store = state.lock().unwrap();
    store.next_artifact_num += 1;
    let id = format!("art-{}", store.next_artifact_num);
    let meta = ArtifactMeta {
        id: id.clone(),
        project_id: "default".into(),
        filename,
        content_type,
        size_bytes: body.len() as u64,
        gcs_uri: Some(format!("gs://ember-test/{id}")),
        created_by: "agent-1".into(),
        created_at: Utc::now(),
    };
    store.artifacts.insert(id, (meta.clone(), body.to_vec()));
    Json(meta).into_response()
}

async fn handle_download_artifact(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(artifact_id): Path<String>,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let store = state.lock().unwrap();
    match store.artifacts.get(&artifact_id) {
        Some((_, bytes)) => (StatusCode::OK, bytes.clone()).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(ApiErrorBody {
                code: "NOT_FOUND".into(),
                message: format!("artifact {artifact_id} not found"),
            }),
        )
            .into_response(),
    }
}

async fn handle_list_memories(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(params): Query<MemoryQueryParams>,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let mut store = state.lock().unwrap();
    store.last_memory_query = Some(params.clone());
    let mut out: Vec<MemoryEntry> = store
        .memories
        .iter()
        .filter(|m| {
            if let Some(scope) = &params.scope
                && m.scope.as_scope_key() != *scope
            {
                return false;
            }
            if let Some(tag) = &params.tag
                && !m.tags.iter().any(|t| t == tag)
            {
                return false;
            }
            if let Some(q) = &params.q {
                let q_low = q.to_ascii_lowercase();
                if !m.title.to_ascii_lowercase().contains(&q_low)
                    && !m.summary.to_ascii_lowercase().contains(&q_low)
                {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();
    if let Some(limit) = params.limit {
        out.truncate(limit);
    }
    Json(out).into_response()
}

async fn handle_put_memory(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Json(req): Json<PutMemoryRequest>,
) -> Response {
    if let Err(resp) = check_auth(&headers) {
        return resp;
    }
    let now = Utc::now();
    let mut store = state.lock().unwrap();
    let id = req
        .id
        .unwrap_or_else(|| format!("mem-{}", store.memories.len() + 1));
    let entry = MemoryEntry {
        id,
        project_id: "default".into(),
        scope: req.scope,
        title: req.title,
        summary: req.summary,
        tags: req.tags,
        source_thread_id: req.source_thread_id,
        embedding: req.embedding,
        created_by: "agent-1".into(),
        created_at: now,
        updated_at: now,
    };
    store.memories.push(entry.clone());
    Json(entry).into_response()
}

async fn spawn_mock_server() -> (String, SharedState) {
    let state = SharedState::default();
    let app = Router::new()
        .route("/api/v1/agent/me", get(handle_me))
        .route("/api/v1/agent/poll", get(handle_poll))
        .route("/api/v1/agent/tasks/{id}/claim", post(handle_claim))
        .route(
            "/api/v1/agent/tasks/{id}/checkpoint",
            post(handle_checkpoint),
        )
        .route(
            "/api/v1/agent/tasks/{id}/ask-approval",
            post(handle_ask_approval),
        )
        .route("/api/v1/agent/tasks/{id}/complete", post(handle_complete))
        .route("/api/v1/agent/tasks/{id}/fail", post(handle_fail))
        .route(
            "/api/v1/agent/threads/{thread_id}/messages",
            post(handle_post_message),
        )
        .route("/api/v1/artifacts", post(handle_upload_artifact))
        .route("/api/v1/artifacts/{id}", get(handle_download_artifact))
        .route(
            "/api/v1/memories",
            get(handle_list_memories).post(handle_put_memory),
        )
        .with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve mock api");
    });

    (format!("http://{addr}"), state)
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

async fn run_args(args: &[&str]) -> Result<String, ember_cli::error::CliError> {
    let cli = Cli::try_parse_from(args).expect("parse cli args");
    ember_cli::run(cli).await
}

#[tokio::test]
async fn full_agent_cli_workflow_against_mock_server() {
    let (base_url, state) = spawn_mock_server().await;
    let tmp = TempDir::new("ember-cli-e2e");
    let cfg_path = tmp.path.join("config.json");
    let cfg_str = cfg_path.to_str().unwrap();

    // 1. init saves config file and sets 0600 permissions.
    let init_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "init",
        "--url",
        &base_url,
        "--api-key",
        TEST_API_KEY,
    ])
    .await
    .expect("init");
    let init_json: serde_json::Value = serde_json::from_str(&init_out).expect("init json");
    assert_eq!(init_json["status"], "saved");
    assert_eq!(init_json["url"], base_url);

    // 2. whoami reads credentials from saved config.
    let whoami_out = run_args(&["ember", "--config", cfg_str, "--json", "whoami"])
        .await
        .expect("whoami");
    let profile: AgentProfile = serde_json::from_str(&whoami_out).expect("parse profile");
    assert_eq!(profile.id, "agent-1");
    assert_eq!(profile.slug, "builder-bot");

    // 3. poll returns tasks and unread mentions.
    let poll_out = run_args(&["ember", "--config", cfg_str, "--json", "poll"])
        .await
        .expect("poll");
    let poll: PollResponse = serde_json::from_str(&poll_out).expect("parse poll");
    assert_eq!(poll.tasks.len(), 1);
    assert_eq!(poll.unread_mentions.len(), 1);

    // 4. claim succeeds for queued task and fails with 409 CONFLICT for leased task.
    let claim_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "claim",
        "task-1",
        "--lease-secs",
        "300",
    ])
    .await
    .expect("claim");
    let claimed: Task = serde_json::from_str(&claim_out).expect("parse claimed");
    assert_eq!(claimed.status, TaskStatus::Running);

    let conflict_err = run_args(&["ember", "--config", cfg_str, "claim", "task-conflict"])
        .await
        .expect_err("expected 409 conflict");
    let err_msg = conflict_err.to_string();
    assert!(err_msg.contains("409"), "unexpected error: {err_msg}");
    assert!(err_msg.contains("CONFLICT"), "unexpected error: {err_msg}");

    // 5. checkpoint sends JSON state, message, and lease_secs.
    let cp_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "checkpoint",
        "task-1",
        "--state",
        r#"{"step":"compile","ok":true}"#,
        "--message",
        "Compiled domain crate",
        "--lease-secs",
        "600",
    ])
    .await
    .expect("checkpoint");
    let cp_task: Task = serde_json::from_str(&cp_out).expect("parse checkpoint task");
    assert_eq!(cp_task.step_count, 2);
    {
        let store = state.lock().unwrap();
        let req = store.last_checkpoint_req.as_ref().unwrap();
        assert_eq!(
            req.progress_message.as_deref(),
            Some("Compiled domain crate")
        );
        assert_eq!(req.lease_secs, Some(600));
        assert_eq!(req.checkpoint_state.as_ref().unwrap()["step"], "compile");
    }

    // 6. ask-approval with inline --payload and with --payload-file.
    let payload_file = tmp.path.join("approval.json");
    fs::write(&payload_file, r#"{"target":"prod","replicas":3}"#).expect("write payload file");
    let approval_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "ask-approval",
        "task-1",
        "--summary",
        "Deploy build to prod",
        "--action-type",
        "deploy",
        "--payload-file",
        payload_file.to_str().unwrap(),
    ])
    .await
    .expect("ask-approval");
    let approval_task: Task = serde_json::from_str(&approval_out).expect("parse approval task");
    assert_eq!(approval_task.status, TaskStatus::WaitingApproval);
    {
        let store = state.lock().unwrap();
        let req = store.last_ask_approval_req.as_ref().unwrap();
        assert_eq!(req.action_type, "deploy");
        assert_eq!(req.payload.as_ref().unwrap()["replicas"], 3);
    }

    // 7. upload and download roundtrip.
    let sample_file = tmp.path.join("report.txt");
    let sample_bytes = b"ember build report\nline 2\n";
    fs::write(&sample_file, sample_bytes).expect("write report");

    let upload_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "upload",
        sample_file.to_str().unwrap(),
    ])
    .await
    .expect("upload");
    let uploaded: ArtifactMeta = serde_json::from_str(&upload_out).expect("parse artifact meta");
    assert_eq!(uploaded.filename, "report.txt");
    assert_eq!(uploaded.content_type, "text/plain; charset=utf-8");
    assert_eq!(uploaded.size_bytes, sample_bytes.len() as u64);

    let downloaded_path = tmp.path.join("downloads").join("report-copy.txt");
    let dl_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "download",
        &uploaded.id,
        "-o",
        downloaded_path.to_str().unwrap(),
    ])
    .await
    .expect("download");
    let dl_json: serde_json::Value = serde_json::from_str(&dl_out).expect("parse dl json");
    assert_eq!(dl_json["bytes"], sample_bytes.len());
    assert_eq!(
        fs::read(&downloaded_path).expect("read download"),
        sample_bytes
    );

    // 8. reply --attach uploads attachment first and includes AttachmentRef.
    let reply_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "reply",
        "thread-1",
        "Here is the build report",
        "--task-id",
        "task-1",
        "--attach",
        sample_file.to_str().unwrap(),
    ])
    .await
    .expect("reply");
    let posted: Message = serde_json::from_str(&reply_out).expect("parse message");
    assert_eq!(posted.attachments.len(), 1);
    assert_eq!(posted.attachments[0].filename, "report.txt");
    {
        let store = state.lock().unwrap();
        let req = store.last_message_req.as_ref().unwrap();
        assert_eq!(req.task_id.as_deref(), Some("task-1"));
        assert!(req.dispatch_task.is_none());
        assert_eq!(req.attachments.len(), 1);
    }

    // 9. complete --post-to-thread --attach uploads artifact and passes post_to_thread=true.
    let complete_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "complete",
        "task-1",
        "--summary",
        "All checks passed",
        "--post-to-thread",
        "--attach",
        sample_file.to_str().unwrap(),
    ])
    .await
    .expect("complete");
    let completed: Task = serde_json::from_str(&complete_out).expect("parse completed task");
    assert_eq!(completed.status, TaskStatus::Completed);
    assert_eq!(completed.artifact_ids.len(), 1);
    {
        let store = state.lock().unwrap();
        assert_eq!(store.last_complete_post_to_thread, Some(true));
        let req = store.last_complete_req.as_ref().unwrap();
        assert_eq!(req.result_summary, "All checks passed");
        assert_eq!(req.artifact_ids.len(), 1);
    }

    // 10. fail sends error_msg.
    let fail_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "fail",
        "task-2",
        "--error",
        "linker error",
    ])
    .await
    .expect("fail");
    let failed: Task = serde_json::from_str(&fail_out).expect("parse failed task");
    assert_eq!(failed.status, TaskStatus::Failed);
    assert_eq!(failed.error_msg.as_deref(), Some("linker error"));
    assert_eq!(
        state
            .lock()
            .unwrap()
            .last_fail_req
            .as_ref()
            .unwrap()
            .error_msg,
        "linker error"
    );

    // 11. memory put, list, and search.
    let put_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "memory",
        "put",
        "--title",
        "Workspace Build",
        "--summary",
        "Always use CARGO_TARGET_DIR under /tmp",
        "--scope",
        "agent:agent-1",
        "--tag",
        "rust",
        "--tag",
        "build",
        "--thread-id",
        "thread-1",
    ])
    .await
    .expect("memory put");
    let saved_mem: MemoryEntry = serde_json::from_str(&put_out).expect("parse memory");
    assert_eq!(saved_mem.scope, MemoryScope::Agent("agent-1".into()));
    assert_eq!(saved_mem.tags, vec!["rust", "build"]);

    let list_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "memory",
        "list",
        "--scope",
        "agent:agent-1",
        "--tag",
        "rust",
        "--limit",
        "5",
    ])
    .await
    .expect("memory list");
    let listed: Vec<MemoryEntry> = serde_json::from_str(&list_out).expect("parse memory list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "Workspace Build");

    let search_out = run_args(&[
        "ember",
        "--config",
        cfg_str,
        "--json",
        "memory",
        "search",
        "CARGO_TARGET_DIR",
        "--scope",
        "agent:agent-1",
        "--limit",
        "10",
    ])
    .await
    .expect("memory search");
    let searched: Vec<MemoryEntry> =
        serde_json::from_str(&search_out).expect("parse memory search");
    assert_eq!(searched.len(), 1);
    {
        let store = state.lock().unwrap();
        let q = store.last_memory_query.as_ref().unwrap();
        assert_eq!(q.q.as_deref(), Some("CARGO_TARGET_DIR"));
        assert_eq!(q.scope.as_deref(), Some("agent:agent-1"));
        assert_eq!(q.limit, Some(10));
    }
}

#[tokio::test]
async fn binary_exits_nonzero_and_prints_api_error_on_409() {
    let (base_url, _state) = spawn_mock_server().await;
    let bin = env!("CARGO_BIN_EXE_ember");

    let output = tokio::task::spawn_blocking(move || {
        output_within_limit(Command::new(bin).args([
            "--url",
            &base_url,
            "--api-key",
            TEST_API_KEY,
            "claim",
            "task-conflict",
        ]))
    })
    .await
    .expect("join blocking");

    assert!(
        !output.status.success(),
        "expected non-zero exit code for 409 conflict"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("409") && stderr.contains("CONFLICT"),
        "expected structured API error on stderr, got: {stderr}"
    );
}
