//! How requests run: a caller that leaves does not stop the work of its request,
//! and new requests for a connection wait for their turn. On the Firestore
//! emulator: `cargo test -p ember-api --test disconnect -- --ignored`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request};
use base64::Engine;
use chrono::Utc;
use ember_api::{AppState, router};
use ember_domain::{ClientIpFromRight, Enrollment, hash_api_key};
use ember_infra::{
    AgentAuth, EmberInfra, EmberRuntimeConfig, FirestoreRepository, HumanAuth, LocalArtifactStore,
    ProjectStore, RecordingNotifier, Repository,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tower::ServiceExt;
use uuid::Uuid;

const ALEX: &str = "demo-user-a";

struct Hub {
    app: Router,
    repo: FirestoreRepository,
    data_dir: PathBuf,
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

/// A hub on a database of its own.
async fn hub() -> Hub {
    hub_with(ClientIpFromRight::Off).await
}

async fn hub_with(client_ip: ClientIpFromRight) -> Hub {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("E2E_DATABASE").unwrap_or("(default)".into());
    let project = format!("demo-dc-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let repo = FirestoreRepository::connect(project.clone(), &database, Some(&host))
        .await
        .expect("connect");
    let now = Utc::now();
    repo.ensure_default_project(now).await.expect("general");
    repo.ensure_project_counter().await.expect("counter");
    repo.record_backfill(true, now).await.expect("mark");
    let data_dir = std::env::temp_dir().join(format!("ember-dc-{}", Uuid::new_v4()));
    let allowed = vec![ALEX.to_owned()];
    let config = EmberRuntimeConfig {
        project_id: "demo-ember".into(),
        region: "asia-east1".into(),
        allowed_uids: allowed.clone(),
        artifact_bucket: None,
        local_data_dir: data_dir.clone(),
        config_path: None,
        app_check_project_number: None,
        app_check_site_key: None,
        firestore_emulator_host: None,
        firestore_database: "(default)".into(),
        firebase_auth_emulator_host: Some("127.0.0.1:9099".into()),
        port: 8080,
        firebase_api_key: String::new(),
        firebase_auth_domain: String::new(),
        firebase_storage_bucket: String::new(),
        firebase_messaging_sender_id: String::new(),
        firebase_app_id: String::new(),
        vapid_key: None,
        demo_users: Vec::new(),
        use_in_memory_repo: false,
        projects_enabled: true,
        enrollment: Enrollment::On,
        client_ip_from_right: Some(client_ip),
        hand_made_agents: None,
    };
    let client_config = config.client_config();
    let infra = EmberInfra {
        config,
        repo: Arc::new(repo.clone()),
        artifacts: Arc::new(LocalArtifactStore::new(&data_dir)),
        push: Arc::new(RecordingNotifier::new()),
        human_auth: HumanAuth::new("demo-ember", &allowed, true).expect("auth"),
        agent_auth: AgentAuth::new(),
        client_config,
    };
    Hub {
        app: router(Arc::new(AppState::from_infra(infra)), None),
        repo,
        data_dir,
    }
}

fn person() -> String {
    let encode = |v: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    let now = Utc::now().timestamp();
    format!(
        "{}.{}.",
        encode(json!({"alg": "none", "typ": "JWT"})),
        encode(json!({
            "iss": "https://securetoken.google.com/demo-ember", "aud": "demo-ember",
            "sub": ALEX, "iat": now, "auth_time": now, "exp": now + 3600,
            "email": "alex@ember.local", "email_verified": true,
        }))
    )
}

fn post(path: &str, bearer: Option<&str>, body: &Value) -> Request<Body> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1{path}"))
        .header("content-type", "application/json");
    if let Some(bearer) = bearer {
        request = request.header("authorization", format!("Bearer {bearer}"));
    }
    request.body(Body::from(body.to_string())).unwrap()
}

impl Hub {
    async fn send(&self, path: &str, bearer: Option<&str>, body: &Value) -> (u16, Value) {
        let sent = self.app.clone().oneshot(post(path, bearer, body));
        let reply = tokio::time::timeout(Duration::from_secs(8), sent)
            .await
            .expect("the request waits for one whose caller left")
            .unwrap();
        let status = reply.status().as_u16();
        let body = to_bytes(reply.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn ok(&self, path: &str, bearer: Option<&str>, body: &Value) -> Value {
        let (status, body) = self.send(path, bearer, body).await;
        assert!(status < 300, "{path}: {status} {body}");
        body
    }

    /// Sends the request, and drops it when its transaction has read.
    async fn leave(&self, path: &str, bearer: Option<&str>, body: &Value) {
        let gate = self.repo.pause_next();
        let call = tokio::spawn(self.app.clone().oneshot(post(path, bearer, body)));
        tokio::time::timeout(Duration::from_secs(20), gate.reached())
            .await
            .expect("no pause");
        call.abort();
        assert!(call.await.expect_err("dropped").is_cancelled());
        gate.resume();
    }
}

fn connection() -> Value {
    let id = Uuid::new_v4().simple().to_string();
    json!({
        "machine_name": "Mini",
        "machine_id": id,
        "credential_hash": hash_api_key(&Uuid::new_v4().to_string()),
    })
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_request_for_a_connection_is_finished_without_its_caller() {
    let hub = hub().await;
    hub.leave("/machine-requests", None, &connection()).await;
    hub.ok("/machine-requests", None, &connection()).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_decision_is_finished_without_its_caller() {
    let hub = hub().await;
    let code = hub.ok("/machine-requests", None, &connection()).await["user_code"].clone();
    let decision = json!({"user_code": code, "approve": true, "project_ids": ["default"]});
    let person = person();
    hub.leave("/machine-requests/decide", Some(&person), &decision)
        .await;
    let again = hub
        .ok("/machine-requests/decide", Some(&person), &decision)
        .await;
    assert_eq!(again["state"], "approved");
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_claim_of_a_task_is_finished_without_its_caller() {
    let hub = hub().await;
    let person = person();
    let agent = hub
        .ok("/agents", Some(&person), &json!({"name": "Worker"}))
        .await;
    let key = agent["api_key"].as_str().unwrap().to_owned();
    let thread = hub
        .ok("/threads", Some(&person), &json!({"title": "T"}))
        .await;
    let task = hub
        .ok(
            "/tasks",
            Some(&person),
            &json!({"thread_id": thread["id"], "title": "T"}),
        )
        .await;
    let path = format!("/agent/tasks/{}", task["id"].as_str().unwrap());
    hub.leave(&format!("{path}/claim"), Some(&key), &json!({}))
        .await;
    // It waits for the claim, which was made.
    hub.ok(
        &format!("{path}/complete"),
        Some(&key),
        &json!({"result_summary": "done"}),
    )
    .await;
}

/// The same over TCP: the server sees the caller leave.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_closed_connection_does_not_stop_the_request() {
    let hub = hub().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = hub.app.clone();
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let body = connection().to_string();
    let gate = hub.repo.pause_next();
    let mut caller = TcpStream::connect(address).await.unwrap();
    let head = format!(
        "POST /api/v1/machine-requests HTTP/1.1\r\nhost: hub\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    caller.write_all((head + &body).as_bytes()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), gate.reached())
        .await
        .expect("no pause");
    caller.shutdown().await.unwrap();
    // The server closes its side when it has seen that.
    let _ = caller.read_to_end(&mut Vec::new()).await;
    gate.resume();
    hub.ok("/machine-requests", None, &connection()).await;
    server.abort();
}

/// The status of a request from `source`, sent in its own task.
fn send_from(app: &Router, source: &str, bearer: Option<&str>, body: &Value) -> JoinHandle<u16> {
    let mut request = post("/machine-requests", bearer, body);
    request
        .headers_mut()
        .insert("x-forwarded-for", source.parse().unwrap());
    let sent = app.clone().oneshot(request);
    tokio::spawn(async move { sent.await.unwrap().status().as_u16() })
}

async fn within<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), work)
        .await
        .expect("the request does not end")
}

/// An approved machine: its id and its credential.
async fn machine(hub: &Hub) -> (String, String) {
    let id = Uuid::new_v4().simple().to_string();
    let credential = format!(
        "emm_{id}_{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    );
    let body = json!({
        "machine_name": "Mini",
        "machine_id": id,
        "credential_hash": hash_api_key(&credential),
    });
    let code = hub.ok("/machine-requests", None, &body).await["user_code"].clone();
    let decision = json!({"user_code": code, "approve": true, "project_ids": ["default"]});
    hub.ok("/machine-requests/decide", Some(&person()), &decision)
        .await;
    (id, credential)
}

/// While one request of a source is in its transaction, four more wait and the
/// rest are refused at once. None gives up.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn one_source_cannot_crowd_out_the_others() {
    let hub = hub_with(ClientIpFromRight::Position(1)).await;
    let (id, old) = machine(&hub).await;
    let gate = hub.repo.pause_next();
    let first = send_from(&hub.app, "192.0.2.1", None, &connection());
    within(gate.reached()).await;
    let mut burst = JoinSet::new();
    for _ in 0..29 {
        let call = send_from(&hub.app, "192.0.2.1", None, &connection());
        burst.spawn(async move { call.await.unwrap() });
    }
    for _ in 0..25 {
        assert_eq!(within(burst.join_next()).await.unwrap().unwrap(), 429);
    }
    // A renewal does not wait for new requests.
    let renewal = json!({
        "machine_name": "Mini",
        "machine_id": id,
        "credential_hash": hash_api_key(&Uuid::new_v4().to_string()),
    });
    let renewed = send_from(&hub.app, "192.0.2.1", Some(&old), &renewal);
    assert_eq!(within(renewed).await.unwrap(), 201);
    let other = send_from(&hub.app, "192.0.2.2", None, &connection());
    gate.resume();
    assert_eq!(within(other).await.unwrap(), 201);
    assert_eq!(within(first).await.unwrap(), 201);
    while let Some(status) = within(burst.join_next()).await {
        assert_eq!(status.unwrap(), 201);
    }
    let late = send_from(&hub.app, "192.0.2.1", None, &connection());
    assert_eq!(within(late).await.unwrap(), 429);
}

/// A request for a known machine without its credential is refused before the
/// queue: it takes no place and uses none of the requests of its source.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_known_machine_id_without_a_credential_takes_no_place() {
    let hub = hub_with(ClientIpFromRight::Position(1)).await;
    let (id, _) = machine(&hub).await;
    let gate = hub.repo.pause_next();
    let first = send_from(&hub.app, "192.0.2.1", None, &connection());
    within(gate.reached()).await;
    for _ in 0..40 {
        let body = json!({
            "machine_name": "Mini",
            "machine_id": id,
            "credential_hash": hash_api_key(&Uuid::new_v4().to_string()),
        });
        let refused = send_from(&hub.app, "192.0.2.1", None, &body);
        assert_eq!(within(refused).await.unwrap(), 409);
    }
    gate.resume();
    assert_eq!(within(first).await.unwrap(), 201);
    let next = send_from(&hub.app, "192.0.2.1", None, &connection());
    assert_eq!(within(next).await.unwrap(), 201);
}

/// Sends a request and gives its status, in a task of its own.
fn spawned(app: &Router, path: &str, bearer: &str, body: &Value) -> JoinHandle<u16> {
    let sent = app.clone().oneshot(post(path, Some(bearer), body));
    tokio::spawn(async move { sent.await.unwrap().status().as_u16() })
}

fn registration() -> Value {
    let key = hash_api_key(&Uuid::new_v4().to_string());
    json!({
        "installation_id": Uuid::new_v4().to_string(), "name": "Coder",
        "key_prefix": "emb_0123abcd", "key_hash": key, "accepts_tasks": true,
        "replace_key_version": null, "project_id": "default",
    })
}

/// While a registration holds its turn, a wrong credential is refused without
/// one, and the threads are not in its way.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_registration_that_is_held_delays_no_refusal_and_no_message() {
    let hub = hub().await;
    let (id, credential) = machine(&hub).await;
    // A thread that would take the same turn, if the two shared their turns.
    let now = Utc::now();
    let thread = serde_json::from_value(json!({
        "id": id, "project_id": "default", "title": "T", "status": "open",
        "created_by": ALEX, "created_at": now, "updated_at": now, "last_message_at": now,
    }))
    .expect("thread");
    hub.repo.create_thread(thread).await.expect("create");
    let gate = hub.repo.pause_next();
    let first = spawned(&hub.app, "/machine/agents", &credential, &registration());
    within(gate.reached()).await;

    let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let wrong = format!("emm_{id}_{secret}");
    for status in [401, 429] {
        let refused = spawned(&hub.app, "/machine/agents", &wrong, &registration());
        assert_eq!(within(refused).await.unwrap(), status);
    }
    let message = json!({"content": "go on"});
    let path = format!("/threads/{id}/messages");
    let said = spawned(&hub.app, &path, &person(), &message);
    assert_eq!(within(said).await.unwrap(), 201);
    gate.resume();
    assert_eq!(within(first).await.unwrap(), 201);
}

/// The registrations of one machine wait for each other, up to 64 of them.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn the_queue_of_registrations_has_a_length() {
    let hub = hub().await;
    let (_, credential) = machine(&hub).await;
    let gate = hub.repo.pause_next();
    let first = spawned(&hub.app, "/machine/agents", &credential, &registration());
    within(gate.reached()).await;
    let mut burst = JoinSet::new();
    for _ in 0..70 {
        let call = spawned(&hub.app, "/machine/agents", &credential, &registration());
        burst.spawn(async move { call.await.unwrap() });
    }
    for _ in 0..7 {
        assert_eq!(within(burst.join_next()).await.unwrap().unwrap(), 429);
    }
    gate.resume();
    assert_eq!(within(first).await.unwrap(), 201);
    while let Some(status) = within(burst.join_next()).await {
        let status = status.unwrap();
        assert!(status < 500 && status != 429, "{status}");
    }
}

/// A source that has used its requests can still repeat one of them.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_source_at_its_limit_can_repeat_a_request() {
    let hub = hub_with(ClientIpFromRight::Position(1)).await;
    let body = connection();
    let sent = send_from(&hub.app, "192.0.2.1", None, &body);
    assert_eq!(within(sent).await.unwrap(), 201);
    for _ in 0..4 {
        let sent = send_from(&hub.app, "192.0.2.1", None, &connection());
        assert_eq!(within(sent).await.unwrap(), 201);
    }
    let again = send_from(&hub.app, "192.0.2.1", None, &body);
    assert_eq!(within(again).await.unwrap(), 200);
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn two_sources_connect_at_the_same_time() {
    let hub = hub_with(ClientIpFromRight::Position(1)).await;
    let one = send_from(&hub.app, "192.0.2.1", None, &connection());
    let two = send_from(&hub.app, "192.0.2.2", None, &connection());
    assert_eq!(within(one).await.unwrap(), 201);
    assert_eq!(within(two).await.unwrap(), 201);
}
