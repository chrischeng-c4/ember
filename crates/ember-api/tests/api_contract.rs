use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use ember_api::{AppState, router};
use ember_domain::{
    AgentProfile, AgentSecret, AgentStatus, ArtifactMeta, ClientConfig, CreateAgentResponse,
    DomainError, INLINE_CONTENT_LIMIT_BYTES, MemoryEntry, MemoryScope, Message, PollResponse,
    RotateKeyResponse, Task, TaskStatus, Thread,
};
use ember_infra::{
    AgentAuth, ArtifactStore, EmberInfra, EmberRuntimeConfig, FirestoreRepository, HumanAuth,
    InMemoryRepository, LocalArtifactStore, RecordingNotifier, Repository,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

struct TestHarness {
    app: Router,
    notifier: Arc<RecordingNotifier>,
    data_dir: PathBuf,
    allowed_token: String,
    disallowed_token: String,
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

fn b64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        }
    }
    out
}

fn unsigned_emulator_jwt(project_id: &str, uid: &str) -> String {
    let now = Utc::now().timestamp() as u64;
    let header = b64url_encode(br#"{"alg":"none","typ":"JWT"}"#);
    let payload_str = json!({
        "iss": format!("https://securetoken.google.com/{project_id}"),
        "aud": project_id,
        "sub": uid,
        "iat": now,
        "auth_time": now,
        "exp": now + 3600,
        "email": format!("{uid}@ember.local"),
        "email_verified": true,
    })
    .to_string();
    let payload = b64url_encode(payload_str.as_bytes());
    format!("{header}.{payload}.")
}

fn build_harness() -> TestHarness {
    build_harness_with("demo-ember", Arc::new(InMemoryRepository::new()))
}

fn build_harness_with(project_id: &str, repo: Arc<dyn Repository>) -> TestHarness {
    let data_dir = std::env::temp_dir().join(format!("ember-api-test-{}", Uuid::new_v4()));
    let artifacts = Arc::new(LocalArtifactStore::new(&data_dir));
    build_harness_on(project_id, repo, artifacts, data_dir)
}

fn build_harness_on(
    project_id: &str,
    repo: Arc<dyn Repository>,
    artifacts: Arc<dyn ArtifactStore>,
    data_dir: PathBuf,
) -> TestHarness {
    let allowed_uids = vec!["demo-user-a".to_owned(), "demo-user-b".to_owned()];
    build_harness_allowing(
        project_id,
        repo,
        artifacts,
        data_dir,
        allowed_uids,
        Some("127.0.0.1:9099".to_owned()),
    )
}

/// A harness with its own allowlist. `auth_emulator_host` is what the config reports;
/// token verification always accepts emulator tokens.
fn build_harness_allowing(
    project_id: &str,
    repo: Arc<dyn Repository>,
    artifacts: Arc<dyn ArtifactStore>,
    data_dir: PathBuf,
    allowed_uids: Vec<String>,
    auth_emulator_host: Option<String>,
) -> TestHarness {
    let config = EmberRuntimeConfig {
        project_id: project_id.to_owned(),
        region: "asia-east1".to_owned(),
        allowed_uids: allowed_uids.clone(),
        artifact_bucket: None,
        local_data_dir: data_dir.clone(),
        config_path: None,
        app_check_project_number: None,
        app_check_site_key: None,
        firestore_emulator_host: None,
        firestore_database: "(default)".to_owned(),
        firebase_auth_emulator_host: auth_emulator_host,
        port: 8080,
        firebase_api_key: "demo-api-key".to_owned(),
        firebase_auth_domain: "demo-ember.firebaseapp.com".to_owned(),
        firebase_storage_bucket: "demo-ember.appspot.com".to_owned(),
        firebase_messaging_sender_id: "000000000000".to_owned(),
        firebase_app_id: "1:000000000000:web:demo".to_owned(),
        vapid_key: None,
        demo_users: Vec::new(),
        use_in_memory_repo: true,
    };

    let client_config = config.client_config();
    let notifier = Arc::new(RecordingNotifier::new());
    let human_auth = HumanAuth::new(project_id, &allowed_uids, true).expect("human auth");
    let agent_auth = AgentAuth::new();

    let infra = EmberInfra {
        config,
        repo,
        artifacts,
        push: Arc::clone(&notifier) as _,
        human_auth,
        agent_auth,
        client_config,
    };

    let state = Arc::new(AppState::from_infra(infra));
    let app = router(state, None);

    TestHarness {
        app,
        notifier,
        data_dir,
        allowed_token: unsigned_emulator_jwt(project_id, "demo-user-a"),
        disallowed_token: unsigned_emulator_jwt(project_id, "intruder-uid"),
    }
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header(AUTHORIZATION, format!("Bearer {tok}"));
    }
    let req = if let Some(val) = body {
        builder
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .expect("build json request")
    } else {
        builder.body(Body::empty()).expect("build empty request")
    };

    let resp = app.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 10 * 1024 * 1024)
        .await
        .expect("read body");
    (status, bytes.to_vec())
}

fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> T {
    serde_json::from_slice(bytes).expect("parse json response")
}

#[tokio::test]
async fn healthz_and_config_endpoints_work_under_v1_and_api_aliases() {
    let h = build_harness();

    let (status, body) = send_json(&h.app, Method::GET, "/healthz", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let health: Value = parse_json(&body);
    assert_eq!(health, json!({ "status": "ok" }));

    for path in ["/api/v1/config", "/api/config"] {
        let (status, body) = send_json(&h.app, Method::GET, path, None, None).await;
        assert_eq!(status, StatusCode::OK);
        let cfg: ClientConfig = parse_json(&body);
        assert_eq!(cfg.firebase_project_id, "demo-ember");
        assert_eq!(cfg.firestore_database, "(default)");
        assert_eq!(
            cfg.auth_emulator_url.as_deref(),
            Some("http://127.0.0.1:9099")
        );
    }
}

#[tokio::test]
async fn public_config_does_not_list_allowed_users() {
    let h = build_harness();

    for path in ["/api/v1/config", "/api/config"] {
        let (status, body) = send_json(&h.app, Method::GET, path, None, None).await;
        assert_eq!(status, StatusCode::OK);
        let body = String::from_utf8(body).expect("utf-8 body");
        assert!(!body.contains("allowed_uids"), "{body}");
        assert!(!body.contains("demo-user-a"), "{body}");
    }
}

#[tokio::test]
async fn human_auth_enforces_401_403_and_200() {
    let h = build_harness();

    let (status, _) = send_json(&h.app, Method::GET, "/api/v1/agents", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = send_json(
        &h.app,
        Method::GET,
        "/api/v1/agents",
        Some(&h.disallowed_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, body) = send_json(
        &h.app,
        Method::GET,
        "/api/v1/agents",
        Some(&h.allowed_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let agents: Vec<AgentProfile> = parse_json(&body);
    assert!(agents.is_empty());
}

#[tokio::test]
async fn agent_lifecycle_never_leaks_key_hash_and_enforces_rotation_and_revocation() {
    let h = build_harness();

    let (status, body) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/agents",
        Some(&h.allowed_token),
        Some(json!({
            "name": "Research Bot",
            "description": "Summarizes docs",
            "capabilities": ["search"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(!String::from_utf8_lossy(&body).contains("key_hash"));

    let created: CreateAgentResponse = parse_json(&body);
    assert_eq!(created.agent.slug, "research-bot");
    assert!(created.api_key.starts_with("emb_"));

    // Listing agents never leaks key_hash.
    let (status, list_body) = send_json(
        &h.app,
        Method::GET,
        "/api/v1/agents",
        Some(&h.allowed_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&list_body).contains("key_hash"));

    // Agent can call /api/v1/agent/me and /api/agents/me.
    for path in ["/api/v1/agent/me", "/api/agents/me"] {
        let (status, me_body) =
            send_json(&h.app, Method::GET, path, Some(&created.api_key), None).await;
        assert_eq!(status, StatusCode::OK);
        let me: AgentProfile = parse_json(&me_body);
        assert_eq!(me.id, created.agent.id);
    }

    // Rotate key -> old key rejected, new key accepted.
    let (status, rot_body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/agents/{}/rotate-key", created.agent.id),
        Some(&h.allowed_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rotated: RotateKeyResponse = parse_json(&rot_body);
    assert_ne!(rotated.api_key, created.api_key);

    let (status, _) = send_json(
        &h.app,
        Method::GET,
        "/api/v1/agent/me",
        Some(&created.api_key),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = send_json(
        &h.app,
        Method::GET,
        "/api/v1/agent/me",
        Some(&rotated.api_key),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Revoke agent -> new key rejected too.
    let (status, rev_body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/agents/{}/revoke", created.agent.id),
        Some(&h.allowed_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let revoked: AgentProfile = parse_json(&rev_body);
    assert_eq!(revoked.status, AgentStatus::Revoked);

    let (status, _) = send_json(
        &h.app,
        Method::GET,
        "/api/v1/agent/me",
        Some(&rotated.api_key),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn thread_message_offload_and_artifact_download_flow() {
    let h = build_harness();

    let (status, body) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/threads",
        Some(&h.allowed_token),
        Some(json!({ "title": "Offload Test" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let thread: Thread = parse_json(&body);
    assert!(thread.participants.contains(&"demo-user-a".to_owned()));
    assert!(thread.participants.contains(&"demo-user-b".to_owned()));

    let huge_content = "X".repeat(INLINE_CONTENT_LIMIT_BYTES + 1024);
    let (status, body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/threads/{}/messages", thread.id),
        Some(&h.allowed_token),
        Some(json!({ "content": huge_content })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let msg: Message = parse_json(&body);
    assert!(msg.content_offloaded);
    assert!(msg.content.contains("[Offloaded full message to artifact"));
    assert_eq!(msg.attachments.len(), 1);
    let artifact_id = &msg.attachments[0].artifact_id;

    // Unauthenticated download is strictly 401.
    let (status, _) = send_json(
        &h.app,
        Method::GET,
        &format!("/api/v1/artifacts/{artifact_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Header-authenticated download returns exact original bytes.
    let (status, downloaded) = send_json(
        &h.app,
        Method::GET,
        &format!("/api/v1/artifacts/{artifact_id}"),
        Some(&h.allowed_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(downloaded, huge_content.as_bytes());

    // Raw binary upload via POST /api/v1/artifacts.
    let upload_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/artifacts")
        .header(AUTHORIZATION, format!("Bearer {}", h.allowed_token))
        .header("x-filename", "notes.bin")
        .header(CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(vec![1u8, 2, 3, 4, 5]))
        .expect("upload request");
    let resp = h.app.clone().oneshot(upload_req).await.expect("upload");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let meta_bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let meta: ArtifactMeta = parse_json(&meta_bytes);
    assert_eq!(meta.filename, "notes.bin");
    assert_eq!(meta.size_bytes, 5);
}

#[tokio::test]
async fn full_task_dispatch_poll_double_claim_max_steps_approval_push_complete_and_memories() {
    let h = build_harness();

    // Register two agents: Alpha and Beta.
    let (_, body_a) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/agents",
        Some(&h.allowed_token),
        Some(json!({ "name": "Alpha Worker" })),
    )
    .await;
    let agent_a: CreateAgentResponse = parse_json(&body_a);

    let (_, body_b) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/agents",
        Some(&h.allowed_token),
        Some(json!({ "name": "Beta Worker" })),
    )
    .await;
    let agent_b: CreateAgentResponse = parse_json(&body_b);

    // Create thread.
    let (status, thread_body) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/threads",
        Some(&h.allowed_token),
        Some(json!({ "title": "Release Prep" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let thread: Thread = parse_json(&thread_body);

    // Post message with @alpha-worker mention and dispatch_task (without explicit assigned_agent_id).
    let (status, msg_body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/threads/{}/messages", thread.id),
        Some(&h.allowed_token),
        Some(json!({
            "content": "@alpha-worker please prepare release notes",
            "dispatch_task": {
                "title": "Prepare release notes",
                "max_steps": 2
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let msg: Message = parse_json(&msg_body);
    assert_eq!(msg.mentions, vec!["alpha-worker".to_owned()]);
    let task_id = msg.task_id.expect("dispatched task_id");

    // Agent A polls and receives the task + unread mention.
    let (status, poll_body) = send_json(
        &h.app,
        Method::GET,
        "/api/v1/agent/poll",
        Some(&agent_a.api_key),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let poll: PollResponse = parse_json(&poll_body);
    assert_eq!(poll.tasks.len(), 1);
    assert_eq!(poll.tasks[0].id, task_id);
    assert_eq!(
        poll.tasks[0].assigned_agent_id.as_deref(),
        Some(agent_a.agent.id.as_str())
    );
    assert_eq!(poll.unread_mentions.len(), 1);

    // Create an unassigned task to test concurrent double-claim 409 Conflict.
    let (status, unassigned_body) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/tasks",
        Some(&h.allowed_token),
        Some(json!({
            "thread_id": thread.id,
            "title": "Unassigned race task",
            "max_steps": 2
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let unassigned: Task = parse_json(&unassigned_body);

    let (status, _) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/agent/tasks/{}/claim", unassigned.id),
        Some(&agent_a.api_key),
        Some(json!({ "lease_secs": 300 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Second agent attempting to claim the leased task receives 409 Conflict.
    let (status, _) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/agent/tasks/{}/claim", unassigned.id),
        Some(&agent_b.api_key),
        Some(json!({ "lease_secs": 300 })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Claim the assigned task with Agent A and checkpoint up to max_steps = 2.
    let (status, _) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/agent/tasks/{task_id}/claim"),
        Some(&agent_a.api_key),
        Some(json!({ "lease_secs": 300 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    for step in 1..=2 {
        let (status, cp_body) = send_json(
            &h.app,
            Method::POST,
            &format!("/api/v1/agent/tasks/{task_id}/checkpoint"),
            Some(&agent_a.api_key),
            Some(json!({ "checkpoint_state": { "step": step } })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let cp: Task = parse_json(&cp_body);
        assert_eq!(cp.step_count, step);
    }

    // 3rd checkpoint exceeds max_steps = 2 -> 409 Conflict (MAX_STEPS_EXCEEDED).
    let (status, err_body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/agent/tasks/{task_id}/checkpoint"),
        Some(&agent_a.api_key),
        Some(json!({ "checkpoint_state": { "step": 3 } })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let err_val: Value = parse_json(&err_body);
    assert_eq!(err_val["code"], "MAX_STEPS_EXCEEDED");

    // Request approval -> task enters WaitingApproval and RecordingNotifier receives push!
    h.notifier.clear().await;
    let (status, ap_body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/agent/tasks/{task_id}/ask-approval"),
        Some(&agent_a.api_key),
        Some(json!({
            "summary": "Publish v0.1.0 release notes",
            "action_type": "publish"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let waiting: Task = parse_json(&ap_body);
    assert_eq!(waiting.status, TaskStatus::WaitingApproval);

    let pushes = h.notifier.recorded().await;
    assert!(
        pushes
            .iter()
            .any(|(uid, ev)| uid == "demo-user-a" && ev.event_type == "task_waiting_approval"),
        "expected approval push notification, got {pushes:?}"
    );

    // Human approves via /decide -> task returns to Queued.
    let (status, dec_body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/tasks/{task_id}/decide"),
        Some(&h.allowed_token),
        Some(json!({ "approved": true, "comment": "Ship it" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resumed: Task = parse_json(&dec_body);
    assert_eq!(resumed.status, TaskStatus::Queued);

    // Re-claim and complete with ?post_to_thread=true.
    let (status, _) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/agent/tasks/{task_id}/claim"),
        Some(&agent_a.api_key),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, done_body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/v1/agent/tasks/{task_id}/complete?post_to_thread=true"),
        Some(&agent_a.api_key),
        Some(json!({
            "result_summary": "Release notes published.",
            "artifact_ids": []
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let done: Task = parse_json(&done_body);
    assert_eq!(done.status, TaskStatus::Completed);

    // Thread should now contain the posted agent summary message.
    let (status, msgs_body) = send_json(
        &h.app,
        Method::GET,
        &format!("/api/v1/threads/{}/messages", thread.id),
        Some(&h.allowed_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let msgs: Vec<Message> = parse_json(&msgs_body);
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1].content, "Release notes published.");

    // Memories: write shared + agent-scoped, query via RawMemoryQuery.
    let (status, mem_body) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/memories",
        Some(&agent_a.api_key),
        Some(json!({
            "scope": "shared",
            "title": "Release Checklist",
            "summary": "Always verify WASM bundle",
            "tags": ["release", "wasm"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let mem: MemoryEntry = parse_json(&mem_body);
    assert_eq!(mem.scope, MemoryScope::Shared);

    let (status, list_mem_body) = send_json(
        &h.app,
        Method::GET,
        "/api/v1/memories?scope=shared&q=WASM",
        Some(&h.allowed_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mems: Vec<MemoryEntry> = parse_json(&list_mem_body);
    assert_eq!(mems.len(), 1);
    assert_eq!(mems[0].id, mem.id);

    let (status, _) = send_json(
        &h.app,
        Method::DELETE,
        &format!("/api/v1/memories/{}", mem.id),
        Some(&h.allowed_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// Runs every API call that sends a push, on a thread that also has a participant
/// who is not on the allowlist. Returns the sorted recipients of each event type.
async fn push_recipients(h: &TestHarness) -> BTreeMap<String, Vec<String>> {
    let agent = new_agent(h, "Notify Worker").await;
    let (status, body) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/threads",
        Some(&h.allowed_token),
        Some(json!({ "title": "Recipients", "participants": ["demo-removed"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let thread: Thread = parse_json(&body);
    assert!(thread.participants.contains(&"demo-removed".to_owned()));

    let agent_post = |path: String, body: Value| async move {
        let (status, _) = send_json(
            &h.app,
            Method::POST,
            &path,
            Some(&agent.api_key),
            Some(body),
        )
        .await;
        assert!(status.is_success(), "{path}: {status}");
    };
    h.notifier.clear().await;

    for outcome in ["complete", "fail"] {
        let (status, body) = send_json(
            &h.app,
            Method::POST,
            "/api/v1/tasks",
            Some(&h.allowed_token),
            Some(json!({ "thread_id": thread.id, "title": outcome })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let task: Task = parse_json(&body);
        let base = format!("/api/v1/agent/tasks/{}", task.id);
        agent_post.clone()(format!("{base}/claim"), json!({})).await;
        if outcome == "complete" {
            agent_post.clone()(
                format!("{base}/ask-approval"),
                json!({ "summary": "s", "action_type": "publish" }),
            )
            .await;
            let (status, _) = send_json(
                &h.app,
                Method::POST,
                &format!("/api/v1/tasks/{}/decide", task.id),
                Some(&h.allowed_token),
                Some(json!({ "approved": true })),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            agent_post.clone()(format!("{base}/claim"), json!({})).await;
            agent_post.clone()(
                format!("{base}/complete?post_to_thread=true"),
                json!({ "result_summary": "done", "artifact_ids": [] }),
            )
            .await;
        } else {
            agent_post.clone()(format!("{base}/fail"), json!({ "error_msg": "boom" })).await;
        }
    }
    agent_post.clone()(
        format!("/api/v1/agent/threads/{}/messages", thread.id),
        json!({ "content": "hello" }),
    )
    .await;

    let mut by_event: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (uid, event) in h.notifier.recorded().await {
        by_event.entry(event.event_type).or_default().push(uid);
    }
    by_event.values_mut().for_each(|uids| uids.sort());
    by_event
}

fn every_event_to(uids: &[&str]) -> BTreeMap<String, Vec<String>> {
    [
        "agent_message",
        "task_completed",
        "task_failed",
        "task_waiting_approval",
    ]
    .into_iter()
    .map(|event| {
        let uids = uids.iter().map(|uid| (*uid).to_owned()).collect();
        (event.to_owned(), uids)
    })
    .collect()
}

fn harness_without_allowlist(auth_emulator_host: Option<String>) -> TestHarness {
    let data_dir = std::env::temp_dir().join(format!("ember-api-test-{}", Uuid::new_v4()));
    build_harness_allowing(
        "demo-ember",
        Arc::new(InMemoryRepository::new()),
        Arc::new(LocalArtifactStore::new(&data_dir)),
        data_dir,
        Vec::new(),
        auth_emulator_host,
    )
}

#[tokio::test]
async fn push_goes_only_to_allowlisted_users() {
    let h = build_harness();
    assert_eq!(
        push_recipients(&h).await,
        every_event_to(&["demo-user-a", "demo-user-b"])
    );
}

#[tokio::test]
async fn emulator_without_an_allowlist_pushes_to_all_participants() {
    let h = harness_without_allowlist(Some("127.0.0.1:9099".to_owned()));
    assert_eq!(
        push_recipients(&h).await,
        every_event_to(&["demo-removed", "demo-user-a"])
    );
}

#[tokio::test]
async fn without_an_allowlist_outside_the_emulator_nobody_gets_push() {
    let h = harness_without_allowlist(None);
    assert_eq!(push_recipients(&h).await, BTreeMap::new());
}

#[tokio::test]
async fn users_off_the_allowlist_cannot_register_or_delete_devices() {
    let h = build_harness();
    for (method, uri, body) in [
        (
            Method::POST,
            "/api/v1/devices",
            Some(json!({ "fcm_token": "t", "platform": "web_pwa" })),
        ),
        (Method::DELETE, "/api/v1/devices/any", None),
    ] {
        let (status, _) = send_json(&h.app, method, uri, Some(&h.disallowed_token), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
}

async fn upload(h: &TestHarness, filename: &str, content_type: &str, body: &[u8]) -> ArtifactMeta {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/artifacts")
        .header(AUTHORIZATION, format!("Bearer {}", h.allowed_token))
        .header(
            "x-filename",
            HeaderValue::from_bytes(filename.as_bytes()).expect("filename header"),
        )
        .header(CONTENT_TYPE, content_type)
        .body(Body::from(body.to_vec()))
        .expect("upload request");
    let resp = h.app.clone().oneshot(req).await.expect("upload");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    parse_json(&bytes)
}

/// Downloads with the `Authorization` header, asserting the response is an inert
/// attachment with the expected bytes. Returns `Content-Disposition`.
async fn assert_safe_download(h: &TestHarness, id: &str, expected: &[u8]) -> String {
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/artifacts/{id}"))
        .header(AUTHORIZATION, format!("Bearer {}", h.allowed_token))
        .body(Body::empty())
        .expect("download request");
    let resp = h.app.clone().oneshot(req).await.expect("download");
    assert_eq!(resp.status(), StatusCode::OK);
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(header("content-type"), "application/octet-stream");
    assert_eq!(header("x-content-type-options"), "nosniff");
    assert_eq!(
        header("content-security-policy"),
        "default-src 'none'; sandbox"
    );
    let disposition = header("content-disposition");
    assert!(disposition.starts_with("attachment; "), "{disposition}");
    let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(&body[..], expected);
    disposition
}

#[tokio::test]
async fn artifact_downloads_are_never_renderable_documents() {
    let h = build_harness();
    let cases: [(&str, &str, &[u8]); 7] = [
        ("a.html", "text/html", b"<script>alert(1)</script>"),
        ("b.html", "TEXT/HTML; charset=UTF-8", b"<b>hi</b>"),
        (
            "c.svg",
            "image/svg+xml",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\"/>",
        ),
        ("d.xhtml", "Application/XHTML+XML", b"<html/>"),
        ("e.txt", "text/plain; charset=utf-8", b"plain text"),
        (
            "f.bin",
            "application/octet-stream",
            &[0, 159, 146, 150, 255],
        ),
        ("g.pdf", "application/pdf", b"%PDF-1.7"),
    ];
    for (name, content_type, body) in cases {
        let meta = upload(&h, name, content_type, body).await;
        let disposition = assert_safe_download(&h, &meta.id, body).await;
        assert_eq!(
            disposition,
            format!("attachment; filename=\"{name}\"; filename*=UTF-8''{name}")
        );
    }
}

#[tokio::test]
async fn artifact_download_filenames_are_escaped() {
    let h = build_harness();

    let meta = upload(&h, "季度 報告.txt", "text/plain", b"q4").await;
    assert_eq!(meta.filename, "季度 報告.txt");
    assert_eq!(
        assert_safe_download(&h, &meta.id, b"q4").await,
        "attachment; filename=\"__ __.txt\"; \
         filename*=UTF-8''%E5%AD%A3%E5%BA%A6%20%E5%A0%B1%E5%91%8A.txt"
    );

    // Quotes, backslashes and newlines can only be stored below the HTTP layer.
    let store = LocalArtifactStore::new(&h.data_dir);
    let meta = store
        .put(
            "a\"b\\c\r\nd;e.txt",
            "text/html\r\nx: y",
            b"x",
            "test",
            "default",
        )
        .await
        .expect("put artifact");
    assert_eq!(
        assert_safe_download(&h, &meta.id, b"x").await,
        "attachment; filename=\"a_b_cd;e.txt\"; filename*=UTF-8''a%22b%5Ccd%3Be.txt"
    );

    let meta = store
        .put("\r\n", "text/plain", b"y", "test", "default")
        .await
        .expect("put artifact");
    assert_eq!(
        assert_safe_download(&h, &meta.id, b"y").await,
        "attachment; filename=\"artifact.bin\"; filename*=UTF-8''artifact.bin"
    );
}

#[tokio::test]
async fn artifact_download_rejects_missing_or_disallowed_callers() {
    let h = build_harness();
    let meta = upload(&h, "a.txt", "text/plain", b"a").await;
    let uri = format!("/api/v1/artifacts/{}", meta.id);

    let (status, _) = send_json(&h.app, Method::GET, &uri, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let token = Some(h.disallowed_token.as_str());
    let (status, _) = send_json(&h.app, Method::GET, &uri, token, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn artifact_download_ignores_query_string_credentials() {
    let h = build_harness();
    let meta = upload(&h, "a.txt", "text/plain", b"a").await;
    let (_, body) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/agents",
        Some(&h.allowed_token),
        Some(json!({ "name": "Downloader" })),
    )
    .await;
    let agent: CreateAgentResponse = parse_json(&body);

    for path in ["/api/v1/artifacts", "/api/artifacts"] {
        for token in [&h.allowed_token, &h.disallowed_token, &agent.api_key] {
            let uri = format!("{path}/{}?token={token}", meta.id);
            let (status, _) = send_json(&h.app, Method::GET, &uri, None, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        }
        // The header still works, with or without a stray query string.
        for uri in [
            format!("{path}/{}", meta.id),
            format!("{path}/{}?token=ignored", meta.id),
        ] {
            let (status, body) =
                send_json(&h.app, Method::GET, &uri, Some(&agent.api_key), None).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, b"a");
        }
    }
}

// -----------------------------------------------------------------------------
// Memory access rules, run against both repositories.
//
// The Firestore variants are ignored by default. Run them with the emulator:
// `FIRESTORE_EMULATOR_HOST=127.0.0.1:8080 cargo test -p ember-api -- --ignored`
// -----------------------------------------------------------------------------

/// The database the Firestore tests run against.
fn test_database() -> String {
    std::env::var("EMBER_FIRESTORE_DATABASE").unwrap_or_else(|_| "(default)".to_owned())
}

/// A Firestore-backed harness in its own emulator project, so tests do not share data.
async fn firestore_harness() -> (TestHarness, FirestoreRepository) {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let project_id = format!("demo-mem-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let repo = FirestoreRepository::connect(project_id.clone(), &test_database(), Some(&host))
        .await
        .expect("connect to the Firestore emulator");
    (
        build_harness_with(&project_id, Arc::new(repo.clone())),
        repo,
    )
}

async fn new_agent(h: &TestHarness, name: &str) -> CreateAgentResponse {
    let (status, body) = send_json(
        &h.app,
        Method::POST,
        "/api/v1/agents",
        Some(&h.allowed_token),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    parse_json(&body)
}

fn own_scope(agent: &CreateAgentResponse) -> Value {
    json!({ "agent": agent.agent.id })
}

async fn put(
    h: &TestHarness,
    bearer: &str,
    id: Option<&str>,
    scope: Value,
    title: &str,
) -> (StatusCode, Vec<u8>) {
    let body = json!({ "id": id, "scope": scope, "title": title, "summary": "s" });
    send_json(
        &h.app,
        Method::POST,
        "/api/v1/memories",
        Some(bearer),
        Some(body),
    )
    .await
}

async fn put_ok(
    h: &TestHarness,
    bearer: &str,
    id: Option<&str>,
    scope: Value,
    title: &str,
) -> MemoryEntry {
    let (status, body) = put(h, bearer, id, scope, title).await;
    assert_eq!(status, StatusCode::CREATED, "put {title}");
    parse_json(&body)
}

async fn delete(h: &TestHarness, bearer: &str, id: &str) -> (StatusCode, Vec<u8>) {
    let uri = format!("/api/v1/memories/{id}");
    send_json(&h.app, Method::DELETE, &uri, Some(bearer), None).await
}

/// Titles of the listed entries, sorted.
async fn titles(h: &TestHarness, bearer: &str, query: &str) -> Vec<String> {
    let uri = format!("/api/v1/memories{query}");
    let (status, body) = send_json(&h.app, Method::GET, &uri, Some(bearer), None).await;
    assert_eq!(status, StatusCode::OK, "list {query}");
    let entries: Vec<MemoryEntry> = parse_json(&body);
    let mut titles: Vec<String> = entries.into_iter().map(|e| e.title).collect();
    titles.sort();
    titles
}

async fn memory_visibility(h: TestHarness) {
    let a = new_agent(&h, "Alpha").await;
    let b = new_agent(&h, "Beta").await;
    let (ka, kb, human) = (&a.api_key, &b.api_key, &h.allowed_token);
    put_ok(&h, ka, None, json!("shared"), "shared-a").await;
    put_ok(&h, human, None, json!("shared"), "shared-human").await;
    put_ok(&h, ka, None, own_scope(&a), "own-a").await;
    put_ok(&h, kb, None, own_scope(&b), "own-b").await;

    assert_eq!(
        titles(&h, ka, "").await,
        ["own-a", "shared-a", "shared-human"]
    );
    let mine = format!("?scope=agent:{}", a.agent.id);
    assert_eq!(titles(&h, ka, &mine).await, ["own-a"]);
    let theirs = format!("?scope=agent:{}", b.agent.id);
    assert!(titles(&h, ka, &theirs).await.is_empty());
    assert!(titles(&h, ka, "?scope=agent:nobody").await.is_empty());
    assert!(titles(&h, ka, "?q=own-b").await.is_empty());
    assert_eq!(
        titles(&h, ka, "?scope=shared").await,
        ["shared-a", "shared-human"]
    );

    assert_eq!(
        titles(&h, human, "").await,
        ["own-a", "own-b", "shared-a", "shared-human"]
    );
    assert_eq!(titles(&h, human, &theirs).await, ["own-b"]);
}

async fn memory_limit_applies_after_filtering(h: TestHarness) {
    let a = new_agent(&h, "Alpha").await;
    let b = new_agent(&h, "Beta").await;
    put_ok(&h, &a.api_key, None, own_scope(&a), "own-a").await;
    for title in ["b1", "b2", "b3"] {
        put_ok(&h, &b.api_key, None, own_scope(&b), title).await;
    }
    assert_eq!(titles(&h, &a.api_key, "?limit=1").await, ["own-a"]);
}

async fn memory_agent_write_rules(h: TestHarness) {
    let a = new_agent(&h, "Alpha").await;
    let b = new_agent(&h, "Beta").await;
    let (ka, kb, human) = (&a.api_key, &b.api_key, &h.allowed_token);

    // Own entries: create, update, delete.
    let own = put_ok(&h, ka, None, own_scope(&a), "own-a").await;
    let updated = put_ok(&h, ka, Some(&own.id), own_scope(&a), "own-a2").await;
    assert_eq!(updated.created_by, a.agent.id);
    assert_eq!(updated.created_at, own.created_at);
    let shared = put_ok(&h, ka, None, json!("shared"), "shared-a").await;
    put_ok(&h, ka, Some(&shared.id), json!("shared"), "shared-a2").await;

    // Never into another agent's scope, whether or not the id exists.
    for id in [None, Some(own.id.as_str()), Some("unused-id")] {
        let (status, _) = put(&h, kb, id, own_scope(&a), "intrude").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{id:?}");
    }
    let (status, _) = put(&h, ka, Some(&own.id), own_scope(&b), "give-away").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Someone else's private entry cannot be taken over by changing its scope,
    // and the answer does not describe it.
    for scope in [own_scope(&b), json!("shared")] {
        let (status, body) = put(&h, kb, Some(&own.id), scope, "takeover").await;
        assert_eq!(status, StatusCode::CONFLICT);
        let text = String::from_utf8_lossy(&body);
        assert!(
            !text.contains(&a.agent.id) && !text.contains("own-a"),
            "{text}"
        );
    }
    // Deleting it looks exactly like deleting an id that does not exist.
    let (status, hidden) = delete(&h, kb, &own.id).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, missing) = delete(&h, kb, "unused-id").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        String::from_utf8_lossy(&hidden).replace(&own.id, "ID"),
        String::from_utf8_lossy(&missing).replace("unused-id", "ID")
    );

    // Shared entries of others are readable but not writable.
    let by_human = put_ok(&h, human, None, json!("shared"), "shared-human").await;
    for (key, scope, id) in [
        (kb, json!("shared"), &shared.id),
        (kb, own_scope(&b), &shared.id),
        (ka, json!("shared"), &by_human.id),
        (ka, own_scope(&a), &by_human.id),
    ] {
        let (status, _) = put(&h, key, Some(id), scope, "hijack").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    for (key, id) in [(kb, &shared.id), (ka, &by_human.id)] {
        let (status, _) = delete(&h, key, id).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        titles(&h, human, "").await,
        ["own-a2", "shared-a2", "shared-human"]
    );

    // An entry in the agent's own scope is theirs, even if a human wrote it.
    let note = put_ok(&h, human, None, own_scope(&a), "note").await;
    put_ok(&h, ka, Some(&note.id), own_scope(&a), "note2").await;
    assert_eq!(delete(&h, ka, &note.id).await.0, StatusCode::NO_CONTENT);

    // The creator may move an entry between their own scope and shared.
    put_ok(&h, ka, Some(&shared.id), own_scope(&a), "now-private").await;
    put_ok(&h, ka, Some(&shared.id), json!("shared"), "shared-again").await;
    for id in [&own.id, &shared.id] {
        assert_eq!(delete(&h, ka, id).await.0, StatusCode::NO_CONTENT);
    }
    assert_eq!(titles(&h, human, "").await, ["shared-human"]);
}

/// Query strings are percent-encoded on the wire: a bad scope is a 400, never a crash.
#[tokio::test]
async fn memory_scope_query_checks_input_without_panicking() {
    let h = build_harness();
    let human = h.allowed_token.clone();

    // "abcd" then a three-byte character: the byte-based prefix check used to panic here.
    let uri = "/api/v1/memories?scope=abcd%E4%B8%AD";
    let (status, body) = send_json(&h.app, Method::GET, uri, Some(&human), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(parse_json::<Value>(&body)["code"], "INVALID_INPUT");

    // Valid non-ASCII agent ids and mixed case still work.
    let uri = "/api/v1/memories?scope=AGENT%3A%E4%B8%AD%E6%96%87";
    let (status, _) = send_json(&h.app, Method::GET, uri, Some(&human), None).await;
    assert_eq!(status, StatusCode::OK);
}

async fn memory_human_access(h: TestHarness) {
    let a = new_agent(&h, "Alpha").await;
    let human = &h.allowed_token;
    let own = put_ok(&h, &a.api_key, None, own_scope(&a), "own-a").await;
    let shared = put_ok(&h, &a.api_key, None, json!("shared"), "shared-a").await;
    assert_eq!(titles(&h, human, "").await, ["own-a", "shared-a"]);

    // Creating and updating work as before.
    let edited = put_ok(&h, human, Some(&own.id), own_scope(&a), "edited").await;
    assert_eq!(edited.created_by, a.agent.id);
    put_ok(&h, human, Some("chosen-id"), json!("shared"), "new").await;

    for id in [own.id.as_str(), shared.id.as_str(), "chosen-id"] {
        assert_eq!(delete(&h, human, id).await.0, StatusCode::NO_CONTENT);
    }
    assert_eq!(
        delete(&h, human, "chosen-id").await.0,
        StatusCode::NOT_FOUND
    );
    assert!(titles(&h, human, "").await.is_empty());
}

async fn memory_same_id_race(h: TestHarness) {
    let a = new_agent(&h, "Alpha").await;
    let b = new_agent(&h, "Beta").await;
    for round in 0..20 {
        let shared = round % 2 == 1;
        let id = format!("race-{round}");
        let request = |agent: &CreateAgentResponse| {
            let scope = if shared {
                json!("shared")
            } else {
                own_scope(agent)
            };
            let body = json!({ "id": id, "scope": scope, "title": agent.agent.id, "summary": "s" });
            let (app, key) = (h.app.clone(), agent.api_key.clone());
            tokio::spawn(async move {
                send_json(
                    &app,
                    Method::POST,
                    "/api/v1/memories",
                    Some(&key),
                    Some(body),
                )
                .await
                .0
            })
        };
        let (first, second) = (request(&a), request(&b));
        let (first, second) = (first.await.unwrap(), second.await.unwrap());

        let lost = if shared {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::CONFLICT
        };
        let winner = match (first, second) {
            (StatusCode::CREATED, other) if other == lost => &a,
            (other, StatusCode::CREATED) if other == lost => &b,
            outcome => panic!("round {round}: {outcome:?}"),
        };
        let uri = "/api/v1/memories";
        let (_, body) = send_json(&h.app, Method::GET, uri, Some(&h.allowed_token), None).await;
        let entries: Vec<MemoryEntry> = parse_json(&body);
        let stored = entries.iter().find(|e| e.id == id).expect("stored entry");
        assert_eq!(stored.created_by, winner.agent.id);
        assert_eq!(stored.title, winner.agent.id);
    }
}

async fn memory_revoked_agent(h: TestHarness) {
    let a = new_agent(&h, "Alpha").await;
    let own = put_ok(&h, &a.api_key, None, own_scope(&a), "own-a").await;
    let uri = format!("/api/v1/agents/{}/revoke", a.agent.id);
    let (status, _) = send_json(&h.app, Method::POST, &uri, Some(&h.allowed_token), None).await;
    assert_eq!(status, StatusCode::OK);

    let key = &a.api_key;
    let (status, _) = send_json(&h.app, Method::GET, "/api/v1/memories", Some(key), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = put(&h, key, Some(&own.id), own_scope(&a), "late").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(delete(&h, key, &own.id).await.0, StatusCode::UNAUTHORIZED);
}

macro_rules! on_both_repositories {
    ($($scenario:ident),+ $(,)?) => {
        mod in_memory {
            $(
                #[tokio::test(flavor = "multi_thread")]
                async fn $scenario() {
                    super::$scenario(super::build_harness()).await;
                }
            )+
        }

        mod firestore {
            $(
                #[tokio::test(flavor = "multi_thread")]
                #[ignore = "needs the Firestore emulator"]
                async fn $scenario() {
                    let (harness, _repo) = super::firestore_harness().await;
                    super::$scenario(harness).await;
                }
            )+
        }
    };
}

on_both_repositories!(
    memory_visibility,
    memory_limit_applies_after_filtering,
    memory_agent_write_rules,
    memory_human_access,
    memory_same_id_race,
    memory_revoked_agent,
);

/// A stored document that cannot be read is not "new": nothing may overwrite it.
/// Only Firestore can fail this way; the in-memory repository has no read errors.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn firestore_unreadable_memory_is_never_overwritten_or_deleted() {
    let (h, repo) = firestore_harness().await;
    let a = new_agent(&h, "Alpha").await;
    repo.db()
        .fluent()
        .update()
        .in_col("memories")
        .document_id("broken")
        .object(&json!({ "title": 1 }))
        .execute::<Value>()
        .await
        .expect("write broken document");

    for key in [&a.api_key, &h.allowed_token] {
        let (status, _) = put(&h, key, Some("broken"), json!("shared"), "overwrite").await;
        assert!(!status.is_success(), "put: {status}");
        let (status, _) = delete(&h, key, "broken").await;
        assert!(!status.is_success(), "delete: {status}");
    }

    let stored = repo
        .db()
        .fluent()
        .select()
        .by_id_in("memories")
        .obj::<Value>()
        .one("broken")
        .await
        .expect("read broken document")
        .expect("document still there");
    assert_eq!(stored["title"], 1);
}

/// A transaction that fails while reading must release its lock: repairing the
/// document afterwards may not wait for the lock to expire.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn firestore_failed_memory_write_releases_its_lock() {
    let (h, repo) = firestore_harness().await;
    let write_title = async |title: Value| {
        repo.db()
            .fluent()
            .update()
            .in_col("memories")
            .document_id("broken")
            .object(&json!({ "title": title }))
            .execute::<Value>()
            .await
            .expect("write document");
    };
    write_title(json!(1)).await;

    let (status, _) = put(&h, &h.allowed_token, Some("broken"), json!("shared"), "x").await;
    assert!(!status.is_success(), "put: {status}");
    let (status, _) = delete(&h, &h.allowed_token, "broken").await;
    assert!(!status.is_success(), "delete: {status}");

    let repair = write_title(json!(2));
    tokio::time::timeout(std::time::Duration::from_secs(5), repair)
        .await
        .expect("the document is still locked");
}

// -----------------------------------------------------------------------------
// Agent updates, errors and agent messages. See `docs/design/agent-updates.md`.
// -----------------------------------------------------------------------------

async fn memory_backed() -> (TestHarness, Arc<dyn Repository>) {
    let repo: Arc<dyn Repository> = Arc::new(InMemoryRepository::new());
    (build_harness_with("demo-ember", Arc::clone(&repo)), repo)
}

async fn firestore_backed() -> (TestHarness, Arc<dyn Repository>) {
    let (h, repo) = firestore_harness().await;
    (h, Arc::new(repo))
}

async fn human_post(h: &TestHarness, uri: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    send_json(&h.app, Method::POST, uri, Some(&h.allowed_token), body).await
}

fn error_message(body: &[u8]) -> String {
    parse_json::<Value>(body)["message"]
        .as_str()
        .expect("error message")
        .to_owned()
}

fn stored_agent(id: &str, revoked: bool) -> (AgentProfile, AgentSecret) {
    let now = Utc::now();
    let revoked_at = revoked.then_some(now);
    let profile = AgentProfile {
        id: id.to_owned(),
        project_id: "default".to_owned(),
        name: id.to_owned(),
        slug: id.to_owned(),
        description: String::new(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        key_prefix: "emb_0000".to_owned(),
        last_polled_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
    };
    let secret = AgentSecret {
        agent_id: id.to_owned(),
        key_hash: format!("hash-{id}"),
        key_prefix: "emb_0000".to_owned(),
        created_at: now,
        revoked_at,
    };
    (profile, secret)
}

async fn rotate_refuses_a_revoked_secret(h: TestHarness, repo: Arc<dyn Repository>) {
    let (profile, secret) = stored_agent("half-revoked", true);
    repo.create_agent(profile, secret).await.expect("create");
    let (status, _) = human_post(&h, "/api/v1/agents/half-revoked/rotate-key", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

async fn create_never_replaces_an_agent(_h: TestHarness, repo: Arc<dyn Repository>) {
    let (profile, secret) = stored_agent("taken", false);
    repo.create_agent(profile.clone(), secret.clone())
        .await
        .expect("create");
    repo.revoke_agent("taken", Utc::now())
        .await
        .expect("revoke");

    let mut again = profile;
    again.slug = "taken-again".to_owned();
    let result = repo.create_agent(again, secret).await;
    assert!(
        matches!(result, Err(DomainError::Conflict(_))),
        "{result:?}"
    );
    let stored = repo.get_agent("taken").await.expect("get");
    assert_eq!(stored.status, AgentStatus::Revoked);
}

async fn poll_keeps_a_concurrent_revoke(_h: TestHarness, repo: Arc<dyn Repository>) {
    for round in 0..15_u64 {
        let id = format!("polled-{round}");
        let (profile, secret) = stored_agent(&id, false);
        repo.create_agent(profile, secret).await.expect("create");

        let pollers: Vec<_> = (0..3)
            .map(|_| {
                let (repo, id) = (Arc::clone(&repo), id.clone());
                tokio::spawn(async move {
                    for _ in 0..8 {
                        // A poll may lose to the revoke; only the stored state matters.
                        let _ = repo.touch_agent_poll(&id, Utc::now()).await;
                    }
                })
            })
            .collect();
        tokio::time::sleep(std::time::Duration::from_millis(round * 2)).await;
        repo.revoke_agent(&id, Utc::now()).await.expect("revoke");
        for poller in pollers {
            poller.await.expect("poller");
        }

        let stored = repo.get_agent(&id).await.expect("get");
        assert_eq!(stored.status, AgentStatus::Revoked, "round {round}");
        assert!(stored.revoked_at.is_some(), "round {round}");
    }
}

async fn rotate_cannot_outlive_a_concurrent_revoke(h: TestHarness, _repo: Arc<dyn Repository>) {
    for round in 0..15 {
        let agent = new_agent(&h, &format!("Rotating {round}")).await;
        let call = |action: &str| {
            let uri = format!("/api/v1/agents/{}/{action}", agent.agent.id);
            let (app, token) = (h.app.clone(), h.allowed_token.clone());
            tokio::spawn(
                async move { send_json(&app, Method::POST, &uri, Some(&token), None).await },
            )
        };
        let (rotate, revoke) = (call("rotate-key"), call("revoke"));
        let (rotate, revoke) = (rotate.await.unwrap(), revoke.await.unwrap());

        assert_eq!(revoke.0, StatusCode::OK, "round {round}");
        let mut keys = vec![agent.api_key.clone()];
        if rotate.0 == StatusCode::OK {
            keys.push(parse_json::<RotateKeyResponse>(&rotate.1).api_key);
        } else {
            assert_eq!(rotate.0, StatusCode::CONFLICT, "round {round}");
        }
        for key in keys {
            let (status, _) =
                send_json(&h.app, Method::GET, "/api/v1/agent/me", Some(&key), None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "round {round}");
        }
    }
}

async fn thread_id(h: &TestHarness) -> String {
    let (status, body) = human_post(h, "/api/v1/threads", Some(json!({ "title": "T" }))).await;
    assert_eq!(status, StatusCode::CREATED);
    parse_json::<Thread>(&body).id
}

async fn task_id(h: &TestHarness, thread: &str, assigned: Option<&str>) -> String {
    let body = json!({ "thread_id": thread, "title": "T", "assigned_agent_id": assigned });
    let (status, body) = human_post(h, "/api/v1/tasks", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
    parse_json::<Task>(&body).id
}

async fn claim_refusal_does_not_name_the_other_agent(h: TestHarness, _r: Arc<dyn Repository>) {
    let owner = new_agent(&h, "Owner").await;
    let other = new_agent(&h, "Other").await;
    let thread = thread_id(&h).await;
    let task = task_id(&h, &thread, Some(&owner.agent.id)).await;

    let uri = format!("/api/v1/agent/tasks/{task}/claim");
    let (status, body) = send_json(&h.app, Method::POST, &uri, Some(&other.api_key), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let message = error_message(&body);
    assert!(!message.contains(&owner.agent.id), "{message}");
}

async fn agent_say(
    h: &TestHarness,
    agent: &CreateAgentResponse,
    thread: &str,
    extra: Value,
) -> (StatusCode, Vec<u8>) {
    let mut body = json!({ "content": "hello" });
    for (key, value) in extra.as_object().expect("object") {
        body[key] = value.clone();
    }
    let uri = format!("/api/v1/agent/threads/{thread}/messages");
    send_json(&h.app, Method::POST, &uri, Some(&agent.api_key), Some(body)).await
}

async fn agent_message_task_must_fit(h: TestHarness, _r: Arc<dyn Repository>) {
    let me = new_agent(&h, "Speaker").await;
    let other = new_agent(&h, "Bystander").await;
    let thread = thread_id(&h).await;
    let elsewhere = thread_id(&h).await;

    let foreign = task_id(&h, &elsewhere, None).await;
    for id in [foreign.as_str(), "no-such-task"] {
        let (status, _) = agent_say(&h, &me, &thread, json!({ "task_id": id })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{id}");
    }

    let theirs = task_id(&h, &thread, Some(&other.agent.id)).await;
    let (status, body) = agent_say(&h, &me, &thread, json!({ "task_id": theirs })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!error_message(&body).contains(&other.agent.id));

    // Claimed by someone else, though never assigned.
    let claimed = task_id(&h, &thread, None).await;
    let uri = format!("/api/v1/agent/tasks/{claimed}/claim");
    let (status, _) = send_json(&h.app, Method::POST, &uri, Some(&other.api_key), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = agent_say(&h, &me, &thread, json!({ "task_id": claimed })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    for id in [
        task_id(&h, &thread, None).await,
        task_id(&h, &thread, Some(&me.agent.id)).await,
    ] {
        let (status, _) = agent_say(&h, &me, &thread, json!({ "task_id": id })).await;
        assert_eq!(status, StatusCode::CREATED);
    }
}

async fn agent_message_attachments_are_stored_artifacts(h: TestHarness, _r: Arc<dyn Repository>) {
    let me = new_agent(&h, "Attacher").await;
    let thread = thread_id(&h).await;
    let claimed = |id: &str| {
        json!({ "attachments": [{
            "artifact_id": id, "filename": "other.pdf", "content_type": "application/pdf",
            "size_bytes": 1, "gcs_uri": "gs://elsewhere/object",
        }] })
    };

    for (id, expected) in [
        ("no-such-artifact", StatusCode::BAD_REQUEST),
        ("../agents", StatusCode::BAD_REQUEST),
    ] {
        let (status, _) = agent_say(&h, &me, &thread, claimed(id)).await;
        assert_eq!(status, expected, "{id}");
    }

    let meta = upload(&h, "real.txt", "text/plain", b"real").await;
    let (status, body) = agent_say(&h, &me, &thread, claimed(&meta.id)).await;
    assert_eq!(status, StatusCode::CREATED);
    let attachment = parse_json::<Message>(&body).attachments.remove(0);
    assert_eq!(attachment.artifact_id, meta.id);
    assert_eq!(attachment.filename, "real.txt");
    assert_eq!(attachment.content_type, "text/plain");
    assert_eq!(attachment.size_bytes, 4);
    assert_eq!(attachment.gcs_uri, None);
}

macro_rules! on_both_repositories {
    ($($scenario:ident),+ $(,)?) => {
        mod agent_updates_in_memory {
            $(
                #[tokio::test(flavor = "multi_thread")]
                async fn $scenario() {
                    let (h, repo) = super::memory_backed().await;
                    super::$scenario(h, repo).await;
                }
            )+
        }
        mod agent_updates_on_firestore {
            $(
                #[tokio::test(flavor = "multi_thread")]
                #[ignore = "needs the Firestore emulator"]
                async fn $scenario() {
                    let (h, repo) = super::firestore_backed().await;
                    super::$scenario(h, repo).await;
                }
            )+
        }
    };
}

on_both_repositories!(
    rotate_refuses_a_revoked_secret,
    create_never_replaces_an_agent,
    poll_keeps_a_concurrent_revoke,
    rotate_cannot_outlive_a_concurrent_revoke,
    claim_refusal_does_not_name_the_other_agent,
    agent_message_task_must_fit,
    agent_message_attachments_are_stored_artifacts,
);

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn firestore_poll_does_not_recreate_a_deleted_agent() {
    let (_h, repo) = firestore_harness().await;
    let (profile, secret) = stored_agent("gone", false);
    repo.create_agent(profile, secret).await.expect("create");
    repo.db()
        .fluent()
        .delete()
        .from("agents")
        .document_id("gone")
        .execute()
        .await
        .expect("delete");

    let result = repo.touch_agent_poll("gone", Utc::now()).await;
    assert!(
        matches!(result, Err(DomainError::NotFound(_))),
        "{result:?}"
    );
    let result = repo.get_agent("gone").await;
    assert!(
        matches!(result, Err(DomainError::NotFound(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn server_errors_do_not_describe_the_storage() {
    let h = build_harness();
    // A file where the artifact directory belongs makes every upload fail.
    std::fs::create_dir_all(&h.data_dir).expect("data dir");
    std::fs::write(h.data_dir.join("artifacts"), b"").expect("block the directory");

    let (status, body) = human_post(&h, "/api/v1/artifacts", None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(parse_json::<Value>(&body)["code"], "INTERNAL_ERROR");
    assert_eq!(error_message(&body), "internal error");
}

/// Counts the metadata reads of the store behind it.
struct CountingStore {
    inner: LocalArtifactStore,
    reads: AtomicUsize,
}

#[async_trait]
impl ArtifactStore for CountingStore {
    async fn put(
        &self,
        filename: &str,
        content_type: &str,
        bytes: &[u8],
        created_by: &str,
        project_id: &str,
    ) -> Result<ArtifactMeta, DomainError> {
        self.inner
            .put(filename, content_type, bytes, created_by, project_id)
            .await
    }

    async fn get(&self, artifact_id: &str) -> Result<(ArtifactMeta, Vec<u8>), DomainError> {
        self.inner.get(artifact_id).await
    }

    async fn meta(&self, artifact_id: &str) -> Result<ArtifactMeta, DomainError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.meta(artifact_id).await
    }

    async fn signed_download_url(&self, artifact_id: &str) -> Result<Option<String>, DomainError> {
        self.inner.signed_download_url(artifact_id).await
    }
}

#[tokio::test]
async fn agent_attachments_are_limited_and_read_once() {
    let data_dir = std::env::temp_dir().join(format!("ember-api-test-{}", Uuid::new_v4()));
    let store = Arc::new(CountingStore {
        inner: LocalArtifactStore::new(&data_dir),
        reads: AtomicUsize::new(0),
    });
    let repo = Arc::new(InMemoryRepository::new());
    let h = build_harness_on("demo-ember", repo, Arc::clone(&store) as _, data_dir);
    let me = new_agent(&h, "Attacher").await;
    let thread = thread_id(&h).await;
    let meta = upload(&h, "real.txt", "text/plain", b"real").await;
    let attached = |count: usize| {
        let one = json!({
            "artifact_id": meta.id, "filename": "f", "content_type": "t", "size_bytes": 1,
        });
        json!({ "attachments": vec![one; count] })
    };

    let (status, _) = agent_say(&h, &me, &thread, attached(21)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);

    let (status, body) = agent_say(&h, &me, &thread, attached(20)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(parse_json::<Message>(&body).attachments.len(), 20);
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);
}

// -----------------------------------------------------------------------------
// Projects (P1). See `docs/design/projects.md`, section 3.1.
// -----------------------------------------------------------------------------

/// A project other than General. No endpoint creates one yet, so the tests
/// store its thread and agent directly.
const OTHER: &str = "p-atlas";

/// Reads what was stored: the raw document on Firestore, else the record.
struct Stored {
    repo: Arc<dyn Repository>,
    firestore: Option<FirestoreRepository>,
}

impl Stored {
    async fn project(&self, collection: &str, id: &str) -> String {
        if let Some(firestore) = &self.firestore {
            let doc = firestore
                .db()
                .fluent()
                .select()
                .by_id_in(collection)
                .obj::<Value>()
                .one(id)
                .await
                .expect("read")
                .expect("document");
            return doc["project_id"].as_str().expect("a project").to_owned();
        }
        match collection {
            "agents" => self.repo.get_agent(id).await.expect("agent").project_id,
            "threads" => self.repo.get_thread(id).await.expect("thread").project_id,
            "tasks" => self.repo.get_task(id).await.expect("task").project_id,
            "memories" => {
                let all = self
                    .repo
                    .query_memories(&ember_domain::MemoryActor::Human, &Default::default())
                    .await
                    .expect("memories");
                all.into_iter()
                    .find(|m| m.id == id)
                    .expect("memory")
                    .project_id
            }
            other => panic!("unknown collection {other}"),
        }
    }
}

/// The project in the stored metadata of a file.
fn file_project(h: &TestHarness, id: &str) -> String {
    let path = h.data_dir.join("artifacts").join(format!("{id}.json"));
    let meta: Value = parse_json(&std::fs::read(path).expect("metadata"));
    meta["project_id"].as_str().expect("a project").to_owned()
}

async fn other_agent(repo: &Arc<dyn Repository>) -> CreateAgentResponse {
    let (api_key, key_prefix, key_hash) = ember_domain::generate_api_key();
    let (mut profile, mut secret) = stored_agent("atlas-bot", false);
    profile.project_id = OTHER.to_owned();
    profile.key_prefix.clone_from(&key_prefix);
    secret.key_hash = key_hash;
    secret.key_prefix = key_prefix;
    let agent = repo.create_agent(profile, secret).await.expect("agent");
    CreateAgentResponse { agent, api_key }
}

async fn other_thread(repo: &Arc<dyn Repository>) -> String {
    let now = Utc::now();
    let thread = Thread {
        id: Uuid::new_v4().to_string(),
        project_id: OTHER.to_owned(),
        title: "Atlas".to_owned(),
        participants: vec!["demo-user-a".to_owned()],
        active_agent_id: None,
        status: ember_domain::ThreadStatus::Open,
        last_message_at: None,
        last_message_preview: None,
        unread_by: BTreeMap::new(),
        created_by: "demo-user-a".to_owned(),
        created_at: now,
        updated_at: now,
    };
    repo.create_thread(thread).await.expect("thread").id
}

async fn created(h: &TestHarness, bearer: &str, uri: &str, body: Value) -> Value {
    let (status, reply) = send_json(&h.app, Method::POST, uri, Some(bearer), Some(body)).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{uri}: {}",
        String::from_utf8_lossy(&reply)
    );
    parse_json(&reply)
}

fn id_of(value: &Value) -> &str {
    value["id"].as_str().expect("id")
}

/// New agents, threads, tasks and memories name their project.
async fn every_way_to_create_stores_the_project(h: TestHarness, stored: Stored) {
    let human = h.allowed_token.clone();
    let general = new_agent(&h, "General Bot").await;
    assert_eq!(stored.project("agents", &general.agent.id).await, "default");
    let atlas = other_agent(&stored.repo).await;

    let thread = created(&h, &human, "/api/v1/threads", json!({"title": "New"})).await;
    assert_eq!(thread["project_id"], "default");
    assert_eq!(stored.project("threads", id_of(&thread)).await, "default");

    // A task takes the project of its thread, whatever the client sends.
    let atlas_thread = other_thread(&stored.repo).await;
    for (thread_id, project) in [(id_of(&thread), "default"), (&atlas_thread, OTHER)] {
        let body = json!({"thread_id": thread_id, "title": "Direct", "project_id": "x"});
        let task = created(&h, &human, "/api/v1/tasks", body).await;
        assert_eq!(stored.project("tasks", id_of(&task)).await, project);

        let uri = format!("/api/v1/threads/{thread_id}/messages");
        let body = json!({"content": "go", "dispatch_task": {}});
        let message = created(&h, &human, &uri, body).await;
        let task_id = message["task_id"].as_str().expect("task");
        assert_eq!(stored.project("tasks", task_id).await, project);
    }

    let shared = |title: &str| json!({"scope": "shared", "title": title, "summary": "s"});
    let scoped = |agent: &CreateAgentResponse| json!({"scope": own_scope(agent), "title": "own", "summary": "s"});
    for (bearer, body, project) in [
        (&human, shared("by a person"), "default"),
        (&human, scoped(&atlas), OTHER),
        (&general.api_key, shared("by general"), "default"),
        (&atlas.api_key, shared("by atlas"), OTHER),
        (&atlas.api_key, scoped(&atlas), OTHER),
    ] {
        let memory = created(&h, bearer, "/api/v1/memories", body.clone()).await;
        assert_eq!(
            stored.project("memories", id_of(&memory)).await,
            project,
            "{body}"
        );

        // A change by a person keeps the project.
        let mut change = body;
        change["id"] = json!(id_of(&memory));
        created(&h, &human, "/api/v1/memories", change).await;
        assert_eq!(stored.project("memories", id_of(&memory)).await, project);
    }
}

/// New files name their project, also those made from long messages.
async fn every_new_file_stores_its_project(h: TestHarness, stored: Stored) {
    let human = h.allowed_token.clone();
    let general = new_agent(&h, "General Bot").await;
    let atlas = other_agent(&stored.repo).await;
    let atlas_thread = other_thread(&stored.repo).await;

    for (bearer, project) in [
        (&human, "default"),
        (&general.api_key, "default"),
        (&atlas.api_key, OTHER),
    ] {
        let meta = created(&h, bearer, "/api/v1/artifacts", json!({})).await;
        assert_eq!(meta["project_id"], project);
        assert_eq!(file_project(&h, id_of(&meta)), project);
    }

    let long = "x".repeat(INLINE_CONTENT_LIMIT_BYTES + 1);
    let stored_file = |message: &Value| {
        let file = &message["attachments"][0]["artifact_id"];
        file_project(&h, file.as_str().expect("an offloaded file"))
    };

    // The thread decides: the person has no project, the agent is in General.
    for (bearer, uri) in [
        (&human, format!("/api/v1/threads/{atlas_thread}/messages")),
        (
            &general.api_key,
            format!("/api/v1/agent/threads/{atlas_thread}/messages"),
        ),
    ] {
        let message = created(&h, bearer, &uri, json!({"content": long})).await;
        assert_eq!(stored_file(&message), OTHER, "{uri}");
    }

    let body = json!({"thread_id": atlas_thread, "title": "Report"});
    let task = created(&h, &human, "/api/v1/tasks", body).await;
    let task_id = id_of(&task);
    let uri = format!("/api/v1/agent/tasks/{task_id}/claim");
    let (status, _) = send_json(&h.app, Method::POST, &uri, Some(&general.api_key), None).await;
    assert_eq!(status, StatusCode::OK);
    let uri = format!("/api/v1/agent/tasks/{task_id}/complete?post_to_thread=true");
    let body = json!({"result_summary": long});
    let (status, _) = send_json(
        &h.app,
        Method::POST,
        &uri,
        Some(&general.api_key),
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let uri = format!("/api/v1/threads/{atlas_thread}/messages");
    let (_, reply) = send_json(&h.app, Method::GET, &uri, Some(&human), None).await;
    let messages: Vec<Value> = parse_json(&reply);
    let posted = messages
        .iter()
        .find(|m| m["task_id"] == task_id)
        .expect("the posted result");
    assert_eq!(stored_file(posted), OTHER);
}

macro_rules! projects_on_both_repositories {
    ($($scenario:ident),+ $(,)?) => {
        mod projects_in_memory {
            $(
                #[tokio::test(flavor = "multi_thread")]
                async fn $scenario() {
                    let (h, repo) = super::memory_backed().await;
                    let stored = super::Stored { repo, firestore: None };
                    super::$scenario(h, stored).await;
                }
            )+
        }
        mod projects_on_firestore {
            $(
                #[tokio::test(flavor = "multi_thread")]
                #[ignore = "needs the Firestore emulator"]
                async fn $scenario() {
                    let (h, firestore) = super::firestore_harness().await;
                    let stored = super::Stored {
                        repo: std::sync::Arc::new(firestore.clone()),
                        firestore: Some(firestore),
                    };
                    super::$scenario(h, stored).await;
                }
            )+
        }
    };
}

projects_on_both_repositories!(
    every_way_to_create_stores_the_project,
    every_new_file_stores_its_project,
);
