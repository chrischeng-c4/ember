//! Behavior that the backfill relies on. See `docs/design/projects.md`, section 8.2.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use ember_api::{AppState, router};
use ember_infra::{EmberRuntimeConfig, FileBackfill, FileState};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

fn token() -> String {
    let now = Utc::now().timestamp();
    let part = |v: Value| URL_SAFE_NO_PAD.encode(v.to_string());
    format!(
        "{}.{}.",
        part(json!({"alg": "none", "typ": "JWT"})),
        part(json!({
            "iss": "https://securetoken.google.com/demo-ember",
            "aud": "demo-ember", "sub": "listed-uid",
            "iat": now, "auth_time": now, "exp": now + 3600,
        }))
    )
}

async fn app(data_dir: &std::path::Path) -> axum::Router {
    let mut config = EmberRuntimeConfig::from_env().expect("config");
    config.project_id = "demo-ember".into();
    config.allowed_uids = vec!["listed-uid".into()];
    config.artifact_bucket = None;
    config.local_data_dir = data_dir.to_owned();
    config.firebase_auth_emulator_host = Some("127.0.0.1:9099".into());
    config.firestore_emulator_host = None;
    config.use_in_memory_repo = true;
    let infra = config.build_infra().await.expect("infra");
    router(Arc::new(AppState::from_infra(infra)), None)
}

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Vec<u8>,
) -> (StatusCode, Vec<u8>) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {}", token()))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    (status, body.to_vec())
}

#[tokio::test]
async fn a_download_without_content_is_404_also_after_the_backfill() {
    let dir = std::env::temp_dir().join(format!("ember-api-backfill-{}", Uuid::new_v4()));
    let app = app(&dir).await;
    let (status, body) = send(&app, Method::POST, "/api/v1/artifacts", b"bytes".to_vec()).await;
    assert_eq!(status, StatusCode::CREATED);
    let meta: Value = serde_json::from_slice(&body).expect("meta");
    let id = meta["id"].as_str().expect("id");
    std::fs::remove_file(dir.join(format!("artifacts/{id}.bin"))).expect("remove");

    let uri = format!("/api/v1/artifacts/{id}");
    let (status, _) = send(&app, Method::GET, &uri, Vec::new()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The same metadata from before projects, filled in.
    let path = dir.join(format!("artifacts/{id}.json"));
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    stored.as_object_mut().unwrap().remove("project_id");
    std::fs::write(&path, stored.to_string()).unwrap();
    let files = ember_infra::LocalArtifactStore::new(&dir);
    assert_eq!(
        files.fill_project(id, true).await.expect("fill"),
        FileState::Filled
    );
    let (status, _) = send(&app, Method::GET, &uri, Vec::new()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pins today's behavior: the entry is stored, in General.
#[tokio::test]
async fn a_person_writes_a_memory_for_an_agent_that_does_not_exist() {
    let dir = std::env::temp_dir().join(format!("ember-api-backfill-{}", Uuid::new_v4()));
    let app = app(&dir).await;
    let entry = json!({"scope": {"agent": "nobody"}, "title": "t", "summary": "s"});
    let (status, body) = send(
        &app,
        Method::POST,
        "/api/v1/memories",
        entry.to_string().into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let stored: Value = serde_json::from_slice(&body).expect("entry");
    assert_eq!(stored["scope"], json!({"agent": "nobody"}));
    assert_eq!(stored["project_id"], "default");
}
