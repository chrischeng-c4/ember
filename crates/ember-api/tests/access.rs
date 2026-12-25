//! `GET /api/v1/me` and the error code of the allowlist refusal.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::header::AUTHORIZATION;
use axum::http::{Method, Request, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use ember_api::{AppState, router};
use ember_domain::{API_KEY_PREFIX, ClientConfig};
use ember_infra::{
    AgentAuth, EmberInfra, EmberRuntimeConfig, HumanAuth, InMemoryRepository, LocalArtifactStore,
    RecordingNotifier,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const PROJECT: &str = "demo-ember";

fn token(uid: &str) -> String {
    let now = Utc::now().timestamp();
    let part = |v: Value| URL_SAFE_NO_PAD.encode(v.to_string());
    format!(
        "{}.{}.",
        part(json!({"alg": "none", "typ": "JWT"})),
        part(json!({
            "iss": format!("https://securetoken.google.com/{PROJECT}"),
            "aud": PROJECT,
            "sub": uid,
            "iat": now,
            "auth_time": now,
            "exp": now + 3600,
            "email": format!("{uid}@example.com"),
            "email_verified": true,
        }))
    )
}

/// A hub that allows only `listed-uid`.
fn app() -> axum::Router {
    let allowed_uids = vec!["listed-uid".to_owned()];
    let data_dir = std::env::temp_dir().join("ember-api-access-test");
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
    let infra = EmberInfra {
        config,
        repo: Arc::new(InMemoryRepository::new()),
        artifacts: Arc::new(LocalArtifactStore::new(&data_dir)),
        push: Arc::new(RecordingNotifier::new()),
        human_auth: HumanAuth::new(PROJECT, &allowed_uids, true).expect("human auth"),
        agent_auth: AgentAuth::new(),
        client_config,
    };
    router(Arc::new(AppState::from_infra(infra)), None)
}

async fn get(path: &str, bearer: Option<&str>) -> (StatusCode, Value) {
    let mut request = Request::builder().method(Method::GET).uri(path);
    if let Some(bearer) = bearer {
        request = request.header(AUTHORIZATION, format!("Bearer {bearer}"));
    }
    let response = app()
        .oneshot(request.body(Body::empty()).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn me_answers_a_listed_user_with_their_own_identity() {
    let (status, body) = get("/api/v1/me", Some(&token("listed-uid"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"uid": "listed-uid", "email": "listed-uid@example.com"})
    );
}

#[tokio::test]
async fn an_unlisted_user_gets_the_allowlist_code_everywhere() {
    let token = token("other-uid");
    for path in ["/api/v1/me", "/api/v1/agents", "/api/v1/memories"] {
        let (status, body) = get(path, Some(&token)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(body["code"], "NOT_ALLOWLISTED", "{path}");
        assert!(!body.to_string().contains("listed-uid"), "{body}");
    }
}

#[tokio::test]
async fn me_takes_only_a_human_sign_in() {
    let agent_key = format!("{API_KEY_PREFIX}00000000_{}", "0".repeat(32));
    for bearer in [None, Some(agent_key.as_str()), Some("not-a-token")] {
        let (status, _) = get("/api/v1/me", bearer).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{bearer:?}");
    }
}
