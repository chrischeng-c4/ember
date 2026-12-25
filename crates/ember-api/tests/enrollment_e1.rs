//! What the API does for E1 of agent enrollment
//! (`docs/design/agent-enrollment.md`, section 17).

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use base64::Engine;
use chrono::Utc;
use ember_api::{AppState, router};
use ember_infra::{
    AgentAuth, EmberInfra, EmberRuntimeConfig, HumanAuth, InMemoryRepository, LocalArtifactStore,
    RecordingNotifier,
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const PERSON: &str = "demo-user-a";

struct Hub {
    app: Router,
    person: String,
    data_dir: PathBuf,
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

fn jwt() -> String {
    let encode = |text: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text);
    let now = Utc::now().timestamp();
    let payload = json!({
        "iss": "https://securetoken.google.com/demo-ember",
        "aud": "demo-ember", "sub": PERSON, "iat": now, "auth_time": now, "exp": now + 3600,
        "email": "a@ember.local", "email_verified": true,
    });
    format!(
        "{}.{}.",
        encode(r#"{"alg":"none","typ":"JWT"}"#),
        encode(&payload.to_string())
    )
}

fn hub() -> Hub {
    let data_dir = std::env::temp_dir().join(format!("ember-e1-{}", Uuid::new_v4()));
    let config = EmberRuntimeConfig {
        project_id: "demo-ember".to_owned(),
        region: "asia-east1".to_owned(),
        allowed_uids: vec![PERSON.to_owned()],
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
        enrollment: Default::default(),
        client_ip_from_right: None,
        projects_enabled: false,
        hand_made_agents: None,
    };
    let client_config = config.client_config();
    let infra = EmberInfra {
        repo: Arc::new(InMemoryRepository::new()),
        artifacts: Arc::new(LocalArtifactStore::new(&data_dir)),
        push: Arc::new(RecordingNotifier::new()),
        human_auth: HumanAuth::new("demo-ember", &config.allowed_uids, true).expect("auth"),
        agent_auth: AgentAuth::new(),
        client_config,
        config,
    };
    Hub {
        app: router(Arc::new(AppState::from_infra(infra)), None),
        person: jwt(),
        data_dir,
    }
}

impl Hub {
    async fn send(
        &self,
        method: Method,
        path: &str,
        bearer: &str,
        body: Option<Value>,
    ) -> (StatusCode, String) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .header(CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .expect("request");
        let response = self.app.clone().oneshot(request).await.expect("reply");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn create(&self, body: Value) -> (StatusCode, Value) {
        let (status, text) = self
            .send(Method::POST, "/api/v1/agents", &self.person, Some(body))
            .await;
        (status, serde_json::from_str(&text).expect("json"))
    }

    async fn me(&self, key: &str) -> StatusCode {
        self.send(Method::GET, "/api/v1/agent/me", key, None)
            .await
            .0
    }
}

#[tokio::test]
async fn the_server_records_who_created_an_agent() {
    let hub = hub();
    let (status, made) = hub
        .create(json!({"name": "Coder", "created_by": "someone else"}))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(made["agent"]["created_by"], PERSON);
}

#[tokio::test]
async fn a_name_without_ascii_letters_gets_a_slug_from_the_id() {
    let hub = hub();
    let (status, made) = hub.create(json!({"name": "小幫手"})).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["agent"]["id"].as_str().unwrap();
    assert_eq!(made["agent"]["slug"], format!("agent-{}", &id[..8]));
    assert_eq!(made["agent"]["name"], "小幫手");
}

#[tokio::test]
async fn names_are_cleaned_and_slugs_are_at_most_40_characters() {
    let hub = hub();
    let (status, made) = hub.create(json!({"name": " Co\u{202E}der "})).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(made["agent"]["name"], "Coder");
    let (status, made) = hub.create(json!({"name": "x".repeat(64)})).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(made["agent"]["slug"].as_str().unwrap().len(), 40);
    for name in ["x".repeat(65), "\u{200B}".to_owned(), "  ".to_owned()] {
        let (status, body) = hub.create(json!({ "name": name })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let (status, body) = hub.create(json!({"name": "coder"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

#[tokio::test]
async fn an_old_key_is_refused_after_a_replacement_and_a_revoke() {
    let hub = hub();
    let (_, made) = hub.create(json!({"name": "Coder"})).await;
    let id = made["agent"]["id"].as_str().unwrap().to_owned();
    let old = made["api_key"].as_str().unwrap().to_owned();
    assert_eq!(hub.me(&old).await, StatusCode::OK);
    let (status, text) = hub
        .send(
            Method::POST,
            &format!("/api/v1/agents/{id}/rotate-key"),
            &hub.person,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let new = serde_json::from_str::<Value>(&text).unwrap()["api_key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(hub.me(&old).await, StatusCode::UNAUTHORIZED);
    assert_eq!(hub.me(&new).await, StatusCode::OK);
    let (status, _) = hub
        .send(
            Method::POST,
            &format!("/api/v1/agents/{id}/revoke"),
            &hub.person,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hub.me(&new).await, StatusCode::UNAUTHORIZED);
    assert_eq!(hub.me(&old).await, StatusCode::UNAUTHORIZED);
}

/// Every route of the router that asks who calls. `/healthz` and `/config` ask
/// nobody.
const ROUTES: &[(&str, &str)] = &[
    ("GET", "/me"),
    ("GET", "/agents"),
    ("POST", "/agents"),
    ("POST", "/agents/x/rotate-key"),
    ("POST", "/agents/x/revoke"),
    ("GET", "/threads"),
    ("POST", "/threads"),
    ("GET", "/threads/x"),
    ("PATCH", "/threads/x"),
    ("POST", "/threads/x/read"),
    ("GET", "/threads/x/messages"),
    ("POST", "/threads/x/messages"),
    ("GET", "/tasks"),
    ("POST", "/tasks"),
    ("GET", "/tasks/x"),
    ("POST", "/tasks/x/decide"),
    ("POST", "/tasks/x/approve"),
    ("POST", "/tasks/x/reject"),
    ("POST", "/tasks/x/cancel"),
    ("POST", "/devices"),
    ("DELETE", "/devices/x"),
    ("GET", "/memories"),
    ("POST", "/memories"),
    ("DELETE", "/memories/x"),
    ("GET", "/artifacts/x"),
    ("POST", "/artifacts"),
];

#[tokio::test]
async fn every_endpoint_refuses_a_machine_credential() {
    let hub = hub();
    let credential = format!("emm_{}_{}", Uuid::new_v4().simple(), "a".repeat(64));
    let mut routes: Vec<(String, String)> = ROUTES
        .iter()
        .map(|(method, path)| ((*method).to_owned(), (*path).to_owned()))
        .collect();
    // The agent endpoints, as the router names them.
    let router = include_str!("../src/router.rs");
    let agent_routes = &router[router.find("let agent_routes").expect("agent routes")..];
    let agent_routes = &agent_routes[..agent_routes.find(".with_state").expect("end")];
    for line in agent_routes.split(".route(").skip(1) {
        let path = line.split('"').nth(1).expect("path").replace("{id}", "x");
        let after = &line[line.find(&path[..3]).expect("path")..];
        for (function, method) in [
            ("get(", "GET"),
            ("post(", "POST"),
            ("put(", "PUT"),
            ("patch(", "PATCH"),
            ("delete(", "DELETE"),
        ] {
            if after.contains(function) {
                routes.push((method.to_owned(), path.clone()));
            }
        }
    }
    assert!(routes.len() > ROUTES.len() + 10, "{routes:?}");
    for (method, path) in &routes {
        for prefix in ["/api/v1", "/api"] {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            let (status, body) = hub
                .send(
                    method.clone(),
                    &format!("{prefix}{path}"),
                    &credential,
                    Some(json!({})),
                )
                .await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{method} {prefix}{path}: {body}"
            );
            assert!(!body.contains(&credential), "{body}");
        }
    }
}
