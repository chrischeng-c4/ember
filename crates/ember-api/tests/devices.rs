//! Device registration. See `docs/design/notifications.md`.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use ember_api::{AppState, router};
use ember_domain::ClientConfig;
use ember_infra::{
    AgentAuth, EmberInfra, EmberRuntimeConfig, HumanAuth, InMemoryRepository, LocalArtifactStore,
    RecordingNotifier, Repository,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const PROJECT: &str = "demo-ember";

fn bearer(uid: &str) -> String {
    let now = Utc::now().timestamp();
    let part = |v: Value| URL_SAFE_NO_PAD.encode(v.to_string());
    format!(
        "Bearer {}.{}.",
        part(json!({"alg": "none", "typ": "JWT"})),
        part(json!({
            "iss": format!("https://securetoken.google.com/{PROJECT}"),
            "aud": PROJECT, "sub": uid, "iat": now, "auth_time": now, "exp": now + 3600,
        }))
    )
}

fn hub() -> (Router, Arc<InMemoryRepository>) {
    let allowed_uids = vec!["user-a".to_owned(), "user-b".to_owned()];
    let data_dir = std::env::temp_dir().join("ember-api-devices-test");
    let config = EmberRuntimeConfig {
        project_id: PROJECT.to_owned(),
        region: "asia-east1".to_owned(),
        allowed_uids: allowed_uids.clone(),
        artifact_bucket: None,
        local_data_dir: data_dir.clone(),
        config_path: None,
        app_check_project_number: None,
        app_check_site_key: None,
        firestore_emulator_host: None,
        firestore_database: "(default)".to_owned(),
        firebase_auth_emulator_host: Some("127.0.0.1:9099".to_owned()),
        port: 8080,
        firebase_api_key: "demo-api-key".to_owned(),
        firebase_auth_domain: "demo-ember.firebaseapp.com".to_owned(),
        firebase_storage_bucket: "demo-ember.appspot.com".to_owned(),
        firebase_messaging_sender_id: "000000000000".to_owned(),
        firebase_app_id: "1:000000000000:web:demo".to_owned(),
        vapid_key: None,
        demo_users: Vec::new(),
        use_in_memory_repo: true,
        projects_enabled: false,
        enrollment: Default::default(),
        client_ip_from_right: None,
        hand_made_agents: None,
    };
    let client_config: ClientConfig = config.client_config();
    let repo = Arc::new(InMemoryRepository::new());
    let infra = EmberInfra {
        config,
        repo: repo.clone(),
        artifacts: Arc::new(LocalArtifactStore::new(&data_dir)),
        push: Arc::new(RecordingNotifier::new()),
        human_auth: HumanAuth::new(PROJECT, &allowed_uids, true).expect("human auth"),
        agent_auth: AgentAuth::new(),
        client_config,
    };
    (router(Arc::new(AppState::from_infra(infra)), None), repo)
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    uid: &str,
    body: Value,
) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(AUTHORIZATION, bearer(uid))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn register(app: &Router, uid: &str, token: &str) -> String {
    let body = json!({"fcm_token": token, "platform": "web_pwa"});
    let (status, text) = send(app, Method::POST, "/api/v1/devices", uid, body).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert!(!text.contains(token), "the reply holds the token: {text}");
    let reply: Value = serde_json::from_str(&text).expect("json");
    reply["id"].as_str().expect("id").to_owned()
}

/// `(uid, token)` of every registration, sorted.
async fn owners(repo: &InMemoryRepository) -> Vec<(String, String)> {
    let uids = ["user-a".to_owned(), "user-b".to_owned()];
    let mut all: Vec<_> = repo
        .list_devices_for_users(&uids)
        .await
        .expect("list")
        .into_iter()
        .map(|d| (d.uid, d.fcm_token))
        .collect();
    all.sort();
    all
}

fn owner(uid: &str, token: &str) -> (String, String) {
    (uid.to_owned(), token.to_owned())
}

#[tokio::test]
async fn a_token_has_one_record_with_a_stable_id() {
    let (app, repo) = hub();
    let first = register(&app, "user-a", "token-1").await;
    let again = register(&app, "user-a", " token-1 ").await;
    assert_eq!(first, again);
    assert_eq!(first.len(), 64);
    assert_eq!(owners(&repo).await, [owner("user-a", "token-1")]);
}

#[tokio::test]
async fn a_token_moves_to_the_account_that_registers_it_last() {
    let (app, repo) = hub();
    register(&app, "user-a", "token-1").await;
    register(&app, "user-a", "token-2").await;
    register(&app, "user-b", "token-1").await;
    assert_eq!(
        owners(&repo).await,
        [owner("user-a", "token-2"), owner("user-b", "token-1")]
    );
}

#[tokio::test]
async fn registrations_at_the_same_time_leave_one_record() {
    let (app, repo) = hub();
    tokio::join!(
        register(&app, "user-a", "token-1"),
        register(&app, "user-b", "token-1"),
        register(&app, "user-a", "token-1"),
    );
    assert_eq!(owners(&repo).await.len(), 1);
}

#[tokio::test]
async fn a_user_cannot_delete_the_record_of_another() {
    let (app, repo) = hub();
    let id = register(&app, "user-a", "token-1").await;
    let path = format!("/api/v1/devices/{id}");
    send(&app, Method::DELETE, &path, "user-b", Value::Null).await;
    assert_eq!(owners(&repo).await, [owner("user-a", "token-1")]);
    let (status, _) = send(&app, Method::DELETE, &path, "user-a", Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(owners(&repo).await.is_empty());
}
