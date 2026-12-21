//! The poll, presence and the mention cursor over the API (connector protocol,
//! sections 7.2 and 12).

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ember_api::{AppState, router};
use ember_domain::enrollment::{Allowlist, NewMachineRequest, Verdict};
use ember_domain::{AgentPresence, AgentProfile, PollState};
use ember_infra::{
    AgentAuth, EmberInfra, EmberRuntimeConfig, EnrollmentStore, HumanAuth, InMemoryRepository,
    LocalArtifactStore, ProjectAdmin, ProjectStore, RecordingNotifier, Repository,
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

struct Hub {
    app: Router,
    repo: Arc<InMemoryRepository>,
    data_dir: PathBuf,
    person: String,
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

fn person_token() -> String {
    // The header and claims of an emulator token, in base64url.
    let encode = |value: Value| {
        use std::fmt::Write as _;
        const SET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let bytes = value.to_string().into_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
            for i in 0..=chunk.len() {
                let _ = out.write_char(SET[(n >> (18 - 6 * i) & 63) as usize] as char);
            }
        }
        out
    };
    let now = Utc::now().timestamp();
    format!(
        "{}.{}.",
        encode(json!({"alg": "none", "typ": "JWT"})),
        encode(json!({
            "iss": "https://securetoken.google.com/demo-ember", "aud": "demo-ember",
            "sub": "demo-user-a", "iat": now, "auth_time": now, "exp": now + 3600,
        }))
    )
}

fn hub() -> Hub {
    let data_dir = std::env::temp_dir().join(format!("ember-c1-test-{}", Uuid::new_v4()));
    let repo = Arc::new(InMemoryRepository::new());
    let allowed_uids = vec!["demo-user-a".to_owned()];
    let config = EmberRuntimeConfig {
        project_id: "demo-ember".into(),
        region: "asia-east1".into(),
        allowed_uids: allowed_uids.clone(),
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
        use_in_memory_repo: true,
        projects_enabled: false,
        enrollment: Default::default(),
        client_ip_from_right: None,
        hand_made_agents: None,
    };
    let client_config = config.client_config();
    let infra = EmberInfra {
        config,
        repo: repo.clone(),
        artifacts: Arc::new(LocalArtifactStore::new(&data_dir)),
        push: Arc::new(RecordingNotifier::new()),
        human_auth: HumanAuth::new("demo-ember", &allowed_uids, true).expect("human auth"),
        agent_auth: AgentAuth::new(),
        client_config,
    };
    Hub {
        app: router(Arc::new(AppState::from_infra(infra)), None),
        repo,
        data_dir,
        person: person_token(),
    }
}

impl Hub {
    async fn send(&self, method: Method, uri: &str, bearer: &str, body: Value) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(AUTHORIZATION, format!("Bearer {bearer}"));
        let request = if body.is_null() {
            request.body(Body::empty())
        } else {
            request
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
        }
        .expect("request");
        let response = self.app.clone().oneshot(request).await.expect("response");
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), 1 << 22).await.expect("body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn person(&self, method: Method, uri: &str, body: Value) -> Value {
        let (status, value) = self.send(method, uri, &self.person, body).await;
        assert!(status < 300, "{uri}: {status} {value}");
        value
    }

    /// The id and key of a new agent.
    async fn agent(&self, name: &str) -> (String, String) {
        let body = json!({"name": name});
        let created = self.person(Method::POST, "/api/v1/agents", body).await;
        let text = |v: &Value| v.as_str().expect("text").to_owned();
        (text(&created["agent"]["id"]), text(&created["api_key"]))
    }

    async fn poll(&self, key: &str, query: &str) -> Value {
        let uri = format!("/api/v1/agent/poll{query}");
        let (status, value) = self.send(Method::GET, &uri, key, Value::Null).await;
        assert_eq!(status, StatusCode::OK.as_u16(), "{value}");
        value
    }

    async fn record(&self, id: &str) -> AgentProfile {
        self.repo.get_agent(id).await.expect("agent")
    }

    async fn presence(&self, id: &str) -> Option<AgentPresence> {
        self.repo.get_presence(id).await.expect("presence")
    }

    /// Posts in a new thread.
    async fn say(&self, content: &str) -> String {
        let thread = self
            .person(Method::POST, "/api/v1/threads", json!({"title": "t"}))
            .await;
        let id = thread["id"].as_str().expect("id");
        let uri = format!("/api/v1/threads/{id}/messages");
        self.person(Method::POST, &uri, json!({"content": content}))
            .await;
        id.to_owned()
    }

    async fn listed(&self, id: &str) -> Value {
        let agents = self
            .person(Method::GET, "/api/v1/agents", Value::Null)
            .await;
        let found = agents
            .as_array()
            .expect("list")
            .iter()
            .find(|a| a["id"] == id);
        found.expect("listed")["last_polled_at"].clone()
    }
}

fn time(value: &Value) -> DateTime<Utc> {
    value.as_str().expect("time").parse().expect("RFC 3339")
}

#[tokio::test]
async fn polls_write_presence_and_never_the_agent() {
    let hub = hub();
    let (id, key) = hub.agent("Coder").await;
    let before = hub.record(&id).await;
    assert_eq!(hub.presence(&id).await, None);

    let first = hub.poll(&key, "?state=idle&slots=1").await;
    let written = hub.presence(&id).await.expect("presence");
    assert_eq!(
        (written.state, written.slots),
        (Some(PollState::Idle), Some(1))
    );
    assert_eq!(written.last_seen_at, time(&first["server_time"]));
    assert_eq!(first["agent"]["last_polled_at"], first["server_time"]);

    // Within 45 seconds: one write.
    hub.poll(&key, "?state=idle&slots=1").await;
    assert_eq!(hub.presence(&id).await, Some(written));
    // A change is written at once.
    hub.poll(&key, "?state=busy&slots=0").await;
    let busy = hub.presence(&id).await.expect("presence");
    assert_eq!((busy.state, busy.slots), (Some(PollState::Busy), Some(0)));
    assert!(busy.last_seen_at > written.last_seen_at);

    assert_eq!(hub.record(&id).await, before, "a poll wrote the agent");
}

#[tokio::test]
async fn the_poll_query_is_checked() {
    let hub = hub();
    let (_, key) = hub.agent("Coder").await;
    for query in ["?state=asleep", "?slots=2", "?slots=yes"] {
        let uri = format!("/api/v1/agent/poll{query}");
        let (status, body) = hub.send(Method::GET, &uri, &key, Value::Null).await;
        assert_eq!(
            (status, &body["code"]),
            (400, &json!("INVALID_INPUT")),
            "{query}"
        );
    }
    hub.poll(&key, "?state=no_session&slots=1").await;
}

#[tokio::test]
async fn without_a_free_slot_no_task_is_returned() {
    let hub = hub();
    let (id, key) = hub.agent("Coder").await;
    let thread = hub.say("hello").await;
    let task = json!({"thread_id": thread, "title": "k", "assigned_agent_id": id});
    hub.person(Method::POST, "/api/v1/tasks", task).await;
    assert_eq!(hub.poll(&key, "?slots=0").await["tasks"], json!([]));
    let found = hub.poll(&key, "?slots=1").await;
    assert_eq!(
        found["tasks"].as_array().expect("tasks").len(),
        1,
        "{found}"
    );
}

#[tokio::test]
async fn the_agent_list_shows_presence_and_else_the_stored_time() {
    let hub = hub();
    let (polled, key) = hub.agent("Coder").await;
    let (silent, _) = hub.agent("Reviewer").await;
    assert_eq!(hub.listed(&silent).await, Value::Null);
    let answer = hub.poll(&key, "").await;
    assert_eq!(
        time(&hub.listed(&polled).await),
        time(&answer["server_time"])
    );
    assert_eq!(hub.record(&polled).await.last_polled_at, None);

    let uri = format!("/api/v1/agents/{polled}/rotate-key");
    let rotated = hub.person(Method::POST, &uri, Value::Null).await;
    assert_eq!(
        time(&rotated["agent"]["last_polled_at"]),
        time(&answer["server_time"]),
        "{rotated}"
    );
}

#[tokio::test]
async fn a_mention_comes_once_and_only_then_is_the_agent_written() {
    let hub = hub();
    let (id, key) = hub.agent("Coder").await;
    let idle = hub.record(&id).await;
    assert_eq!(hub.poll(&key, "").await["unread_mentions"], json!([]));
    assert_eq!(hub.record(&id).await, idle, "an idle poll wrote the agent");

    hub.say("@coder first").await;
    let got = hub.poll(&key, "").await;
    assert_eq!(
        got["unread_mentions"][0]["content"], "@coder first",
        "{got}"
    );
    let read = hub.record(&id).await;
    assert_eq!(
        read.mentions_read_at,
        Some(time(&got["unread_mentions"][0]["created_at"]))
    );
    assert_eq!(read.last_polled_at, None);

    assert_eq!(hub.poll(&key, "").await["unread_mentions"], json!([]));
    assert_eq!(hub.record(&id).await, read);
    hub.say("@coder second").await;
    let got = hub.poll(&key, "").await;
    assert_eq!(got["unread_mentions"].as_array().map(Vec::len), Some(1));
    assert_eq!(got["unread_mentions"][0]["content"], "@coder second");
}

impl Hub {
    /// An agent record as stored, with `extra` fields. Gives its key.
    /// An approved machine with this id.
    async fn machine_record(&self, id: &str) {
        let now = Utc::now();
        self.repo
            .ensure_default_project(now)
            .await
            .expect("general");
        let new = NewMachineRequest {
            machine_id: id.into(),
            machine_name: "Mini".into(),
            credential_hash: ember_domain::hash_api_key(id),
            old_hash: None,
        };
        let everybody = Allowlist {
            uids: Vec::new(),
            everybody: true,
        };
        let (request, _) = self
            .repo
            .create_machine_request(&new, None, &everybody, now)
            .await
            .expect("request");
        let verdict = Verdict {
            approve: true,
            uid: "alex".into(),
            name: "Alex".into(),
            project_ids: vec!["default".into()],
            ..Verdict::default()
        };
        self.repo
            .decide_machine_request(&request.user_code, &verdict, &move || now)
            .await
            .expect("approve");
    }

    async fn stored(&self, name: &str, extra: Value) -> String {
        let (key, prefix, hash) = ember_domain::generate_api_key();
        let mut doc = json!({
            "id": name, "name": name, "slug": name, "status": "active", "key_prefix": prefix,
            "created_at": Utc::now(), "updated_at": Utc::now(),
        });
        doc.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let profile: AgentProfile = serde_json::from_value(doc).expect("agent");
        let secret = ember_domain::AgentSecret {
            agent_id: name.to_owned(),
            key_hash: hash,
            key_prefix: prefix,
            created_at: Utc::now(),
            revoked_at: None,
        };
        self.repo
            .create_agent(profile, secret)
            .await
            .expect("agent");
        key
    }

    async fn mentions(&self, key: &str) -> Vec<String> {
        let got = self.poll(key, "").await;
        let found = got["unread_mentions"].as_array().expect("mentions");
        found
            .iter()
            .map(|m| m["content"].as_str().expect("content").to_owned())
            .collect()
    }
}

// A message mentions only an agent that exists when it is posted. So the agent
// comes first, with a cursor a little ahead, and the messages on both sides.

fn soon() -> DateTime<Utc> {
    Utc::now() + Duration::milliseconds(300)
}

async fn pass(time: DateTime<Utc>) {
    while Utc::now() <= time {
        tokio::task::yield_now().await;
    }
}

/// An agent record from before the cursor.
#[tokio::test]
async fn the_cursor_starts_at_the_stored_poll_time() {
    let hub = hub();
    let polled = soon();
    let key = hub.stored("old", json!({"last_polled_at": polled})).await;
    hub.say("@old before the last poll").await;
    pass(polled).await;
    hub.say("@old after it").await;
    assert_eq!(hub.mentions(&key).await, ["@old after it"]);
}

/// After a rollback the older version has moved `last_polled_at` further.
#[tokio::test]
async fn the_later_of_both_times_starts_the_cursor() {
    let hub = hub();
    for name in ["back", "ahead"] {
        // The later one is `polled` for one agent and `read` for the other.
        let (now, later) = (Utc::now(), soon());
        let (read, polled) = if name == "back" {
            (now, later)
        } else {
            (later, now)
        };
        let times = json!({"mentions_read_at": read, "last_polled_at": polled});
        let key = hub.stored(name, times).await;
        hub.say(&format!("@{name} seen already")).await;
        pass(read.max(polled)).await;
        hub.say(&format!("@{name} new")).await;
        assert_eq!(hub.mentions(&key).await, [format!("@{name} new")]);
    }
}

#[tokio::test]
async fn a_registered_agent_gets_no_mentions() {
    let hub = hub();
    // A registered agent without the record of its machine is refused.
    hub.machine_record("m1").await;
    let machine = hub
        .stored(
            "machine",
            json!({"machine_id": "m1", "project_id": "default"}),
        )
        .await;
    let person = hub.stored("person", json!({})).await;
    let before = hub.record("machine").await;
    hub.say("@machine @person for you").await;
    assert_eq!(hub.mentions(&person).await, ["@machine @person for you"]);
    assert!(hub.mentions(&machine).await.is_empty());
    assert_eq!(hub.record("machine").await, before);
}

#[tokio::test]
async fn several_mentions_come_once() {
    let hub = hub();
    let (_, key) = hub.agent("Coder").await;
    for n in 0..3 {
        hub.say(&format!("@coder {n}")).await;
    }
    assert_eq!(hub.mentions(&key).await.len(), 3);
    assert!(hub.mentions(&key).await.is_empty());
}

/// Only the newest 50 are returned; the older ones are not sent later.
#[tokio::test]
async fn more_than_fifty_mentions_give_the_newest_fifty() {
    let hub = hub();
    let (_, key) = hub.agent("Coder").await;
    for n in 0..53 {
        hub.say(&format!("@coder {n}")).await;
    }
    let mut got = hub.mentions(&key).await;
    got.sort();
    let mut newest: Vec<String> = (3..53).map(|n| format!("@coder {n}")).collect();
    newest.sort();
    assert_eq!(got, newest);
    assert!(hub.mentions(&key).await.is_empty());
}

#[tokio::test]
async fn an_archived_project_gives_no_task() {
    let hub = hub();
    let now = Utc::now();
    hub.repo.ensure_default_project(now).await.expect("general");
    hub.repo.ensure_project_counter().await.expect("counter");
    hub.repo.record_backfill(true, now).await.expect("mark");
    let mut keys = Vec::new();
    let mut projects = Vec::new();
    for name in ["open", "shut"] {
        let new = ember_domain::NewProject {
            id: Uuid::new_v4().to_string(),
            name: name.to_owned(),
            created_by: "uid".to_owned(),
            created_at: now,
        };
        let (project, _) = hub.repo.create_project_as(new).await.expect("project");
        let key = hub.stored(name, json!({"project_id": project.id})).await;
        let task: ember_domain::Task = serde_json::from_value(json!({
            "id": name, "project_id": project.id, "thread_id": "th", "title": "k",
            "status": "queued", "max_steps": 5, "created_by": "uid",
            "created_at": Utc::now(), "updated_at": Utc::now(),
        }))
        .expect("task");
        hub.repo.create_task(task).await.expect("task");
        keys.push(key);
        projects.push(project.id);
    }
    // The task is still queued: its cleanup has not run.
    hub.repo
        .archive_project(&projects[1], None, "uid", now)
        .await
        .expect("archive");
    let tasks = async |key: &str| hub.poll(key, "").await["tasks"].as_array().unwrap().len();
    assert_eq!(tasks(&keys[0]).await, 1);
    assert_eq!(tasks(&keys[1]).await, 0);
}

/// After a rollback the stored time is the later one.
#[tokio::test]
async fn responses_show_the_later_of_presence_and_the_stored_time() {
    let hub = hub();
    let ahead = "2999-01-01T00:00:00Z";
    let key = hub.stored("coder", json!({"last_polled_at": ahead})).await;
    hub.poll(&key, "").await;
    assert_eq!(
        time(&hub.listed("coder").await),
        ahead.parse::<DateTime<Utc>>().unwrap()
    );
    for action in ["rotate-key", "revoke"] {
        let uri = format!("/api/v1/agents/coder/{action}");
        let got = hub.person(Method::POST, &uri, Value::Null).await;
        let agent = got.get("agent").unwrap_or(&got);
        assert_eq!(
            time(&agent["last_polled_at"]),
            ahead.parse::<DateTime<Utc>>().unwrap(),
            "{action}"
        );
    }
}
