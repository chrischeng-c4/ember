//! Which project an agent or a person can reach (`docs/design/projects.md`,
//! sections 3.2, 4 and 6). The API has no projects endpoint yet, so the tests
//! store the second project and its content with the repository functions.

#[path = "../../ember-infra/src/test_wait.rs"]
mod test_wait;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use ember_api::{AppState, router};
use ember_domain::{
    AgentProfile, AgentSecret, AgentStatus, ArtifactMeta, DomainError, INLINE_CONTENT_LIMIT_BYTES,
    MemoryEntry, MemoryScope, Message, MessageRole, NewProject, RegisterRequest, Task, TaskStatus,
    Thread, ThreadStatus,
    enrollment::{Allowlist, NewMachineRequest, Verdict},
};
use ember_infra::{
    AgentAuth, ArtifactStore, EmberInfra, EmberRuntimeConfig, FirestoreRepository, HumanAuth,
    InMemoryRepository, LocalArtifactStore, ProjectStore, RecordingNotifier, Repository,
};
use serde_json::{Value, json};
use test_wait::within;
use tower::ServiceExt;
use uuid::Uuid;

/// The id of the second project.
const OTHER: &str = "6f1d9c2a-0b7e-4a53-9a1f-2f4c8d5e7b10";
const PERSON: &str = "demo-user-a";
const PREFIXES: [&str; 2] = ["/api/v1", "/api"];

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// Counts how often the content of a file is read.
struct CountingFiles {
    inner: LocalArtifactStore,
    reads: AtomicUsize,
    metas: AtomicUsize,
}

#[async_trait]
impl ArtifactStore for CountingFiles {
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
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.get(artifact_id).await
    }

    async fn meta(&self, artifact_id: &str) -> Result<ArtifactMeta, DomainError> {
        self.metas.fetch_add(1, Ordering::SeqCst);
        self.inner.meta(artifact_id).await
    }

    async fn signed_download_url(&self, artifact_id: &str) -> Result<Option<String>, DomainError> {
        self.inner.signed_download_url(artifact_id).await
    }
}

struct Agent {
    id: String,
    slug: String,
    key: String,
}

struct Fixture {
    app: Router,
    repo: Arc<dyn Repository>,
    files: Arc<CountingFiles>,
    notifier: Arc<RecordingNotifier>,
    data_dir: PathBuf,
    person: String,
    /// In General.
    mine: Agent,
    /// In the other project.
    theirs: Agent,
    my_thread: String,
    their_thread: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

#[derive(Debug, PartialEq)]
struct Reply {
    status: StatusCode,
    headers: BTreeMap<String, Vec<String>>,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not json: {}", self.body))
    }

    /// The reply with every mention of `id` taken out.
    fn without(mut self, id: &str) -> Self {
        self.body = self.body.replace(id, "{id}");
        self
    }
}

fn b64url(input: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(input)
}

fn jwt(project_id: &str, uid: &str) -> String {
    let now = Utc::now().timestamp();
    let payload = json!({
        "iss": format!("https://securetoken.google.com/{project_id}"),
        "aud": project_id, "sub": uid, "iat": now, "auth_time": now, "exp": now + 3600,
        "email": format!("{uid}@ember.local"), "email_verified": true,
    });
    format!(
        "{}.{}.",
        b64url(r#"{"alg":"none","typ":"JWT"}"#),
        b64url(&payload.to_string())
    )
}

fn id() -> String {
    Uuid::new_v4().to_string()
}

impl Fixture {
    async fn memory() -> Self {
        let repo = Arc::new(InMemoryRepository::new());
        Self::on("demo-ember", repo.clone(), repo.as_ref()).await
    }

    async fn firestore() -> (Self, FirestoreRepository) {
        let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
        let database = std::env::var("E2E_DATABASE").unwrap_or_else(|_| "(default)".to_owned());
        // A project of its own, so that runs do not see each other's data.
        let project_id = format!("demo-pa-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let repo = FirestoreRepository::connect(project_id.clone(), &database, Some(&host))
            .await
            .expect("connect");
        let fixture = Self::on(&project_id, Arc::new(repo.clone()), &repo).await;
        (fixture, repo)
    }

    async fn on(project_id: &str, repo: Arc<dyn Repository>, projects: &dyn ProjectStore) -> Self {
        let data_dir = std::env::temp_dir().join(format!("ember-project-test-{}", id()));
        let files = Arc::new(CountingFiles {
            inner: LocalArtifactStore::new(&data_dir),
            reads: AtomicUsize::new(0),
            metas: AtomicUsize::new(0),
        });
        let allowed = vec![PERSON.to_owned()];
        let config = EmberRuntimeConfig {
            project_id: project_id.to_owned(),
            region: "asia-east1".to_owned(),
            allowed_uids: allowed.clone(),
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
        let notifier = Arc::new(RecordingNotifier::new());
        let client_config = config.client_config();
        let infra = EmberInfra {
            config,
            repo: repo.clone(),
            artifacts: files.clone(),
            push: notifier.clone(),
            human_auth: HumanAuth::new(project_id, &allowed, true).expect("human auth"),
            agent_auth: AgentAuth::new(),
            client_config,
        };
        projects
            .create_project(NewProject {
                id: OTHER.to_owned(),
                name: "Atlas website".to_owned(),
                created_by: PERSON.to_owned(),
                created_at: Utc::now(),
            })
            .await
            .expect("second project");

        let mut fixture = Self {
            app: router(Arc::new(AppState::from_infra(infra)), None),
            repo,
            files,
            notifier,
            data_dir,
            person: jwt(project_id, PERSON),
            mine: Agent {
                id: String::new(),
                slug: String::new(),
                key: String::new(),
            },
            theirs: Agent {
                id: String::new(),
                slug: String::new(),
                key: String::new(),
            },
            my_thread: String::new(),
            their_thread: String::new(),
        };
        fixture.mine = fixture.agent("general-bot", "default").await;
        fixture.theirs = fixture.agent("atlas-bot", OTHER).await;
        fixture.my_thread = fixture.thread("default").await;
        fixture.their_thread = fixture.thread(OTHER).await;
        fixture
    }

    /// Stores an agent with the given slug, past the rules for new ones.
    async fn agent(&self, slug: &str, project: &str) -> Agent {
        let (key, key_prefix, key_hash) = ember_domain::generate_api_key();
        let now = Utc::now();
        let agent_id = id();
        let profile = AgentProfile {
            id: agent_id.clone(),
            project_id: project.to_owned(),
            name: slug.to_owned(),
            slug: slug.to_owned(),
            description: String::new(),
            capabilities: Vec::new(),
            status: AgentStatus::Active,
            key_prefix: key_prefix.clone(),
            last_polled_at: None,
            created_at: now,
            updated_at: now,
            revoked_at: None,
            mentions_read_at: None,
            machine_id: None,
            created_by: None,
            key_version: None,
            registration: Default::default(),
        };
        let secret = AgentSecret {
            agent_id: agent_id.clone(),
            key_hash,
            key_prefix,
            created_at: now,
            revoked_at: None,
        };
        self.repo
            .create_agent(profile, secret)
            .await
            .expect("agent");
        Agent {
            id: agent_id,
            slug: slug.to_owned(),
            key,
        }
    }

    async fn thread(&self, project: &str) -> String {
        let now = Utc::now();
        let thread = Thread {
            id: id(),
            project_id: project.to_owned(),
            title: "Thread".to_owned(),
            participants: vec![PERSON.to_owned()],
            active_agent_id: None,
            status: ThreadStatus::Open,
            last_message_at: None,
            last_message_preview: None,
            unread_by: BTreeMap::new(),
            created_by: PERSON.to_owned(),
            created_at: now,
            updated_at: now,
        };
        self.repo.create_thread(thread).await.expect("thread").id
    }

    async fn request(
        &self,
        method: &Method,
        uri: &str,
        bearer: &str,
        headers: &[(&str, &str)],
        body: Option<String>,
    ) -> Reply {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header("authorization", format!("Bearer {bearer}"));
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let body = match body {
            Some(text) => {
                builder = builder.header("content-type", "application/json");
                Body::from(text)
            }
            None => Body::empty(),
        };
        let response = self
            .app
            .clone()
            .oneshot(builder.body(body).expect("request"))
            .await
            .expect("reply");
        let status = response.status();
        let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, value) in response.headers() {
            headers
                .entry(name.as_str().to_owned())
                .or_default()
                .push(String::from_utf8_lossy(value.as_bytes()).into_owned());
        }
        let body = to_bytes(response.into_body(), 10 * 1024 * 1024)
            .await
            .expect("body");
        Reply {
            status,
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
        }
    }

    async fn send(&self, method: Method, uri: &str, bearer: &str, body: Option<Value>) -> Reply {
        let body = body.map(|v| v.to_string());
        self.request(&method, uri, bearer, &[], body).await
    }

    async fn get(&self, uri: &str, bearer: &str) -> Reply {
        self.send(Method::GET, uri, bearer, None).await
    }

    async fn post(&self, uri: &str, bearer: &str, body: Value) -> Reply {
        self.send(Method::POST, uri, bearer, Some(body)).await
    }

    async fn created(&self, uri: &str, bearer: &str, body: Value) -> String {
        let reply = self.post(uri, bearer, body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{uri}: {}", reply.body);
        reply.json()["id"].as_str().expect("id").to_owned()
    }

    async fn task(&self, thread: &str) -> String {
        let body = json!({"thread_id": thread, "title": "Task"});
        self.created("/api/v1/tasks", &self.person, body).await
    }

    /// A task that `agent` has claimed.
    async fn running_task(&self, thread: &str, agent: &Agent) -> String {
        let task = self.task(thread).await;
        let uri = format!("/api/v1/agent/tasks/{task}/claim");
        let reply = self.send(Method::POST, &uri, &agent.key, None).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        task
    }

    async fn file(&self, bearer: &str) -> String {
        self.created("/api/v1/artifacts", bearer, json!({"a": 1}))
            .await
    }

    async fn note(&self, bearer: &str, title: &str) -> String {
        let body = json!({"scope": "shared", "title": title, "summary": "s"});
        self.created("/api/v1/memories", bearer, body).await
    }

    /// Everything that a request can write, without the poll time of agents.
    async fn stored(&self) -> Value {
        let mut agents = self.repo.list_agents().await.expect("agents");
        for agent in &mut agents {
            agent.last_polled_at = None;
            agent.updated_at = agent.created_at;
        }
        let mut threads = self.repo.list_threads().await.expect("threads");
        threads.sort_by(|a, b| a.id.cmp(&b.id));
        let mut messages = Vec::new();
        for thread in &threads {
            messages.extend(self.repo.list_messages(&thread.id, 0).await.expect("list"));
        }
        let mut tasks = self.repo.list_tasks(None, None).await.expect("tasks");
        tasks.sort_by(|a, b| a.id.cmp(&b.id));
        let memories = self.get("/api/v1/memories", &self.person).await.json();
        let files: BTreeSet<String> = std::fs::read_dir(self.data_dir.join("artifacts"))
            .map(|dir| {
                dir.map(|entry| {
                    entry
                        .expect("entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect()
            })
            .unwrap_or_default();
        json!({
            "agents": agents, "threads": threads, "messages": messages, "tasks": tasks,
            "memories": memories, "files": files,
            "pushes": self.notifier.recorded().await.len(),
        })
    }
}

// ---------------------------------------------------------------------------
// The list of agent routes
// ---------------------------------------------------------------------------

/// Every route that an agent key opens, with a body that the route accepts.
/// `the_route_list_is_complete` fails for a route that is not listed here.
const AGENT_ROUTES: &[(&str, &str)] = &[
    ("GET", "/agent/me"),
    ("GET", "/agents/me"),
    ("GET", "/agent/poll"),
    ("GET", "/agents/me/poll"),
    ("POST", "/agent/tasks/{id}/claim"),
    ("POST", "/tasks/{id}/claim"),
    ("POST", "/agent/tasks/{id}/checkpoint"),
    ("POST", "/tasks/{id}/checkpoint"),
    ("POST", "/agent/tasks/{id}/ask-approval"),
    ("POST", "/tasks/{id}/ask-approval"),
    ("POST", "/agent/tasks/{id}/complete"),
    ("POST", "/tasks/{id}/complete"),
    ("POST", "/agent/tasks/{id}/fail"),
    ("POST", "/tasks/{id}/fail"),
    ("POST", "/agent/threads/{id}/messages"),
    ("POST", "/artifacts"),
    ("GET", "/artifacts/{id}"),
    ("GET", "/memories"),
    ("POST", "/memories"),
    ("DELETE", "/memories/{id}"),
];

fn body_for(method: &str, path: &str) -> Option<Value> {
    if method != "POST" {
        return None;
    }
    let body = if path.ends_with("/claim") {
        json!({"lease_secs": 60})
    } else if path.ends_with("/checkpoint") {
        json!({"checkpoint_state": {"project_id": "kept"}})
    } else if path.ends_with("/ask-approval") {
        json!({"summary": "s", "action_type": "a", "payload": {"project_id": "kept"}})
    } else if path.ends_with("/complete") {
        json!({"result_summary": "done"})
    } else if path.ends_with("/fail") {
        json!({"error_msg": "broken"})
    } else if path.ends_with("/messages") {
        json!({"content": "hello"})
    } else if path == "/memories" {
        json!({"scope": "shared", "title": "t", "summary": "s"})
    } else {
        json!({"a": 1})
    };
    Some(body)
}

/// The routes of `router.rs`, read from its source, so that a new one is seen.
fn routes_in_source() -> BTreeSet<(String, String)> {
    let source = include_str!("../src/router.rs");
    assert!(!source.contains("route_service") && !source.contains(".fallback"));
    let mut found = BTreeSet::new();
    for piece in source.split(".route(").skip(1) {
        let mut depth = 1;
        let end = piece
            .char_indices()
            .find(|(_, c)| {
                depth += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                depth == 0
            })
            .expect("closing paren")
            .0;
        let call = &piece[..end];
        let path = call.split('"').nth(1).expect("a literal path");
        let mut methods = 0;
        for method in ["get", "post", "put", "patch", "delete"] {
            if call.contains(&format!("{method}(")) {
                found.insert((method.to_ascii_uppercase(), path.to_owned()));
                methods += 1;
            }
        }
        assert!(methods > 0, "no method found for {path}");
    }
    assert!(found.len() > AGENT_ROUTES.len());
    found
}

#[tokio::test]
async fn the_route_list_is_complete() {
    let f = Fixture::memory().await;
    let mut open_to_agents = BTreeSet::new();
    for (method, path) in routes_in_source() {
        // These two ask for no credential at all.
        if path == "/healthz" || path == "/config" {
            continue;
        }
        let uri = format!("/api/v1{}", path.replace("{id}", "x"));
        let method_value: Method = method.parse().expect("method");
        let reply = f
            .send(method_value, &uri, &f.mine.key, body_for(&method, &path))
            .await;
        if reply.status != StatusCode::UNAUTHORIZED {
            open_to_agents.insert((method, path));
        }
    }
    let listed: BTreeSet<(String, String)> = AGENT_ROUTES
        .iter()
        .map(|(method, path)| ((*method).to_owned(), (*path).to_owned()))
        .collect();
    assert_eq!(open_to_agents, listed);
}

// ---------------------------------------------------------------------------
// A foreign object and an absent one (section 4.2)
// ---------------------------------------------------------------------------

/// Sends the request for `foreign` and for an id that does not exist. Both get
/// the same reply, and neither writes anything.
async fn same_as_absent(
    f: &Fixture,
    what: &str,
    method: Method,
    foreign: &str,
    status: StatusCode,
    request: impl Fn(&str) -> (String, Option<Value>),
) {
    let absent = id();
    let before = f.stored().await;
    let mut replies = Vec::new();
    for object in [foreign, absent.as_str()] {
        let (uri, body) = request(object);
        let reply = f.send(method.clone(), &uri, &f.mine.key, body).await;
        replies.push(reply.without(object));
    }
    assert_eq!(replies[0].status, status, "{what}: {}", replies[0].body);
    assert_eq!(replies[0], replies[1], "{what}");
    assert_eq!(f.stored().await, before, "{what} wrote something");
}

async fn foreign_tasks_look_absent(f: &Fixture) {
    let queued = f.task(&f.their_thread).await;
    let running = f.running_task(&f.their_thread, &f.theirs).await;
    for prefix in PREFIXES {
        for &(method, path) in AGENT_ROUTES {
            if !path.contains("/tasks/{id}/") {
                continue;
            }
            for task in [&queued, &running] {
                let what = format!("{prefix}{path}");
                same_as_absent(
                    f,
                    &what,
                    method.parse().expect("method"),
                    task,
                    StatusCode::NOT_FOUND,
                    |task| {
                        let uri = format!("{prefix}{}", path.replace("{id}", task));
                        (uri, body_for(method, path))
                    },
                )
                .await;
            }
        }
    }
}

async fn foreign_threads_files_and_memories_look_absent(f: &Fixture) {
    let their_task = f.task(&f.their_thread).await;
    let their_file = f.file(&f.theirs.key).await;
    let their_note = f.note(&f.theirs.key, "theirs").await;
    let my_task = f.running_task(&f.my_thread, &f.mine).await;
    let mine = &f.my_thread;
    for prefix in PREFIXES {
        let messages = |thread: &str| format!("{prefix}/agent/threads/{thread}/messages");
        same_as_absent(
            f,
            "message to a thread",
            Method::POST,
            &f.their_thread,
            StatusCode::NOT_FOUND,
            |thread| (messages(thread), Some(json!({"content": "hi"}))),
        )
        .await;
        // Long enough to be stored as a file, which must not happen either.
        let long = "x".repeat(INLINE_CONTENT_LIMIT_BYTES + 1);
        same_as_absent(
            f,
            "long message to a thread",
            Method::POST,
            &f.their_thread,
            StatusCode::NOT_FOUND,
            |thread| (messages(thread), Some(json!({"content": long}))),
        )
        .await;
        same_as_absent(
            f,
            "task_id of a message",
            Method::POST,
            &their_task,
            StatusCode::BAD_REQUEST,
            |task| {
                (
                    messages(mine),
                    Some(json!({"content": "hi", "task_id": task})),
                )
            },
        )
        .await;
        same_as_absent(
            f,
            "attachment",
            Method::POST,
            &their_file,
            StatusCode::BAD_REQUEST,
            |file| {
                let attached = json!([{"artifact_id": file, "filename": "f",
                    "content_type": "t", "size_bytes": 1}]);
                let body = json!({"content": "hi", "attachments": attached});
                (messages(mine), Some(body))
            },
        )
        .await;
        same_as_absent(
            f,
            "artifact_ids of a completed task",
            Method::POST,
            &their_file,
            StatusCode::BAD_REQUEST,
            |file| {
                let body = json!({"result_summary": "done", "artifact_ids": [file]});
                let uri = format!("{prefix}/agent/tasks/{my_task}/complete?post_to_thread=true");
                (uri, Some(body))
            },
        )
        .await;
        same_as_absent(
            f,
            "download",
            Method::GET,
            &their_file,
            StatusCode::NOT_FOUND,
            |file| (format!("{prefix}/artifacts/{file}"), None),
        )
        .await;
        // Also with a source thread that does not fit: the memory comes first.
        for source in [None, Some(f.their_thread.as_str())] {
            same_as_absent(
                f,
                "change of a memory",
                Method::POST,
                &their_note,
                StatusCode::NOT_FOUND,
                |note| {
                    let body = json!({"id": note, "scope": "shared", "title": "t",
                        "summary": "s", "source_thread_id": source});
                    (format!("{prefix}/memories"), Some(body))
                },
            )
            .await;
        }
        same_as_absent(
            f,
            "delete of a memory",
            Method::DELETE,
            &their_note,
            StatusCode::NOT_FOUND,
            |note| (format!("{prefix}/memories/{note}"), None),
        )
        .await;
        same_as_absent(
            f,
            "source thread of a memory",
            Method::POST,
            &f.their_thread,
            StatusCode::BAD_REQUEST,
            |thread| {
                let body = json!({"scope": "shared", "title": "t", "summary": "s",
                    "source_thread_id": thread});
                (format!("{prefix}/memories"), Some(body))
            },
        )
        .await;
        same_as_absent(
            f,
            "memories of another agent",
            Method::GET,
            &f.theirs.id,
            StatusCode::OK,
            |agent| (format!("{prefix}/memories?scope=agent:{agent}"), None),
        )
        .await;
    }
}

async fn another_private_memory_looks_absent(f: &Fixture) {
    // The same project: the agent cannot see it, so it cannot change it.
    let colleague = f.agent("colleague", "default").await;
    let body = json!({"scope": {"agent": colleague.id}, "title": "private", "summary": "s"});
    let note = f.created("/api/v1/memories", &colleague.key, body).await;
    same_as_absent(
        f,
        "private memory",
        Method::POST,
        &note,
        StatusCode::NOT_FOUND,
        |note| {
            let body = json!({"id": note, "scope": "shared", "title": "t", "summary": "s"});
            ("/api/v1/memories".to_owned(), Some(body))
        },
    )
    .await;
}

async fn files_of_another_project_are_never_read(f: &Fixture) {
    let file = f.file(&f.theirs.key).await;
    let task = f.running_task(&f.my_thread, &f.mine).await;
    let attached = json!([{"artifact_id": file, "filename": "f",
        "content_type": "t", "size_bytes": 1}]);
    f.get(&format!("/api/v1/artifacts/{file}"), &f.mine.key)
        .await;
    let uri = format!("/api/v1/agent/threads/{}/messages", f.my_thread);
    f.post(
        &uri,
        &f.mine.key,
        json!({"content": "x", "attachments": attached}),
    )
    .await;
    let uri = format!("/api/v1/agent/tasks/{task}/complete");
    let body = json!({"result_summary": "done", "artifact_ids": [file]});
    f.post(&uri, &f.mine.key, body).await;
    assert_eq!(f.files.reads.load(Ordering::SeqCst), 0);

    // Its own agent and a person still get it.
    for bearer in [&f.theirs.key, &f.person] {
        let reply = f.get(&format!("/api/v1/artifacts/{file}"), bearer).await;
        assert_eq!(reply.status, StatusCode::OK);
    }
}

// ---------------------------------------------------------------------------
// Lists
// ---------------------------------------------------------------------------

fn ids(list: &Value) -> Vec<String> {
    list.as_array()
        .expect("list")
        .iter()
        .map(|entry| entry["id"].as_str().expect("id").to_owned())
        .collect()
}

fn old_message(thread: &str, mentions: &[&str]) -> Message {
    Message {
        id: id(),
        thread_id: thread.to_owned(),
        role: MessageRole::Human,
        author_id: PERSON.to_owned(),
        author_name: "A".to_owned(),
        mentions: mentions.iter().map(|m| (*m).to_owned()).collect(),
        content: "text".to_owned(),
        content_offloaded: false,
        attachments: Vec::new(),
        task_id: None,
        created_at: Utc::now(),
    }
}

async fn the_poll_shows_only_the_own_project(f: &Fixture) {
    let mine = f.task(&f.my_thread).await;
    let _unassigned = f.task(&f.their_thread).await;
    // Stored before the checks: assigned to an agent of another project.
    let stray = f.task(&f.their_thread).await;
    let mut stray_task: Task = f.repo.get_task(&stray).await.expect("task");
    stray_task.id = id();
    stray_task.assigned_agent_id = Some(f.mine.id.clone());
    f.repo.create_task(stray_task).await.ok();

    for prefix in PREFIXES {
        let old_mine = old_message(&f.my_thread, &[&f.mine.slug]);
        let old_theirs = old_message(&f.their_thread, &[&f.mine.slug]);
        f.repo
            .append_message(old_mine.clone(), &[])
            .await
            .expect("m");
        f.repo.append_message(old_theirs, &[]).await.expect("m");
        let reply = f.get(&format!("{prefix}/agent/poll"), &f.mine.key).await;
        let poll = reply.json();
        assert_eq!(ids(&poll["tasks"]), vec![mine.clone()], "{prefix}");
        assert!(ids(&poll["unread_mentions"]).contains(&old_mine.id));
        for message in poll["unread_mentions"].as_array().expect("list") {
            assert_eq!(message["thread_id"], f.my_thread.as_str(), "{prefix}");
        }
    }
}

async fn memories_are_filtered_before_the_limit(f: &Fixture) {
    for n in 0..5 {
        f.note(&f.mine.key, &format!("mine {n}")).await;
    }
    for n in 0..5 {
        f.note(&f.theirs.key, &format!("theirs {n}")).await;
    }
    for prefix in PREFIXES {
        let reply = f
            .get(&format!("{prefix}/memories?limit=5"), &f.mine.key)
            .await;
        let entries: Vec<MemoryEntry> = serde_json::from_str(&reply.body).expect("entries");
        assert_eq!(entries.len(), 5);
        assert!(entries.iter().all(|e| e.title.starts_with("mine")));
    }
    let everything = f.get("/api/v1/memories", &f.person).await;
    assert_eq!(ids(&everything.json()).len(), 10);
}

// ---------------------------------------------------------------------------
// The project in replies
// ---------------------------------------------------------------------------

async fn an_agent_sees_its_own_project(f: &Fixture) {
    for prefix in PREFIXES {
        for path in ["/agent/me", "/agents/me"] {
            let reply = f.get(&format!("{prefix}{path}"), &f.theirs.key).await;
            let me = reply.json();
            assert_eq!(
                me["project"],
                json!({"id": OTHER, "name": "Atlas website",
                    "slug": "atlas-website", "status": "active"}),
                "{prefix}{path}"
            );
            assert_eq!(me["id"], f.theirs.id.as_str());
        }
        // General exists before its document does.
        let poll = f.get(&format!("{prefix}/agent/poll"), &f.mine.key).await;
        assert_eq!(
            poll.json()["project"],
            json!({"id": "default", "name": "General", "slug": "general", "status": "active"})
        );
    }
}

// ---------------------------------------------------------------------------
// The shared input step (section 4.1, rule 4)
// ---------------------------------------------------------------------------

async fn an_agent_cannot_name_another_project(f: &Fixture) {
    let my_task = f.task(&f.my_thread).await;
    let my_file = f.file(&f.mine.key).await;
    let my_note = f.note(&f.mine.key, "kept").await;
    for prefix in PREFIXES {
        for &(method, path) in AGENT_ROUTES {
            let object = if path.starts_with("/artifacts/") {
                &my_file
            } else if path.starts_with("/memories/") {
                &my_note
            } else if path.contains("/threads/") {
                &f.my_thread
            } else {
                &my_task
            };
            let uri = format!("{prefix}{}", path.replace("{id}", object));
            let method_value: Method = method.parse().expect("method");
            let body = body_for(method, path).map(|b| b.to_string());
            let before = f.stored().await;

            let mut attempts = Vec::new();
            for query in [
                format!("project_id={OTHER}"),
                "project_id=".to_owned(),
                format!("project_id=default&project_id={OTHER}"),
                format!("project%5Fid={OTHER}"),
            ] {
                attempts.push((format!("{uri}?{query}"), Vec::new(), body.clone()));
            }
            attempts.push((uri.clone(), vec![("x-ember-project", OTHER)], body.clone()));
            // The body of an upload is the file itself.
            if method == "POST" && path != "/artifacts" {
                for value in [
                    json!(OTHER),
                    json!("no-such-project"),
                    json!(null),
                    json!(7),
                ] {
                    let mut with = body_for(method, path).expect("body");
                    with["project_id"] = value;
                    attempts.push((uri.clone(), Vec::new(), Some(with.to_string())));
                }
            }
            for (uri, headers, body) in attempts {
                let reply = f
                    .request(&method_value, &uri, &f.mine.key, &headers, body.clone())
                    .await;
                assert_eq!(
                    (reply.status, reply.json()["code"].clone()),
                    (StatusCode::BAD_REQUEST, json!("INVALID_INPUT")),
                    "{method} {uri} {headers:?} {body:?}"
                );
            }
            assert_eq!(f.stored().await, before, "{method} {uri} wrote something");
        }
    }

    // Its own project is accepted, on every route.
    for prefix in PREFIXES {
        for &(method, path) in AGENT_ROUTES {
            let file = f.file(&f.mine.key).await;
            let note = f.note(&f.mine.key, "n").await;
            let task = if path.ends_with("/claim") {
                f.task(&f.my_thread).await
            } else {
                f.running_task(&f.my_thread, &f.mine).await
            };
            let object = if path.starts_with("/artifacts/") {
                &file
            } else if path.starts_with("/memories/") {
                &note
            } else if path.contains("/threads/") {
                &f.my_thread
            } else {
                &task
            };
            let uri = format!(
                "{prefix}{}?project_id=default",
                path.replace("{id}", object)
            );
            let body = body_for(method, path).map(|mut body| {
                if path != "/artifacts" {
                    body["project_id"] = json!("default");
                }
                body.to_string()
            });
            let headers = [("x-ember-project", "default")];
            let method_value: Method = method.parse().expect("method");
            let reply = f
                .request(&method_value, &uri, &f.mine.key, &headers, body)
                .await;
            assert!(reply.status.is_success(), "{method} {uri}: {}", reply.body);
        }
    }

    // What a file contains is not looked at.
    let content = json!({"project_id": OTHER}).to_string();
    let reply = f
        .request(
            &Method::POST,
            "/api/v1/artifacts",
            &f.mine.key,
            &[],
            Some(content.clone()),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let file = reply.json()["id"].as_str().expect("id").to_owned();
    let download = f
        .get(&format!("/api/v1/artifacts/{file}"), &f.mine.key)
        .await;
    assert_eq!(download.body, content);
}

// ---------------------------------------------------------------------------
// People (section 3.2)
// ---------------------------------------------------------------------------

async fn a_person_cannot_attach_across_projects(f: &Fixture) {
    let foreign = f.file(&f.theirs.key).await;
    let uri = format!("/api/v1/threads/{}/messages", f.my_thread);
    let before = f.stored().await;
    let mut replies = Vec::new();
    for file in [foreign, id()] {
        let attached = json!([{"artifact_id": file, "filename": "f",
            "content_type": "t", "size_bytes": 1}]);
        // Long enough to be stored as a file of its own, which must not happen.
        let body = json!({"content": "x".repeat(300 * 1024), "attachments": attached,
            "dispatch_task": {}});
        let reply = f.post(&uri, &f.person, body).await;
        replies.push(reply.without(&file));
    }
    assert_eq!(
        replies[0].status,
        StatusCode::BAD_REQUEST,
        "{}",
        replies[0].body
    );
    assert_eq!(replies[0], replies[1]);
    assert_eq!(f.stored().await, before);

    let own = f.file(&f.person).await;
    let attached = json!([{"artifact_id": own, "filename": "as sent",
        "content_type": "t", "size_bytes": 1, "gcs_uri": null}]);
    let body = json!({"content": "x", "attachments": attached});
    let reply = f.post(&uri, &f.person, body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(reply.json()["attachments"], attached);
}

async fn refused(f: &Fixture, method: Method, uri: &str, body: Value) {
    let before = f.stored().await;
    let reply = f.send(method, uri, &f.person, Some(body.clone())).await;
    assert_eq!(
        (reply.status, reply.json()["code"].clone()),
        (StatusCode::CONFLICT, json!("AGENT_NOT_IN_PROJECT")),
        "{uri} {body}"
    );
    assert_eq!(f.stored().await, before, "{uri} wrote something");
}

async fn a_person_cannot_assign_across_projects(f: &Fixture) {
    let thread = f.my_thread.clone();
    let messages = format!("/api/v1/threads/{thread}/messages");
    for agent in [f.theirs.id.clone(), id()] {
        let body = json!({"thread_id": thread, "title": "T", "assigned_agent_id": agent});
        refused(f, Method::POST, "/api/v1/tasks", body).await;
        let body = json!({"content": "x".repeat(300 * 1024),
            "dispatch_task": {"assigned_agent_id": agent}});
        refused(f, Method::POST, &messages, body).await;
        let body = json!({"title": "T", "active_agent_id": agent});
        refused(f, Method::POST, "/api/v1/threads", body).await;
        let body = json!({"title": "renamed", "active_agent_id": agent});
        refused(f, Method::PATCH, &format!("/api/v1/threads/{thread}"), body).await;
    }

    let body = json!({"thread_id": thread, "title": "T", "assigned_agent_id": f.mine.id});
    f.created("/api/v1/tasks", &f.person, body).await;
    let body = json!({"title": "T", "active_agent_id": f.mine.id});
    f.created("/api/v1/threads", &f.person, body).await;

    // A thread that does not exist is reported first.
    let body = json!({"thread_id": id(), "title": "T", "assigned_agent_id": f.theirs.id});
    let reply = f.post("/api/v1/tasks", &f.person, body).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

async fn a_person_names_a_source_thread_of_the_memory_project(f: &Fixture) {
    let note = |thread: &str, scope: Value| json!({"scope": scope, "title": "t", "summary": "s", "source_thread_id": thread});
    let their_scope = json!({"agent": f.theirs.id});
    let before = f.stored().await;
    for thread in [f.their_thread.clone(), id()] {
        let reply = f
            .post(
                "/api/v1/memories",
                &f.person,
                note(&thread, json!("shared")),
            )
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    }
    let body = note(&f.my_thread, their_scope.clone());
    let reply = f.post("/api/v1/memories", &f.person, body).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    assert_eq!(f.stored().await, before);

    let body = note(&f.their_thread, their_scope);
    f.created("/api/v1/memories", &f.person, body).await;

    // A change keeps the project of the memory, and is checked against it.
    let theirs = f.note(&f.theirs.key, "theirs").await;
    let mut body = note(&f.their_thread, json!("shared"));
    body["id"] = json!(theirs);
    f.created("/api/v1/memories", &f.person, body.clone()).await;
    body["source_thread_id"] = json!(f.my_thread);
    let reply = f.post("/api/v1/memories", &f.person, body).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
}

// ---------------------------------------------------------------------------
// Mentions and reserved words (sections 4.3 and 6)
// ---------------------------------------------------------------------------

/// Posts as a person and returns the message.
async fn say(f: &Fixture, thread: &str, body: Value) -> Value {
    let uri = format!("/api/v1/threads/{thread}/messages");
    let reply = f.post(&uri, &f.person, body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    reply.json()
}

async fn assignee(f: &Fixture, message: &Value) -> Option<String> {
    let task = message["task_id"].as_str().expect("task");
    f.repo.get_task(task).await.expect("task").assigned_agent_id
}

async fn only_agents_of_the_thread_are_mentioned(f: &Fixture) {
    let text = format!("@{} @{} @nobody hi", f.theirs.slug, f.mine.slug);
    let message = say(
        f,
        &f.my_thread,
        json!({"content": text, "dispatch_task": {}}),
    )
    .await;
    assert_eq!(message["mentions"], json!([f.mine.slug]));
    assert_eq!(message["content"], text.as_str());
    assert_eq!(assignee(f, &message).await, Some(f.mine.id.clone()));

    let text = format!("@{} hi", f.theirs.slug);
    let message = say(
        f,
        &f.my_thread,
        json!({"content": text, "dispatch_task": {}}),
    )
    .await;
    assert_eq!(message["mentions"], json!([]));
    assert_eq!(assignee(f, &message).await, None);

    // An agent gets the same reply for a foreign slug and an unknown one.
    let uri = format!("/api/v1/agent/threads/{}/messages", f.my_thread);
    for slug in [f.theirs.slug.as_str(), "nobody"] {
        let reply = f
            .post(&uri, &f.mine.key, json!({"content": format!("@{slug}")}))
            .await;
        assert_eq!(reply.json()["mentions"], json!([]), "{slug}");
    }

    // A result that is posted to the thread follows the same rule.
    let task = f.running_task(&f.my_thread, &f.mine).await;
    let uri = format!("/api/v1/agent/tasks/{task}/complete?post_to_thread=true");
    let text = format!("@{} @{}", f.theirs.slug, f.mine.slug);
    f.post(&uri, &f.mine.key, json!({"result_summary": text}))
        .await;
    let messages = f.repo.list_messages(&f.my_thread, 0).await.expect("list");
    let posted = messages
        .iter()
        .find(|m| m.task_id.as_deref() == Some(task.as_str()))
        .expect("posted");
    assert_eq!(posted.mentions, vec![f.mine.slug.clone()]);
}

async fn at_most_twenty_slugs_are_looked_up(f: &Fixture) {
    let others: Vec<String> = (0..19).map(|n| format!("@nobody-{n}")).collect();
    let others = others.join(" ");
    let last = format!("{others} @here @{}", f.mine.slug);
    let message = say(f, &f.my_thread, json!({"content": last})).await;
    assert_eq!(message["mentions"], json!([f.mine.slug]), "the 20th slug");
    let beyond = format!("{others} @one-more @{}", f.mine.slug);
    let message = say(f, &f.my_thread, json!({"content": beyond})).await;
    assert_eq!(message["mentions"], json!([]), "the 21st slug");
}

async fn reserved_words_call_nobody(f: &Fixture) {
    for name in ["All", "EVERYONE", "Here!", "system", " Ember "] {
        let before = f.stored().await;
        let reply = f
            .post("/api/v1/agents", &f.person, json!({"name": name}))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{name}");
        assert!(
            reply
                .body
                .contains("This name is reserved. Choose another name."),
            "{}",
            reply.body
        );
        assert_eq!(f.stored().await, before);
    }
    let reply = f
        .post("/api/v1/agents", &f.person, json!({"name": "Here Bot"}))
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);

    // One that exists already keeps its key and tasks.
    for word in ["all", "everyone", "here", "system", "ember"] {
        let agent = f.agent(word, "default").await;
        let old = old_message(&f.my_thread, &[word]);
        f.repo.append_message(old, &[]).await.expect("message");
        let body = json!({"content": format!("@{word} go"), "dispatch_task": {}});
        let message = say(f, &f.my_thread, body).await;
        assert_eq!(message["mentions"], json!([]), "{word}");
        assert_eq!(assignee(f, &message).await, None, "{word}");

        let body = json!({"thread_id": f.my_thread, "title": "T",
            "assigned_agent_id": agent.id});
        let task = f.created("/api/v1/tasks", &f.person, body).await;
        let poll = f.get("/api/v1/agent/poll", &agent.key).await.json();
        assert!(ids(&poll["tasks"]).contains(&task), "{word}");
        assert_eq!(poll["unread_mentions"], json!([]), "{word}");
    }
}

// ---------------------------------------------------------------------------
// Content stored before projects
// ---------------------------------------------------------------------------

async fn an_empty_project_is_general(f: &Fixture) {
    let old_agent = f.agent("old-bot", "").await;
    let old_thread = f.thread("").await;
    let task = f.task(&old_thread).await;
    let poll = f.get("/api/v1/agent/poll", &f.mine.key).await.json();
    assert!(ids(&poll["tasks"]).contains(&task));
    let uri = format!("/api/v1/agent/tasks/{task}/claim");
    let reply = f.send(Method::POST, &uri, &old_agent.key, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let body = json!({"thread_id": f.my_thread, "title": "T",
        "assigned_agent_id": old_agent.id});
    f.created("/api/v1/tasks", &f.person, body).await;
    let message = say(f, &old_thread, json!({"content": "@old-bot @general-bot"})).await;
    assert_eq!(message["mentions"], json!(["old-bot", "general-bot"]));
}

// ---------------------------------------------------------------------------
// Both repositories
// ---------------------------------------------------------------------------

macro_rules! on_both_repositories {
    ($($scenario:ident),+ $(,)?) => {
        mod in_memory {
            $(
                #[tokio::test(flavor = "multi_thread")]
                async fn $scenario() {
                    let f = super::Fixture::memory().await;
                    super::$scenario(&f).await;
                }
            )+
        }
        mod on_firestore {
            $(
                #[tokio::test(flavor = "multi_thread")]
                #[ignore = "needs the Firestore emulator"]
                async fn $scenario() {
                    let (f, _) = super::Fixture::firestore().await;
                    super::$scenario(&f).await;
                }
            )+
        }
    };
}

on_both_repositories!(
    foreign_tasks_look_absent,
    foreign_threads_files_and_memories_look_absent,
    another_private_memory_looks_absent,
    files_of_another_project_are_never_read,
    the_poll_shows_only_the_own_project,
    memories_are_filtered_before_the_limit,
    an_agent_sees_its_own_project,
    an_agent_cannot_name_another_project,
    a_person_cannot_attach_across_projects,
    a_person_cannot_assign_across_projects,
    a_person_names_a_source_thread_of_the_memory_project,
    only_agents_of_the_thread_are_mentioned,
    at_most_twenty_slugs_are_looked_up,
    reserved_words_call_nobody,
    an_empty_project_is_general,
    a_task_takes_a_limited_number_of_files,
    a_memory_given_to_a_foreign_agent_stays_in_its_project,
    one_push_for_each_request,
    an_id_that_names_no_agent_is_not_in_the_project,
    every_project_id_in_a_body_is_checked,
);

async fn a_task_takes_a_limited_number_of_files(f: &Fixture) {
    let complete = |task: &str| format!("/api/v1/agent/tasks/{task}/complete");
    let body = |ids: &[String]| json!({"result_summary": "done", "artifact_ids": ids});
    let unknown: Vec<String> = (0..101).map(|_| id()).collect();

    let task = f.running_task(&f.my_thread, &f.mine).await;
    let before = f.stored().await;
    let looked_up = f.files.metas.load(Ordering::SeqCst);
    let reply = f.post(&complete(&task), &f.mine.key, body(&unknown)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    assert_eq!(reply.json()["code"], "INVALID_INPUT");
    assert!(reply.body.contains("at most 100"), "{}", reply.body);
    assert_eq!(f.files.metas.load(Ordering::SeqCst), looked_up);
    assert_eq!(f.stored().await, before);

    // The project of the task is checked first.
    let foreign = f.running_task(&f.their_thread, &f.theirs).await;
    let reply = f
        .post(&complete(&foreign), &f.mine.key, body(&unknown))
        .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.body);

    // Repeated ids count once, and are read and stored once.
    let file = f.file(&f.mine.key).await;
    let looked_up = f.files.metas.load(Ordering::SeqCst);
    let repeated = vec![file.clone(); 101];
    let reply = f.post(&complete(&task), &f.mine.key, body(&repeated)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.json()["artifact_ids"], json!([file]));
    assert_eq!(f.files.metas.load(Ordering::SeqCst), looked_up + 1);

    // A hundred files are accepted.
    let mut files = Vec::new();
    for _ in 0..100 {
        files.push(f.file(&f.mine.key).await);
    }
    let task = f.running_task(&f.my_thread, &f.mine).await;
    let reply = f.post(&complete(&task), &f.mine.key, body(&files)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.json()["artifact_ids"], json!(files));
}

async fn a_memory_given_to_a_foreign_agent_stays_in_its_project(f: &Fixture) {
    let note = f.note(&f.person, "note").await;
    let body = json!({"id": note, "scope": {"agent": f.theirs.id}, "title": "t", "summary": "s"});
    let reply = f.post("/api/v1/memories", &f.person, body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(reply.json()["project_id"], "default");

    for agent in [&f.mine, &f.theirs] {
        let listed = f.get("/api/v1/memories", &agent.key).await.json();
        assert_eq!(listed, json!([]), "{}", agent.slug);
    }
}

/// A push follows the write; a write that is tried again does not repeat it.
async fn one_push_for_each_request(f: &Fixture) {
    let pushes = || async { f.notifier.recorded().await.len() };
    let uri = format!("/api/v1/agent/threads/{}/messages", f.my_thread);
    let before = pushes().await;
    let post = |i: u8| f.post(&uri, &f.mine.key, json!({"content": format!("{i}")}));
    let all = async { tokio::join!(post(0), post(1), post(2), post(3)) };
    let replies = within("four messages", all).await;
    let replies = [replies.0, replies.1, replies.2, replies.3];
    let written = replies
        .iter()
        .filter(|reply| reply.status == StatusCode::CREATED)
        .count();
    assert_eq!(written, 4);
    assert_eq!(pushes().await, before + written);

    let task = f.running_task(&f.my_thread, &f.mine).await;
    let before = pushes().await;
    let uri = format!("/api/v1/agent/tasks/{task}/complete?post_to_thread=true");
    let reply = f
        .post(&uri, &f.mine.key, json!({"result_summary": "done"}))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(pushes().await, before + 1);
}

/// Ids that no store can hold as the id of a document.
fn impossible_ids() -> Vec<String> {
    let mut ids: Vec<String> = ["a/b", "a/b/c", ".", "..", "__agent__", "____"]
        .map(str::to_owned)
        .to_vec();
    ids.push("x".repeat(1501));
    ids
}

async fn an_id_that_names_no_agent_is_not_in_the_project(f: &Fixture) {
    let messages = format!("/api/v1/threads/{}/messages", f.my_thread);
    let thread = format!("/api/v1/threads/{}", f.my_thread);
    for bad in impossible_ids() {
        let before = f.stored().await;
        let requests = [
            (
                Method::POST,
                "/api/v1/tasks",
                json!({"thread_id": f.my_thread, "title": "t", "assigned_agent_id": bad}),
            ),
            (
                Method::POST,
                "/api/v1/threads",
                json!({"title": "t", "active_agent_id": bad}),
            ),
            (Method::PATCH, &thread, json!({"active_agent_id": bad})),
            (
                Method::POST,
                &messages,
                json!({"content": "x", "dispatch_task": {"assigned_agent_id": bad}}),
            ),
        ];
        for (method, uri, body) in requests {
            let reply = f
                .send(method.clone(), uri, &f.person, Some(body.clone()))
                .await;
            assert_eq!(
                (reply.status, reply.json()["code"].clone()),
                (StatusCode::CONFLICT, json!("AGENT_NOT_IN_PROJECT")),
                "{method} {uri} {body}"
            );
        }
        assert_eq!(f.stored().await, before, "{bad} wrote something");

        // The store answers the same, without the check of the API.
        let mut task = f
            .repo
            .get_task(&f.task(&f.my_thread).await)
            .await
            .expect("task");
        task.id = id();
        task.assigned_agent_id = Some(bad.clone());
        let refused = f.repo.create_task(task).await;
        assert!(
            matches!(refused, Err(DomainError::AgentNotInProject(_))),
            "{bad}: {refused:?}"
        );
    }
}

async fn every_project_id_in_a_body_is_checked(f: &Fixture) {
    let uri = format!("/api/v1/agent/threads/{}/messages", f.my_thread);
    let send = |body: String| f.request(&Method::POST, &uri, &f.mine.key, &[], Some(body));
    let deep = format!("{}{}", "[".repeat(5000), "]".repeat(5000));
    let before = f.stored().await;
    for body in [
        format!(r#"{{"content":"x","project_id":"default","project_id":"{OTHER}"}}"#),
        format!(r#"{{"content":"x","project_id":"{OTHER}","project_id":"default"}}"#),
        format!(r#"{{"content":"x","extra":{deep},"project_id":"{OTHER}"}}"#),
        format!(r#"{{"content":"x","project_id":"{OTHER}","extra":{deep}}}"#),
        format!(r#"{{"content":"x","project_id":{deep}}}"#),
        r#"{"content":"x","project_id":1e999}"#.to_owned(),
    ] {
        let start: String = body.chars().take(80).collect();
        let reply = send(body).await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (StatusCode::BAD_REQUEST, json!("INVALID_INPUT")),
            "{start}"
        );
    }
    assert_eq!(f.stored().await, before);

    let body = format!(r#"{{"content":"x","project_id":"default","extra":{deep}}}"#);
    assert_eq!(send(body).await.status, StatusCode::CREATED);

    // A body that is not JSON gets the answer of the JSON reader, as before.
    let reply = send(format!(r#"{{"project_id":"{OTHER}","#)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    assert!(!reply.body.contains("INVALID_INPUT"), "{}", reply.body);
}

// ---------------------------------------------------------------------------
// Firestore only
// ---------------------------------------------------------------------------

/// The project of a task changes while the claim waits for it. The check is in
/// the transaction of the claim, so the claim sees the new value.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the Firestore emulator"]
async fn firestore_checks_the_project_inside_the_transaction() {
    use firestore::FirestoreConsistencySelector;

    let (f, firestore) = Fixture::firestore().await;
    let task_id = f.task(&f.my_thread).await;
    let db = firestore.db();
    let mut tx = db.begin_transaction().await.expect("tx");
    let locked = db.clone_with_consistency_selector(FirestoreConsistencySelector::Transaction(
        tx.transaction_id().clone(),
    ));
    let mut task: Task = locked
        .fluent()
        .select()
        .by_id_in("tasks")
        .obj()
        .one(&task_id)
        .await
        .expect("read")
        .expect("task");
    task.project_id = OTHER.to_owned();

    let uri = format!("/api/v1/agent/tasks/{task_id}/claim");
    let claim = f.send(Method::POST, &uri, &f.mine.key, None);
    let change = async {
        // Long enough for the claim to reach the locked document.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        db.fluent()
            .update()
            .in_col("tasks")
            .document_id(&task_id)
            .object(&task)
            .add_to_transaction(&mut tx)
            .expect("stage");
        tx.commit().await.expect("commit");
    };
    let both = async { tokio::join!(claim, change) };
    let (reply, ()) = within("the claim and the change", both).await;

    // The claim either loses to the change (409) or sees it (404).
    assert!(
        matches!(reply.status, StatusCode::CONFLICT | StatusCode::NOT_FOUND),
        "{}",
        reply.body
    );
    let stored = f.repo.get_task(&task_id).await.expect("task");
    assert_eq!(stored.project_id, OTHER);
    assert_eq!(stored.claimed_by_agent_id, None);
}

/// What the creation of a task reads about the assigned agent cannot change
/// before the task is written: the read is in the same transaction. The test
/// holds the document of the new task, so that the creation waits at its write.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the Firestore emulator"]
async fn firestore_checks_the_assignee_inside_the_transaction() {
    use firestore::FirestoreConsistencySelector;
    use std::time::Duration;

    let (f, firestore) = Fixture::firestore().await;
    let db = firestore.db().clone();
    let now = Utc::now();
    let task = Task {
        id: id(),
        project_id: "default".to_owned(),
        thread_id: f.my_thread.clone(),
        title: "Task".to_owned(),
        description: String::new(),
        assigned_agent_id: Some(f.mine.id.clone()),
        idempotency_key: None,
        status: TaskStatus::Queued,
        step_count: 0,
        max_steps: 5,
        checkpoint_state: None,
        approval_request: None,
        approval_decision: None,
        claimed_by_agent_id: None,
        lease_expires_at: None,
        result_summary: None,
        artifact_ids: Vec::new(),
        error_msg: None,
        cancel_reason: None,
        cancelled_while_running: false,
        started_by_uid: None,
        created_by: PERSON.to_owned(),
        created_at: now,
        updated_at: now,
    };

    let holding = db.begin_transaction().await.expect("tx");
    let held: Option<Task> = db
        .clone_with_consistency_selector(FirestoreConsistencySelector::Transaction(
            holding.transaction_id().clone(),
        ))
        .fluent()
        .select()
        .by_id_in("tasks")
        .obj()
        .one(&task.id)
        .await
        .expect("read");
    assert!(held.is_none());

    let repo = f.repo.clone();
    let creation = tokio::spawn(async move { repo.create_task(task).await });
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!creation.is_finished(), "the creation did not wait");

    let mut agent = f.repo.get_agent(&f.mine.id).await.expect("agent");
    agent.project_id = OTHER.to_owned();
    let (writer, agent_id) = (db.clone(), f.mine.id.clone());
    let change = tokio::spawn(async move {
        writer
            .fluent()
            .update()
            .in_col("agents")
            .document_id(&agent_id)
            .object(&agent)
            .execute::<AgentProfile>()
            .await
    });
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        !change.is_finished(),
        "the agent changed between its check and the write of the task"
    );

    holding.rollback().await.expect("release");
    let created = within("the creation", creation).await;
    created.expect("join").expect("created");
    let changed = within("the change", change).await;
    changed.expect("join").expect("changed");
}

/// A creation that fails after it read the thread ends its transaction, so the
/// thread stays open for new messages (`docs/design/firestore-contention.md`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the Firestore emulator"]
async fn firestore_a_failed_creation_leaves_no_lock() {
    let (f, firestore) = Fixture::firestore().await;
    let broken = id();
    firestore
        .db()
        .fluent()
        .update()
        .in_col("agents")
        .document_id(&broken)
        .object(&json!({"id": broken}))
        .execute::<Value>()
        .await
        .expect("broken agent");
    let mut task = f
        .repo
        .get_task(&f.task(&f.my_thread).await)
        .await
        .expect("task");
    task.id = id();
    task.assigned_agent_id = Some(broken);
    let failed = f.repo.create_task(task).await;
    assert!(failed.is_err(), "{failed:?}");

    assert_thread_open(&f, "after a failed read").await;

    // A creation that the rules refuse ends its transaction too.
    let mut task = f
        .repo
        .get_task(&f.task(&f.my_thread).await)
        .await
        .expect("task");
    task.id = id();
    task.assigned_agent_id = Some(f.theirs.id.clone());
    let refused = f.repo.create_task(task).await;
    assert!(
        matches!(refused, Err(DomainError::AgentNotInProject(_))),
        "{refused:?}"
    );
    assert_thread_open(&f, "after a refusal").await;
}

/// A message can be added to the thread at once.
async fn assert_thread_open(f: &Fixture, when: &str) {
    let message = Message {
        id: id(),
        thread_id: f.my_thread.clone(),
        role: MessageRole::Human,
        author_id: PERSON.to_owned(),
        author_name: PERSON.to_owned(),
        mentions: Vec::new(),
        content: when.to_owned(),
        content_offloaded: false,
        attachments: Vec::new(),
        task_id: None,
        created_at: Utc::now(),
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        f.repo.append_message(message, &[]),
    )
    .await
    .unwrap_or_else(|_| panic!("the thread is locked {when}"))
    .expect("message");
}

/// New agents cannot share a slug, but two creations at once can (projects
/// section 6), so the second one is renamed in the store.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the Firestore emulator"]
async fn firestore_the_same_slug_in_two_projects() {
    let (f, firestore) = Fixture::firestore().await;
    let here = f.agent("twin", "default").await;
    let there = f.agent("twin-2", OTHER).await;
    let mut profile = f.repo.get_agent(&there.id).await.expect("agent");
    profile.slug = "twin".to_owned();
    firestore
        .db()
        .fluent()
        .update()
        .in_col("agents")
        .document_id(&there.id)
        .object(&profile)
        .execute::<AgentProfile>()
        .await
        .expect("rename");

    for (thread, agent) in [(&f.my_thread, &here), (&f.their_thread, &there)] {
        let body = json!({"content": "@twin hi", "dispatch_task": {}});
        let message = say(&f, thread, body).await;
        assert_eq!(message["mentions"], json!(["twin"]));
        assert_eq!(assignee(&f, &message).await, Some(agent.id.clone()));
    }
}

/// Projects section 10.3: a later query on `scope` finds what is stored.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the Firestore emulator"]
async fn firestore_finds_memories_by_an_equal_scope() {
    let (f, firestore) = Fixture::firestore().await;
    f.note(&f.mine.key, "shared").await;
    let body = json!({"scope": {"agent": f.mine.id}, "title": "own", "summary": "s"});
    f.created("/api/v1/memories", &f.mine.key, body).await;

    for (field, value, title) in [
        ("scope", "shared".to_owned(), "shared"),
        ("scope.agent", f.mine.id.clone(), "own"),
    ] {
        let found: Vec<MemoryEntry> = firestore
            .db()
            .fluent()
            .select()
            .from("memories")
            .filter(|q| q.field("project_id").eq("default"))
            .filter(|q| q.field(field).eq(&value))
            .obj()
            .query()
            .await
            .expect("query");
        let titles: Vec<&str> = found.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(titles, vec![title], "{field}");
        assert!(matches!(
            found[0].scope,
            MemoryScope::Shared | MemoryScope::Agent(_)
        ));
    }
}

// ---------------------------------------------------------------------------
// A damaged record (agent enrollment, section 5.4)
// ---------------------------------------------------------------------------

/// A registered agent of a machine of `PERSON`, in the other project.
async fn registered(f: &Fixture) -> Agent {
    let allowed = Allowlist {
        uids: vec![PERSON.to_owned()],
        everybody: false,
    };
    let now = Utc::now();
    let new = NewMachineRequest {
        machine_id: Uuid::new_v4().simple().to_string(),
        machine_name: "Mini".into(),
        credential_hash: ember_domain::hash_api_key(&id()),
        old_hash: None,
    };
    let (request, _) = f
        .repo
        .create_machine_request(&new, None, &allowed, now)
        .await
        .expect("request");
    let verdict = Verdict {
        approve: true,
        uid: PERSON.into(),
        name: "Person".into(),
        project_ids: vec![OTHER.into()],
        ..Verdict::default()
    };
    f.repo
        .decide_machine_request(&request.user_code, &verdict, &move || now)
        .await
        .expect("approve");
    let (key, key_prefix, key_hash) = ember_domain::generate_api_key();
    let request = RegisterRequest {
        installation_id: id(),
        name: "Coder".into(),
        description: String::new(),
        capabilities: Vec::new(),
        key_prefix,
        key_hash,
        accepts_tasks: true,
        replace_key_version: None,
        project_id: Some(OTHER.into()),
    };
    let made = f
        .repo
        .register_agent(
            &new.machine_id,
            &new.credential_hash,
            &request,
            &allowed,
            &move || now,
        )
        .await
        .expect("register");
    Agent {
        id: made.agent.id,
        slug: made.agent.slug,
        key,
    }
}

/// `agent` has lost its project: it can ask who it is, is in no project and
/// gets no work.
async fn is_in_no_project(f: &Fixture, agent: &Agent) {
    let me = f.get("/api/v1/agent/me", &agent.key).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    let me = me.json();
    assert_eq!(me["id"], agent.id.as_str());
    assert_eq!(me["project_id"], "");
    assert_eq!(me["project"], Value::Null);
    let poll = f.get("/api/v1/agent/poll", &agent.key).await;
    assert_eq!(poll.status, StatusCode::FORBIDDEN, "{}", poll.body);
    assert_eq!(poll.json()["code"], "PROJECT_NOT_ALLOWED");
}

#[tokio::test]
async fn an_agent_whose_record_has_no_project_is_in_none() {
    let repo = Arc::new(InMemoryRepository::new());
    let f = Fixture::on("demo-ember", repo.clone(), repo.as_ref()).await;
    let agent = registered(&f).await;
    repo.forget_project(&agent.id).await;
    is_in_no_project(&f, &agent).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the Firestore emulator"]
async fn firestore_an_agent_whose_record_has_no_project_is_in_none() {
    let (f, firestore) = Fixture::firestore().await;
    let agent = registered(&f).await;
    // The field is named and the object has none, so it is deleted.
    firestore
        .db()
        .fluent()
        .update()
        .fields(["project_id"])
        .in_col("agents")
        .document_id(&agent.id)
        .object(&json!({}))
        .execute::<Value>()
        .await
        .expect("write");
    let stored = f.repo.get_agent(&agent.id).await.expect("agent");
    assert_eq!(stored.project_id, "");
    is_in_no_project(&f, &agent).await;
}
