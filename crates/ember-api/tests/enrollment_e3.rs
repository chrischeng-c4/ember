//! Registration of agents and what a registered agent may do: E3 of agent
//! enrollment (`docs/design/agent-enrollment.md`, sections 5, 6, 8 and 17).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request};
use base64::Engine;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ember_api::{AppState, router};
use ember_domain::{ClientIpFromRight, Enrollment, HandMadeAgents, NewProject, hash_api_key};
use ember_infra::{
    AgentAuth, EmberInfra, EmberRuntimeConfig, HumanAuth, InMemoryRepository, LocalArtifactStore,
    ProjectAdmin, ProjectStore, RecordingNotifier, Repository,
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const ALEX: &str = "demo-user-a";
const BEA: &str = "demo-user-b";
const ATLAS: &str = "6f1d9c2a-0b7e-4a53-9a1f-2f4c8d5e7b10";
const BEACON: &str = "7a2e0d3b-1c8f-4b64-8b20-3a5d9e6f8c21";

/// The time of enrollment. It only moves when a test moves it.
#[derive(Clone)]
struct Clock(Arc<Mutex<DateTime<Utc>>>);

impl Clock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }

    fn pass(&self, time: Duration) {
        *self.0.lock().unwrap() += time;
    }
}

#[derive(Clone)]
struct Setup {
    enrollment: Enrollment,
    hand_made: HandMadeAgents,
    allowed: Vec<&'static str>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            enrollment: Enrollment::On,
            hand_made: HandMadeAgents::On,
            allowed: vec![ALEX, BEA],
        }
    }
}

fn hand_made_off() -> Setup {
    Setup {
        hand_made: HandMadeAgents::Off,
        ..Setup::default()
    }
}

/// One store and clock; each `server` is an instance of the hub on them.
struct World {
    repo: InMemoryRepository,
    clock: Clock,
    notifier: Arc<RecordingNotifier>,
    data_dir: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

async fn world() -> World {
    let repo = InMemoryRepository::new();
    let now = Utc::now();
    repo.ensure_default_project(now).await.unwrap();
    repo.ensure_project_counter().await.unwrap();
    repo.record_backfill(true, now).await.unwrap();
    for (id, name) in [(ATLAS, "Atlas"), (BEACON, "Beacon")] {
        repo.create_project_as(NewProject {
            id: id.into(),
            name: name.into(),
            created_by: ALEX.into(),
            created_at: now,
        })
        .await
        .unwrap();
    }
    World {
        repo,
        clock: Clock(Arc::new(Mutex::new(
            Utc.with_ymd_and_hms(2027, 1, 10, 12, 0, 0).unwrap(),
        ))),
        notifier: Arc::new(RecordingNotifier::new()),
        data_dir: std::env::temp_dir().join(format!("ember-e3-{}", Uuid::new_v4())),
    }
}

fn jwt(uid: &str) -> String {
    let encode = |v: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    let now = Utc::now().timestamp();
    format!(
        "{}.{}.",
        encode(json!({"alg": "none", "typ": "JWT"})),
        encode(json!({
            "iss": "https://securetoken.google.com/demo-ember", "aud": "demo-ember",
            "sub": uid, "iat": now, "auth_time": now, "exp": now + 3600,
            "email": format!("{uid}@ember.local"), "email_verified": true,
        }))
    )
}

#[derive(Debug, PartialEq)]
struct Reply {
    status: u16,
    body: Value,
    retry_after: Option<u64>,
}

impl Reply {
    fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or("")
    }

    #[track_caller]
    fn is(self, status: u16, code: &str) -> Self {
        assert_eq!((self.status, self.code()), (status, code), "{}", self.body);
        self
    }

    #[track_caller]
    fn ok(self, status: u16) -> Value {
        assert_eq!(self.status, status, "{}", self.body);
        self.body
    }
}

struct Hub {
    app: Router,
}

impl World {
    /// Takes the project out of the stored record of a file.
    fn forget_file_project(&self, id: &str) {
        let mut found = 0;
        let mut folders = vec![self.data_dir.clone()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(mut record) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if record["id"] == id && record.get("project_id").is_some() {
                    record["project_id"] = json!("");
                    std::fs::write(&path, record.to_string()).unwrap();
                    found += 1;
                }
            }
        }
        assert_eq!(found, 1, "the record of the file");
    }

    fn server(&self, setup: Setup) -> Hub {
        let allowed: Vec<String> = setup.allowed.iter().map(|s| (*s).to_owned()).collect();
        let config = EmberRuntimeConfig {
            project_id: "demo-ember".into(),
            region: "asia-east1".into(),
            allowed_uids: allowed.clone(),
            artifact_bucket: None,
            local_data_dir: self.data_dir.clone(),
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
            projects_enabled: true,
            enrollment: setup.enrollment,
            client_ip_from_right: Some(ClientIpFromRight::Off),
            hand_made_agents: Some(setup.hand_made),
        };
        let client_config = config.client_config();
        let infra = EmberInfra {
            config,
            repo: Arc::new(self.repo.clone()),
            artifacts: Arc::new(LocalArtifactStore::new(&self.data_dir)),
            push: self.notifier.clone(),
            human_auth: HumanAuth::new("demo-ember", &allowed, true).expect("auth"),
            agent_auth: AgentAuth::new(),
            client_config,
        };
        let clock = self.clock.clone();
        let state = AppState::from_infra(infra).with_clock(Arc::new(move || clock.now()));
        Hub {
            app: router(Arc::new(state), None),
        }
    }

    fn hub(&self) -> Hub {
        self.server(Setup::default())
    }
}

/// A connected machine and its credential.
#[derive(Clone)]
struct Machine {
    id: String,
    secret: String,
}

impl Machine {
    fn new() -> Self {
        let id = Uuid::new_v4().simple().to_string();
        let tail = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        Self {
            secret: format!("emm_{id}_{tail}"),
            id,
        }
    }
}

/// An agent that a machine registers: its installation and its key.
#[derive(Clone)]
struct Tab {
    installation: String,
    key: String,
    name: String,
    project: Option<String>,
}

fn new_key() -> String {
    let secret = Uuid::new_v4().simple().to_string();
    format!("emb_{}_{secret}", &Uuid::new_v4().simple().to_string()[..8])
}

impl Tab {
    fn new() -> Self {
        Self::in_project(ATLAS)
    }

    fn in_project(project: &str) -> Self {
        Self {
            installation: Uuid::new_v4().to_string(),
            key: new_key(),
            name: "Coder".into(),
            project: Some(project.into()),
        }
    }

    fn body(&self) -> Value {
        json!({
            "installation_id": self.installation,
            "name": self.name,
            "description": "",
            "capabilities": [],
            "key_prefix": &self.key[..12],
            "key_hash": hash_api_key(&self.key),
            "accepts_tasks": true,
            "replace_key_version": null,
            "project_id": self.project,
        })
    }

    fn with_new_key(&self) -> Self {
        Self {
            key: new_key(),
            ..self.clone()
        }
    }
}

/// A registered agent: its tab, its id and its slug.
struct Agent {
    tab: Tab,
    id: String,
    slug: String,
}

impl Agent {
    fn key(&self) -> &str {
        &self.tab.key
    }
}

impl Hub {
    async fn raw(
        &self,
        method: Method,
        path: &str,
        bearer: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<String>,
    ) -> Reply {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("content-type", "application/json");
        if let Some(bearer) = bearer {
            request = request.header("authorization", format!("Bearer {bearer}"));
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request
            .body(body.map_or_else(Body::empty, Body::from))
            .expect("request");
        let response = self.app.clone().oneshot(request).await.expect("response");
        let status = response.status().as_u16();
        let headers: HeaderMap = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 1 << 22).await.expect("body");
        Reply {
            status,
            body: serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned())),
            retry_after: headers
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok()),
        }
    }

    async fn person(&self, uid: &str, method: Method, path: &str, body: Option<Value>) -> Reply {
        self.raw(
            method,
            path,
            Some(&jwt(uid)),
            &[],
            body.map(|b| b.to_string()),
        )
        .await
    }

    async fn register_body(&self, machine: &Machine, body: &Value) -> Reply {
        self.raw(
            Method::POST,
            "/machine/agents",
            Some(&machine.secret),
            &[],
            Some(body.to_string()),
        )
        .await
    }

    async fn register(&self, machine: &Machine, tab: &Tab) -> Reply {
        self.register_body(machine, &tab.body()).await
    }

    async fn replace(&self, machine: &Machine, tab: &Tab, version: u64) -> Reply {
        let mut body = tab.body();
        body["replace_key_version"] = json!(version);
        self.register_body(machine, &body).await
    }

    async fn registered(&self, machine: &Machine) -> Agent {
        self.registered_as(machine, Tab::new()).await
    }

    async fn registered_as(&self, machine: &Machine, tab: Tab) -> Agent {
        let reply = self.register(machine, &tab).await.ok(201);
        Agent {
            id: reply["agent"]["id"].as_str().unwrap().into(),
            slug: reply["agent"]["slug"].as_str().unwrap().into(),
            tab,
        }
    }

    /// A machine of `uid`, approved for `projects` for 90 days.
    async fn connected(&self, uid: &str, projects: &[&str], max_agents: u32) -> Machine {
        let machine = Machine::new();
        let body = json!({
            "machine_name": "Build Mini",
            "machine_id": machine.id,
            "credential_hash": hash_api_key(&machine.secret),
        });
        let created = self
            .raw(
                Method::POST,
                "/machine-requests",
                None,
                &[],
                Some(body.to_string()),
            )
            .await
            .ok(201);
        let decision = json!({
            "user_code": created["user_code"], "approve": true, "days": 90,
            "max_agents": max_agents, "project_ids": projects,
        });
        self.person(
            uid,
            Method::POST,
            "/machine-requests/decide",
            Some(decision),
        )
        .await
        .ok(200);
        machine
    }

    async fn machine_of(&self, uid: &str) -> Machine {
        self.connected(uid, &[ATLAS, BEACON], 50).await
    }

    async fn places(&self, machine: &Machine) -> u64 {
        let own = self
            .raw(Method::GET, "/machine", Some(&machine.secret), &[], None)
            .await
            .ok(200);
        own["places_used"].as_u64().unwrap()
    }

    async fn agent(&self, key: &str, method: Method, path: &str, body: Option<Value>) -> Reply {
        self.raw(method, path, Some(key), &[], body.map(|b| b.to_string()))
            .await
    }

    async fn me(&self, key: &str) -> Reply {
        self.agent(key, Method::GET, "/agent/me", None).await
    }

    async fn poll(&self, key: &str) -> Value {
        self.agent(key, Method::GET, "/agent/poll", None)
            .await
            .ok(200)
    }

    async fn polled(&self, key: &str) -> Vec<String> {
        let tasks = self.poll(key).await["tasks"].as_array().unwrap().clone();
        tasks
            .iter()
            .map(|t| t["id"].as_str().unwrap().into())
            .collect()
    }

    async fn claim(&self, key: &str, task: &str) -> Reply {
        let path = format!("/agent/tasks/{task}/claim");
        self.agent(key, Method::POST, &path, Some(json!({}))).await
    }

    async fn thread(&self, project: &str) -> String {
        let body = json!({"title": "Work", "project_id": project});
        let thread = self
            .person(ALEX, Method::POST, "/threads", Some(body))
            .await
            .ok(201);
        thread["id"].as_str().unwrap().into()
    }

    async fn assign(&self, uid: &str, thread: &str, agent: &str) -> Reply {
        let body = json!({"thread_id": thread, "title": "Do it", "assigned_agent_id": agent});
        self.person(uid, Method::POST, "/tasks", Some(body)).await
    }

    async fn assigned(&self, thread: &str, agent: &str) -> String {
        let task = self.assign(ALEX, thread, agent).await.ok(201);
        task["id"].as_str().unwrap().into()
    }

    async fn say(&self, uid: &str, thread: &str, body: Value) -> Reply {
        let path = format!("/threads/{thread}/messages");
        self.person(uid, Method::POST, &path, Some(body)).await
    }

    async fn messages(&self, thread: &str) -> Vec<Value> {
        let path = format!("/threads/{thread}/messages");
        let reply = self.person(ALEX, Method::GET, &path, None).await.ok(200);
        reply.as_array().unwrap().clone()
    }

    async fn tasks(&self) -> Vec<Value> {
        let reply = self.person(ALEX, Method::GET, "/tasks", None).await.ok(200);
        reply.as_array().unwrap().clone()
    }

    async fn agent_says(&self, key: &str, thread: &str, body: Value) -> Reply {
        let path = format!("/agent/threads/{thread}/messages");
        self.agent(key, Method::POST, &path, Some(body)).await
    }

    async fn hand_made(&self, name: &str) -> (String, String, String) {
        let body = json!({"name": name, "project_id": ATLAS});
        let made = self
            .person(ALEX, Method::POST, "/agents", Some(body))
            .await
            .ok(201);
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        (
            text(&made["agent"]["id"]),
            text(&made["api_key"]),
            text(&made["agent"]["slug"]),
        )
    }

    async fn upload(&self, bearer: &str) -> String {
        let reply = self
            .raw(
                Method::POST,
                "/artifacts",
                Some(bearer),
                &[],
                Some("text".into()),
            )
            .await
            .ok(201);
        reply["id"].as_str().unwrap().into()
    }
}

// ---------------------------------------------------------------------------
// Section 5: registration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_registered_agent_gets_its_id_slug_key_and_a_place() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let tab = Tab::new();
    let reply = hub.register(&machine, &tab).await.ok(201);
    let digest = hash_api_key(&format!(
        "ember-agent:v1:{}:{}",
        machine.id, tab.installation
    ));
    let id = &digest[..32];
    assert_eq!(reply["agent"]["id"], id);
    assert_eq!(reply["agent"]["slug"], format!("coder-{}", &id[..4]));
    assert_eq!(reply["agent"]["project_id"], ATLAS);
    assert_eq!(reply["agent"]["machine_id"], machine.id);
    assert_eq!(reply["agent"]["created_by"], ALEX);
    assert_eq!(reply["agent"]["accepts_tasks"], true);
    assert_eq!(reply["key_version"], 1);
    assert_eq!(reply["places"], json!({"used": 1, "max": 50}));
    let text = reply.to_string();
    assert!(!text.contains(&hash_api_key(&tab.key)) && !text.contains(&tab.key));
    assert_eq!(hub.me(&tab.key).await.ok(200)["id"], id);
    assert_eq!(hub.places(&machine).await, 1);
    // Its key is only in `agent_keys`.
    let found = world
        .repo
        .find_agent_by_key_hash(&hash_api_key(&tab.key))
        .await;
    assert!(found.unwrap().is_none());
}

#[tokio::test]
async fn a_repeated_registration_changes_nothing() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let mut agent = hub.registered(&machine).await;
    let first = hub.me(agent.key()).await.ok(200);
    agent.tab.name = "Another name".into();
    let again = hub.register(&machine, &agent.tab).await.ok(200);
    assert_eq!(again["agent"]["name"], "Coder");
    assert_eq!(again["agent"]["slug"], agent.slug);
    assert_eq!(again["key_version"], 1);
    assert_eq!(again["places"]["used"], 1);
    assert_eq!(hub.me(agent.key()).await.ok(200), first);
}

#[tokio::test]
async fn a_key_is_replaced_only_from_the_present_version() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let second = agent.tab.with_new_key();
    let refused = hub
        .register(&machine, &second)
        .await
        .is(409, "KEY_MISMATCH");
    assert_eq!(refused.body["key_version"], 1);
    hub.replace(&machine, &second, 2)
        .await
        .is(409, "KEY_MISMATCH");
    let replaced = hub.replace(&machine, &second, 1).await.ok(200);
    assert_eq!(replaced["key_version"], 2);
    assert_eq!(replaced["places"]["used"], 1);
    hub.me(agent.key()).await.is(401, "UNAUTHORIZED");
    hub.me(&second.key).await.ok(200);
    // A lost response: the same request again.
    assert_eq!(
        hub.replace(&machine, &second, 1).await.ok(200)["key_version"],
        2
    );
    // An old key never comes back.
    hub.replace(&machine, &agent.tab, 2)
        .await
        .is(409, "KEY_IN_USE");
}

#[tokio::test]
async fn a_key_hash_of_another_agent_is_refused() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let other = hub.registered(&machine).await;
    let (_, hand_made_key, _) = hub.hand_made("Reviewer").await;
    for key in [other.key().to_owned(), hand_made_key] {
        let mut tab = Tab::new();
        tab.key = key;
        hub.register(&machine, &tab).await.is(409, "KEY_IN_USE");
    }
    assert_eq!(hub.places(&machine).await, 1);
}

#[tokio::test]
async fn after_the_owner_set_a_key_the_machine_cannot_replace_it() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let path = format!("/agents/{}/rotate-key", agent.id);
    hub.person(BEA, Method::POST, &path, None)
        .await
        .is(403, "NOT_AGENT_OWNER");
    let rotated = hub.person(ALEX, Method::POST, &path, None).await.ok(200);
    let new_key = rotated["api_key"].as_str().unwrap().to_owned();
    hub.me(&new_key).await.ok(200);
    hub.me(agent.key()).await.is(401, "UNAUTHORIZED");
    for version in [1, 2, 3] {
        hub.replace(&machine, &agent.tab.with_new_key(), version)
            .await
            .is(409, "KEY_SET_BY_OWNER");
    }
    hub.register(&machine, &agent.tab)
        .await
        .is(409, "KEY_SET_BY_OWNER");
    // The machine that has the new key repeats it, and nothing changes.
    let mut same = agent.tab.clone();
    same.key.clone_from(&new_key);
    let repeated = hub.register(&machine, &same).await.ok(200);
    assert_eq!(repeated["key_version"], 2);
    hub.replace(&machine, &same, 1).await.ok(200);
    hub.me(&new_key).await.ok(200);
    let found = world
        .repo
        .find_agent_by_key_hash(&hash_api_key(&new_key))
        .await;
    assert!(found.unwrap().is_none(), "no agent_secrets");
}

#[tokio::test]
async fn a_revoked_agent_is_final_and_gives_its_place_back_once() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    hub.registered(&machine).await;
    let path = format!("/agents/{}/revoke", agent.id);
    for _ in 0..2 {
        hub.person(BEA, Method::POST, &path, None).await.ok(200);
        assert_eq!(hub.places(&machine).await, 1);
    }
    for reply in [
        hub.register(&machine, &agent.tab).await,
        hub.replace(&machine, &agent.tab.with_new_key(), 1).await,
    ] {
        let reply = reply.is(409, "AGENT_REVOKED");
        assert_eq!(reply.body["revoked_by"], "person");
    }
    hub.me(agent.key()).await.is(401, "UNAUTHORIZED");
}

#[tokio::test]
async fn a_dormant_agent_takes_a_place_again() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &[ATLAS], 1).await;
    let agent = hub.registered(&machine).await;
    world.repo.make_dormant(&agent.id).await;
    assert_eq!(hub.places(&machine).await, 0);
    assert_eq!(
        hub.register(&machine, &agent.tab).await.ok(200)["places"]["used"],
        1
    );
    assert_eq!(hub.places(&machine).await, 1);
    // No place is free.
    world.repo.make_dormant(&agent.id).await;
    hub.registered(&machine).await;
    let full = hub
        .register(&machine, &agent.tab)
        .await
        .is(409, "AGENT_LIMIT");
    assert_eq!(
        (&full.body["used"], &full.body["max"]),
        (&json!(1), &json!(1))
    );
}

#[tokio::test]
async fn a_dormant_agent_gets_no_place_in_an_archived_project() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    world.repo.make_dormant(&agent.id).await;
    let path = format!("/projects/{ATLAS}/archive");
    hub.person(ALEX, Method::POST, &path, None).await.ok(200);
    hub.register(&machine, &agent.tab)
        .await
        .is(409, "PROJECT_ARCHIVED");
    hub.replace(&machine, &agent.tab.with_new_key(), 1)
        .await
        .is(409, "PROJECT_ARCHIVED");
    assert_eq!(hub.places(&machine).await, 0);
    hub.me(agent.key()).await.ok(200);
}

// Section 5.4.

#[tokio::test]
async fn a_new_agent_needs_an_allowed_and_active_project() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &[ATLAS], 50).await;
    for missing in [None, Some(String::new())] {
        let mut tab = Tab::new();
        tab.project = missing;
        hub.register(&machine, &tab)
            .await
            .is(400, "PROJECT_REQUIRED");
    }
    for other in [BEACON, "default", "no-such-project"] {
        hub.register(&machine, &Tab::in_project(other))
            .await
            .is(403, "PROJECT_NOT_ALLOWED");
    }
    let path = format!("/projects/{ATLAS}/archive");
    hub.person(ALEX, Method::POST, &path, None).await.ok(200);
    hub.register(&machine, &Tab::new())
        .await
        .is(409, "PROJECT_ARCHIVED");
    assert_eq!(hub.places(&machine).await, 0);
}

#[tokio::test]
async fn a_repeat_works_after_the_project_was_removed_but_not_for_another_one() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let change = json!({"project_ids": [BEACON], "projects_version": 1});
    let path = format!("/machines/{}", machine.id);
    hub.person(ALEX, Method::PATCH, &path, Some(change))
        .await
        .ok(200);
    hub.register(&machine, &agent.tab).await.ok(200);
    hub.replace(&machine, &agent.tab.with_new_key(), 1)
        .await
        .ok(200);
    let mut moved = agent.tab.clone();
    moved.project = Some(BEACON.into());
    let refused = hub
        .register(&machine, &moved)
        .await
        .is(409, "PROJECT_MISMATCH");
    assert_eq!(refused.body["project_id"], ATLAS);
}

#[tokio::test]
async fn bad_fields_are_refused() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let long = "x".repeat(41);
    for (field, value) in [
        ("installation_id", json!("not-a-uuid")),
        ("name", json!("")),
        ("name", json!("a".repeat(65))),
        ("description", json!("a".repeat(501))),
        ("capabilities", json!(vec!["c"; 21])),
        ("capabilities", json!([long])),
        ("key_prefix", json!("emb_1234567")),
        ("key_prefix", json!("emm_1234abcd")),
        ("key_prefix", json!("emb_1234ABCD")),
        ("key_hash", json!("ab")),
    ] {
        let mut body = Tab::new().body();
        body[field] = value;
        hub.register_body(&machine, &body)
            .await
            .is(400, "INVALID_INPUT");
    }
    let mut body = Tab::new().body();
    // All at once fits into 4 KiB only with short characters here.
    body["capabilities"] = json!(vec!["c".repeat(40); 20]);
    body["description"] = json!("述".repeat(500));
    body["name"] = json!("小幫手");
    let reply = hub.register_body(&machine, &body).await.ok(201);
    let id = reply["agent"]["id"].as_str().unwrap();
    assert_eq!(reply["agent"]["slug"], format!("agent-{}", &id[..8]));
}

#[tokio::test]
async fn only_a_good_credential_of_an_allowed_owner_registers() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let (_, agent_key, _) = hub.hand_made("Reviewer").await;
    let unknown = Machine::new();
    let wrong = Machine {
        id: machine.id.clone(),
        secret: format!("emm_{}_{}", machine.id, "0".repeat(64)),
    };
    let as_key = Machine {
        id: machine.id.clone(),
        secret: agent_key,
    };
    for bad in [&unknown, &wrong, &as_key] {
        hub.register(bad, &Tab::new()).await.is(401, "UNAUTHORIZED");
    }
    let without_alex = world.server(Setup {
        allowed: vec![BEA],
        ..Setup::default()
    });
    without_alex
        .register(&machine, &Tab::new())
        .await
        .is(403, "OWNER_NOT_ALLOWED");
    world.repo.alter_machine(&machine.id, true, 0).await;
    hub.register(&machine, &Tab::new())
        .await
        .is(401, "MACHINE_REVOKED");
    let expired = hub.machine_of(ALEX).await;
    world.clock.pass(Duration::days(90));
    hub.register(&expired, &Tab::new())
        .await
        .is(401, "MACHINE_EXPIRED");
}

// Sections 5.1 and 6.

#[tokio::test]
async fn of_sixty_registrations_at_once_exactly_the_limit_succeeds() {
    let world = world().await;
    let hub = Arc::new(world.hub());
    let machine = hub.connected(ALEX, &[ATLAS], 50).await;
    let mut running = tokio::task::JoinSet::new();
    for _ in 0..60 {
        let (hub, machine) = (Arc::clone(&hub), machine.clone());
        running.spawn(async move { hub.register(&machine, &Tab::new()).await });
    }
    let replies = running.join_all().await;
    assert_eq!(replies.iter().filter(|r| r.status == 201).count(), 50);
    let full: Vec<_> = replies.iter().filter(|r| r.status == 409).collect();
    assert_eq!(full.len(), 10);
    for reply in full {
        assert_eq!(reply.code(), "AGENT_LIMIT");
        assert_eq!(
            (&reply.body["used"], &reply.body["max"]),
            (&json!(50), &json!(50))
        );
    }
    assert_eq!(hub.places(&machine).await, 50);
}

async fn registered_and_revoked(hub: &Hub, machine: &Machine) {
    let agent = hub.registered(machine).await;
    let path = format!("/agents/{}/revoke", agent.id);
    hub.person(ALEX, Method::POST, &path, None).await.ok(200);
}

#[tokio::test]
async fn the_101st_new_agent_of_a_day_and_the_3001st_in_total_are_refused() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let first = hub.registered(&machine).await;
    for _ in 1..100 {
        registered_and_revoked(&hub, &machine).await;
    }
    let refused = hub
        .register(&machine, &Tab::new())
        .await
        .is(429, "REGISTRATION_LIMIT");
    // Until midnight UTC.
    assert_eq!(refused.retry_after, Some(12 * 3600));
    // A repeat does not count.
    hub.register(&machine, &first.tab).await.ok(200);
    for day in 1..30 {
        world.clock.pass(Duration::days(1));
        for _ in 0..100 {
            registered_and_revoked(&hub, &machine).await;
        }
        assert!(day < 30);
    }
    world.clock.pass(Duration::days(1));
    hub.register(&machine, &Tab::new())
        .await
        .is(409, "AGENT_TOTAL_LIMIT");
    hub.register(&machine, &first.tab).await.ok(200);
}

#[tokio::test]
async fn a_machine_replaces_200_keys_a_day() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let mut tab = hub.registered(&machine).await.tab;
    for version in 1..=200 {
        tab = tab.with_new_key();
        hub.replace(&machine, &tab, version).await.ok(200);
    }
    let next = tab.with_new_key();
    hub.replace(&machine, &next, 201)
        .await
        .is(429, "REGISTRATION_LIMIT");
    hub.me(&tab.key).await.ok(200);
    world.clock.pass(Duration::days(1));
    hub.replace(&machine, &next, 201).await.ok(200);
}

// ---------------------------------------------------------------------------
// Authentication
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_owner_outside_the_allowlist_stops_the_credential_and_the_agents() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let without_alex = world.server(Setup {
        allowed: vec![BEA],
        ..Setup::default()
    });
    without_alex
        .me(agent.key())
        .await
        .is(403, "OWNER_NOT_ALLOWED");
    without_alex
        .register(&machine, &agent.tab)
        .await
        .is(403, "OWNER_NOT_ALLOWED");
    hub.me(agent.key()).await.ok(200);
}

#[tokio::test]
async fn a_machine_revoked_with_its_agents_stops_them() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    world.repo.alter_machine(&machine.id, true, 1).await;
    hub.me(agent.key()).await.ok(200);
    world.repo.disable_machine_agents(&machine.id).await;
    hub.me(agent.key()).await.is(401, "UNAUTHORIZED");
}

// ---------------------------------------------------------------------------
// Sections 8.2 and 8.3
// ---------------------------------------------------------------------------

#[tokio::test]
async fn only_the_owner_assigns_a_task_to_a_registered_agent() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let thread = hub.thread(ATLAS).await;
    hub.assign(BEA, &thread, &agent.id)
        .await
        .is(403, "TRIGGER_NOT_ALLOWED");
    // A message that dispatches writes neither a message nor a task.
    for dispatch in [json!({}), json!({"assigned_agent_id": agent.id})] {
        let body = json!({"content": format!("@{} go", agent.slug), "dispatch_task": dispatch});
        hub.say(BEA, &thread, body)
            .await
            .is(403, "TRIGGER_NOT_ALLOWED");
    }
    assert!(hub.tasks().await.is_empty() && hub.messages(&thread).await.is_empty());
    let task = hub.assigned(&thread, &agent.id).await;
    assert_eq!(hub.polled(agent.key()).await, std::slice::from_ref(&task));
    hub.claim(agent.key(), &task).await.ok(200);
    let body = json!({"content": format!("@{} go", agent.slug), "dispatch_task": {}});
    hub.say(ALEX, &thread, body).await.ok(201);
    assert_eq!(hub.polled(agent.key()).await.len(), 1);
    // A mention alone starts nothing.
    hub.say(
        ALEX,
        &thread,
        json!({"content": format!("@{}", agent.slug)}),
    )
    .await
    .ok(201);
    assert_eq!(hub.tasks().await.len(), 2);
    assert_eq!(hub.poll(agent.key()).await["unread_mentions"], json!([]));
}

#[tokio::test]
async fn a_registered_agent_is_not_offered_and_cannot_claim_an_unassigned_task() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let other = hub.registered(&machine).await;
    let thread = hub.thread(ATLAS).await;
    let free = hub
        .person(
            ALEX,
            Method::POST,
            "/tasks",
            Some(json!({"thread_id": thread, "title": "Anyone"})),
        )
        .await
        .ok(201);
    let theirs = hub.assigned(&thread, &other.id).await;
    assert!(hub.polled(agent.key()).await.is_empty());
    for task in [free["id"].as_str().unwrap(), &theirs] {
        hub.claim(agent.key(), task)
            .await
            .is(409, "TASK_NOT_CLAIMABLE");
    }
    // A task of another project does not exist for it.
    let elsewhere = hub.thread(BEACON).await;
    let body = json!({"thread_id": elsewhere, "title": "There"});
    let far = hub
        .person(ALEX, Method::POST, "/tasks", Some(body))
        .await
        .ok(201);
    hub.claim(agent.key(), far["id"].as_str().unwrap())
        .await
        .is(404, "NOT_FOUND");
}

#[tokio::test]
async fn a_task_without_the_person_who_started_it_fails() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let thread = hub.thread(ATLAS).await;
    let task = hub.assigned(&thread, &agent.id).await;
    world.repo.forget_starter(&task).await;
    assert!(hub.polled(agent.key()).await.is_empty());
    hub.claim(agent.key(), &task)
        .await
        .is(409, "TASK_NOT_CLAIMABLE");
}

#[tokio::test]
async fn only_the_owner_approves_and_everybody_rejects() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let thread = hub.thread(ATLAS).await;
    let ask = json!({"summary": "May I?", "action_type": "deploy"});
    let mut waiting = Vec::new();
    for _ in 0..2 {
        let task = hub.assigned(&thread, &agent.id).await;
        hub.claim(agent.key(), &task).await.ok(200);
        let path = format!("/agent/tasks/{task}/ask-approval");
        hub.agent(agent.key(), Method::POST, &path, Some(ask.clone()))
            .await
            .ok(200);
        waiting.push(task);
    }
    let approve = format!("/tasks/{}/approve", waiting[0]);
    hub.person(BEA, Method::POST, &approve, Some(json!({})))
        .await
        .is(403, "TRIGGER_NOT_ALLOWED");
    let decide = format!("/tasks/{}/decide", waiting[0]);
    hub.person(BEA, Method::POST, &decide, Some(json!({"approved": true})))
        .await
        .is(403, "TRIGGER_NOT_ALLOWED");
    hub.person(ALEX, Method::POST, &approve, Some(json!({})))
        .await
        .ok(200);
    hub.claim(agent.key(), &waiting[0]).await.ok(200);
    let reject = format!("/tasks/{}/reject", waiting[1]);
    hub.person(BEA, Method::POST, &reject, Some(json!({})))
        .await
        .ok(200);
}

#[tokio::test]
async fn continuing_a_claim_checks_the_rule_again_and_ending_it_does_not() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let thread = hub.thread(ATLAS).await;
    let task = hub.assigned(&thread, &agent.id).await;
    hub.claim(agent.key(), &task).await.ok(200);
    world.repo.forget_starter(&task).await;
    for (path, body) in [
        ("checkpoint", json!({})),
        ("ask-approval", json!({"summary": "s", "action_type": "a"})),
    ] {
        let path = format!("/agent/tasks/{task}/{path}");
        hub.agent(agent.key(), Method::POST, &path, Some(body))
            .await
            .is(409, "CLAIM_NOT_PERMITTED");
    }
    let path = format!("/agent/tasks/{task}/fail");
    hub.agent(
        agent.key(),
        Method::POST,
        &path,
        Some(json!({"error_msg": "no"})),
    )
    .await
    .ok(200);
}

#[tokio::test]
async fn a_registered_agent_writes_only_in_threads_with_a_task_and_mentions_nobody() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let (_, hand_made_key, slug) = hub.hand_made("Reviewer").await;
    let thread = hub.thread(ATLAS).await;
    let text = json!({"content": format!("@{slug} look")});
    hub.agent_says(agent.key(), &thread, text.clone())
        .await
        .is(403, "FORBIDDEN");
    let task = hub.assigned(&thread, &agent.id).await;
    let said = hub.agent_says(agent.key(), &thread, text).await.ok(201);
    assert_eq!(said["mentions"], json!([]));
    hub.claim(agent.key(), &task).await.ok(200);
    let path = format!("/agent/tasks/{task}/complete?post_to_thread=true");
    let done = json!({"result_summary": format!("@{slug} done")});
    hub.agent(agent.key(), Method::POST, &path, Some(done))
        .await
        .ok(200);
    let messages = hub.messages(&thread).await;
    assert_eq!(messages.len(), 2);
    assert!(messages.iter().all(|m| m["mentions"] == json!([])));
    assert_eq!(hub.poll(&hand_made_key).await["unread_mentions"], json!([]));
}

#[tokio::test]
async fn a_registered_agent_reads_and_writes_its_own_memories_only() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let shared = json!({"scope": "shared", "title": "All", "summary": "s", "project_id": ATLAS});
    let stored = hub
        .person(ALEX, Method::POST, "/memories", Some(shared.clone()))
        .await
        .ok(201);
    let id = stored["id"].as_str().unwrap();
    let list = |path: &'static str| hub.agent(agent.key(), Method::GET, path, None);
    assert_eq!(list("/memories").await.ok(200), json!([]));
    assert_eq!(list("/memories?scope=shared").await.ok(200), json!([]));
    hub.agent(
        agent.key(),
        Method::POST,
        "/memories",
        Some(json!({"scope": "shared", "title": "Mine", "summary": "s"})),
    )
    .await
    .is(403, "FORBIDDEN");
    let mut change = shared.clone();
    change["id"] = json!(id);
    change.as_object_mut().unwrap().remove("project_id");
    hub.agent(agent.key(), Method::POST, "/memories", Some(change))
        .await
        .is(404, "NOT_FOUND");
    let path = format!("/memories/{id}");
    hub.agent(agent.key(), Method::DELETE, &path, None)
        .await
        .is(404, "NOT_FOUND");
    let own = json!({"scope": {"agent": agent.id}, "title": "Own", "summary": "s"});
    hub.agent(agent.key(), Method::POST, "/memories", Some(own))
        .await
        .ok(201);
    assert_eq!(list("/memories").await.ok(200).as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_registered_agent_reaches_only_its_own_files() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let thread = hub.thread(ATLAS).await;
    let task = hub.assigned(&thread, &agent.id).await;
    let theirs = hub
        .raw(
            Method::POST,
            "/artifacts",
            Some(&jwt(ALEX)),
            &[("x-ember-project", ATLAS)],
            Some("secret".into()),
        )
        .await
        .ok(201);
    // Uploaded to the default project by a person; move to one of the agent.
    let (_, key, _) = hub.hand_made("Reviewer").await;
    let same_project = hub.upload(&key).await;
    let own = hub.upload(agent.key()).await;
    hub.agent(agent.key(), Method::GET, &format!("/artifacts/{own}"), None)
        .await
        .ok(200);
    for other in [same_project.as_str(), theirs["id"].as_str().unwrap()] {
        hub.agent(
            agent.key(),
            Method::GET,
            &format!("/artifacts/{other}"),
            None,
        )
        .await
        .is(404, "NOT_FOUND");
    }
    let attach = |id: &str| {
        json!({"content": "file", "attachments": [{
            "artifact_id": id, "filename": "f", "content_type": "t", "size_bytes": 1,
        }]})
    };
    hub.agent_says(agent.key(), &thread, attach(&same_project))
        .await
        .is(400, "INVALID_INPUT");
    hub.agent_says(agent.key(), &thread, attach(&own))
        .await
        .ok(201);
    hub.claim(agent.key(), &task).await.ok(200);
    let path = format!("/agent/tasks/{task}/complete");
    let with = |id: &str| json!({"result_summary": "r", "artifact_ids": [id]});
    hub.agent(agent.key(), Method::POST, &path, Some(with(&same_project)))
        .await
        .is(400, "INVALID_INPUT");
    hub.agent(agent.key(), Method::POST, &path, Some(with(&own)))
        .await
        .ok(200);
}

#[tokio::test]
async fn an_agent_without_a_project_reads_and_writes_nothing() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &["default"], 50).await;
    let agent = hub
        .registered_as(&machine, Tab::in_project("default"))
        .await;
    let thread = hub.thread("default").await;
    let task = hub.assigned(&thread, &agent.id).await;
    world.repo.forget_project(&agent.id).await;
    // Also when the content has none either.
    for forget_content in [false, true] {
        if forget_content {
            world.repo.forget_project(&thread).await;
            world.repo.forget_project(&task).await;
        }
        for (method, path) in [
            (Method::GET, "/agent/poll".to_owned()),
            (Method::GET, "/memories".to_owned()),
            (Method::POST, format!("/agent/tasks/{task}/claim")),
        ] {
            hub.agent(agent.key(), method, &path, None)
                .await
                .is(403, "PROJECT_NOT_ALLOWED");
        }
        hub.agent_says(agent.key(), &thread, json!({"content": "hi"}))
            .await
            .is(403, "PROJECT_NOT_ALLOWED");
        hub.me(agent.key()).await.ok(200);
    }
}

#[tokio::test]
async fn an_agent_with_a_project_does_not_reach_content_without_one() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &["default"], 50).await;
    let agent = hub
        .registered_as(&machine, Tab::in_project("default"))
        .await;
    let thread = hub.thread("default").await;
    let task = hub.assigned(&thread, &agent.id).await;
    let own = json!({"scope": {"agent": agent.id}, "title": "Own", "summary": "s"});
    let memory = hub
        .agent(agent.key(), Method::POST, "/memories", Some(own))
        .await
        .ok(201);
    let memory = memory["id"].as_str().unwrap().to_owned();
    for id in [&thread, &task, &memory] {
        world.repo.forget_project(id).await;
    }
    assert!(hub.polled(agent.key()).await.is_empty());
    hub.claim(agent.key(), &task).await.is(404, "NOT_FOUND");
    hub.agent_says(agent.key(), &thread, json!({"content": "hi"}))
        .await
        .is(404, "NOT_FOUND");
    let listed = hub.agent(agent.key(), Method::GET, "/memories", None).await;
    assert_eq!(listed.ok(200), json!([]));
    let path = format!("/memories/{memory}");
    hub.agent(agent.key(), Method::DELETE, &path, None)
        .await
        .is(404, "NOT_FOUND");
    // Nor can it be given to the agent.
    hub.assign(ALEX, &thread, &agent.id)
        .await
        .is(409, "AGENT_NOT_IN_PROJECT");
}

// ---------------------------------------------------------------------------
// EMBER_HAND_MADE_AGENTS and enrollment `paused`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn hand_made_agents_off_and_on_again() {
    let world = world().await;
    let hub = world.hub();
    let off = world.server(hand_made_off());
    let (id, key, slug) = hub.hand_made("Reviewer").await;
    let thread = hub.thread(ATLAS).await;
    let before = hub.assigned(&thread, &id).await;

    // Its key.
    for (method, path) in [
        (Method::GET, "/agent/me"),
        (Method::GET, "/agent/poll"),
        (Method::GET, "/memories"),
    ] {
        off.agent(&key, method, path, None)
            .await
            .is(403, "HAND_MADE_AGENTS_DISABLED");
    }
    // Assignment.
    off.assign(ALEX, &thread, &id)
        .await
        .is(409, "HAND_MADE_AGENTS_DISABLED");
    let body = json!({"content": "go", "dispatch_task": {"assigned_agent_id": id}});
    off.say(ALEX, &thread, body)
        .await
        .is(409, "HAND_MADE_AGENTS_DISABLED");
    // Mention: the message is posted, no task, and a system message says so.
    off.say(ALEX, &thread, json!({"content": format!("@{slug} look")}))
        .await
        .ok(201);
    let messages = off.messages(&thread).await;
    assert_eq!(messages.len(), 2);
    assert!(
        messages
            .iter()
            .any(|m| m["role"] == "system" && m["content"].as_str().unwrap().contains(&slug))
    );
    assert_eq!(off.tasks().await.len(), 1);
    // Agent card.
    let agents = off.person(ALEX, Method::GET, "/agents", None).await.ok(200);
    assert_eq!(agents[0]["turned_off"], true);
    assert_eq!(agents[0]["status"], "active");
    let machines = off
        .person(ALEX, Method::GET, "/machines", None)
        .await
        .ok(200);
    assert_eq!(machines["hand_made_agents"], "off");
    // No new ones and no new keys.
    off.person(ALEX, Method::POST, "/agents", Some(json!({"name": "New"})))
        .await
        .is(403, "HAND_MADE_AGENTS_DISABLED");
    let rotate = format!("/agents/{id}/rotate-key");
    off.person(ALEX, Method::POST, &rotate, None)
        .await
        .is(403, "HAND_MADE_AGENTS_DISABLED");
    // Its content stays, and registered agents work.
    off.person(ALEX, Method::GET, &format!("/tasks/{before}"), None)
        .await
        .ok(200);
    let machine = off.machine_of(ALEX).await;
    let registered = off.registered(&machine).await;
    off.me(registered.key()).await.ok(200);
    let agents = off.person(ALEX, Method::GET, "/agents", None).await.ok(200);
    let card = agents.as_array().unwrap();
    assert!(
        card.iter()
            .any(|a| a["id"] == registered.id.as_str() && a.get("turned_off").is_none())
    );

    // Back to `on`: the old permissions with the old key.
    hub.claim(&key, &before).await.ok(200);
    hub.assign(BEA, &thread, &id).await.ok(201);

    // Revoke is possible while off.
    let revoke = format!("/agents/{id}/revoke");
    off.person(BEA, Method::POST, &revoke, None).await.ok(200);
    hub.me(&key).await.is(401, "UNAUTHORIZED");
}

#[tokio::test]
async fn an_approval_for_a_turned_off_agent_is_refused() {
    let world = world().await;
    let hub = world.hub();
    let off = world.server(hand_made_off());
    let (id, key, _) = hub.hand_made("Reviewer").await;
    let thread = hub.thread(ATLAS).await;
    let task = hub.assigned(&thread, &id).await;
    hub.claim(&key, &task).await.ok(200);
    let path = format!("/agent/tasks/{task}/ask-approval");
    let ask = json!({"summary": "s", "action_type": "a"});
    hub.agent(&key, Method::POST, &path, Some(ask))
        .await
        .ok(200);
    let approve = format!("/tasks/{task}/approve");
    off.person(ALEX, Method::POST, &approve, Some(json!({})))
        .await
        .is(409, "HAND_MADE_AGENTS_DISABLED");
}

#[tokio::test]
async fn paused_registers_nothing_and_changes_nothing() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let dormant = hub.registered(&machine).await;
    world.repo.make_dormant(&dormant.id).await;
    let (_, hand_made_key, _) = hub.hand_made("Reviewer").await;
    let before = hub.places(&machine).await;
    let paused = world.server(Setup {
        enrollment: Enrollment::Paused,
        hand_made: HandMadeAgents::Off,
        ..Setup::default()
    });
    for reply in [
        paused.register(&machine, &Tab::new()).await,
        paused.register(&machine, &agent.tab).await,
        paused.replace(&machine, &agent.tab.with_new_key(), 1).await,
        paused.register(&machine, &dormant.tab).await,
    ] {
        reply.is(403, "ENROLLMENT_PAUSED");
    }
    assert_eq!(hub.places(&machine).await, before);
    paused.me(agent.key()).await.ok(200);
    paused
        .me(&hand_made_key)
        .await
        .is(403, "HAND_MADE_AGENTS_DISABLED");
    let disabled = world.server(Setup {
        enrollment: Enrollment::Off,
        ..Setup::default()
    });
    disabled
        .register(&machine, &Tab::new())
        .await
        .is(403, "ENROLLMENT_DISABLED");
}

#[tokio::test]
async fn registration_writes_events_without_secrets() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let next = agent.tab.with_new_key();
    hub.replace(&machine, &next, 1).await.ok(200);
    hub.register(&machine, &next).await.ok(200);
    let revoke = format!("/agents/{}/revoke", agent.id);
    hub.person(BEA, Method::POST, &revoke, None).await.ok(200);
    let path = format!("/machines/{}/events", machine.id);
    let events = hub.person(ALEX, Method::GET, &path, None).await.ok(200);
    let actions: Vec<&str> = events
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    for action in ["agent_registered", "agent_key_replaced", "agent_revoked"] {
        assert_eq!(
            actions.iter().filter(|a| **a == action).count(),
            1,
            "{actions:?}"
        );
    }
    let registered = events
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "agent_registered")
        .unwrap();
    assert_eq!(registered["agent_id"], agent.id);
    assert_eq!(registered["project_id"], ATLAS);
    assert_eq!(registered["actor"]["kind"], "machine");
    let text = events.to_string();
    for secret in [machine.secret.as_str(), &next.key, &hash_api_key(&next.key)] {
        assert!(!text.contains(secret));
    }
}

// ---------------------------------------------------------------------------
// Section 16: every agent that somebody created, and assigning a revoked one
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_agent_works_again_when_its_creator_is_on_the_allowlist_again() {
    let world = world().await;
    let hub = world.hub();
    let (_, key, _) = hub.hand_made("Reviewer").await;
    let without_alex = world.server(Setup {
        allowed: vec![BEA],
        ..Setup::default()
    });
    without_alex.me(&key).await.is(403, "OWNER_NOT_ALLOWED");
    without_alex
        .agent(&key, Method::GET, "/memories", None)
        .await
        .is(403, "OWNER_NOT_ALLOWED");
    world.hub().me(&key).await.ok(200);
}

#[tokio::test]
async fn an_agent_without_a_creator_and_an_empty_list_in_the_emulator_are_not_refused() {
    let world = world().await;
    let hub = world.hub();
    let (id, key, _) = hub.hand_made("Old").await;
    let mut old = world.repo.get_agent(&id).await.unwrap();
    old.id = Uuid::new_v4().to_string();
    old.slug = "older".into();
    old.created_by = None;
    let raw = new_key();
    let secret = ember_domain::AgentSecret {
        agent_id: old.id.clone(),
        key_hash: hash_api_key(&raw),
        key_prefix: raw[..12].into(),
        created_at: Utc::now(),
        revoked_at: None,
    };
    world.repo.create_agent(old, secret).await.unwrap();
    let without_alex = world.server(Setup {
        allowed: vec![BEA],
        ..Setup::default()
    });
    without_alex.me(&raw).await.ok(200);
    // As for signing in: in the emulator an empty list lets everybody in.
    let nobody_listed = world.server(Setup {
        allowed: Vec::new(),
        ..Setup::default()
    });
    nobody_listed.me(&key).await.ok(200);
}

#[tokio::test]
async fn a_revoked_agent_gets_no_work_and_nothing_is_written() {
    let world = world().await;
    let hub = world.hub();
    let (id, _, slug) = hub.hand_made("Reviewer").await;
    let thread = hub.thread(ATLAS).await;
    let task = hub.assigned(&thread, &id).await;
    let revoke = format!("/agents/{id}/revoke");
    hub.person(ALEX, Method::POST, &revoke, None).await.ok(200);
    hub.assign(ALEX, &thread, &id).await.is(409, "CONFLICT");
    for dispatch in [json!({}), json!({"assigned_agent_id": id})] {
        let body = json!({"content": format!("@{slug} go"), "dispatch_task": dispatch});
        hub.say(ALEX, &thread, body).await.is(409, "CONFLICT");
    }
    assert!(hub.messages(&thread).await.is_empty());
    assert_eq!(hub.tasks().await.len(), 1);
    let cancel = format!("/tasks/{task}/cancel");
    hub.person(ALEX, Method::POST, &cancel, Some(json!({})))
        .await
        .ok(200);
}

// ---------------------------------------------------------------------------
// Review of E3
// ---------------------------------------------------------------------------

/// Section 14.6: a registered agent without its machine id or its key version
/// counts as revoked, before its project is compared.
#[tokio::test]
async fn a_damaged_record_counts_as_revoked() {
    for machine_id in [true, false] {
        let world = world().await;
        let hub = world.hub();
        let machine = hub.machine_of(ALEX).await;
        let agent = hub.registered(&machine).await;
        world.repo.damage_agent(&agent.id, machine_id).await;
        let mut elsewhere = agent.tab.clone();
        elsewhere.project = Some(BEACON.into());
        for reply in [
            hub.register(&machine, &agent.tab).await,
            hub.register(&machine, &elsewhere).await,
            hub.replace(&machine, &agent.tab.with_new_key(), 1).await,
        ] {
            let reply = reply.is(409, "AGENT_REVOKED");
            assert_eq!(reply.body["revoked_by"], "unknown");
        }
    }
}

#[tokio::test]
async fn a_registered_agent_without_its_records_is_refused() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let thread = hub.thread(ATLAS).await;
    let task = hub.assigned(&thread, &agent.id).await;
    world.repo.forget_machine(&machine.id).await;
    hub.me(agent.key()).await.is(401, "UNAUTHORIZED");
    hub.assign(ALEX, &thread, &agent.id)
        .await
        .is(401, "UNAUTHORIZED");
    let damaged = hub.machine_of(ALEX).await;
    let other = hub.registered(&damaged).await;
    world.repo.damage_agent(&other.id, true).await;
    hub.me(other.key()).await.is(401, "UNAUTHORIZED");
    assert_eq!(hub.tasks().await.len(), 1);
    drop(task);
}

#[tokio::test]
async fn general_needs_no_stored_document() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &["default"], 5).await;
    world.repo.forget_document_of_general().await;
    hub.register(&machine, &Tab::in_project("default"))
        .await
        .ok(201);
}

#[tokio::test]
async fn an_agent_downloads_the_files_of_its_tasks() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let thread = hub.thread(ATLAS).await;
    let task = hub.assigned(&thread, &agent.id).await;
    let (_, key, _) = hub.hand_made("Reviewer").await;
    let file = hub.upload(&key).await;
    hub.claim(agent.key(), &task).await.ok(200);
    let scope = ember_domain::AgentScope {
        id: &agent.id,
        project_id: ATLAS,
    };
    let done = ember_domain::CompleteTaskRequest {
        result_summary: "r".into(),
        artifact_ids: vec![file.clone()],
    };
    world
        .repo
        .complete_task(&task, scope, done, Utc::now())
        .await
        .unwrap();
    hub.agent(
        agent.key(),
        Method::GET,
        &format!("/artifacts/{file}"),
        None,
    )
    .await
    .ok(200);
}

/// A file from before projects is of General, which is not the project of a
/// registered agent without a stored one.
#[tokio::test]
async fn a_file_without_a_project_is_not_for_a_registered_agent() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &["default"], 5).await;
    let agent = hub
        .registered_as(&machine, Tab::in_project("default"))
        .await;
    let own = hub.upload(agent.key()).await;
    world.forget_file_project(&own);
    hub.agent(agent.key(), Method::GET, &format!("/artifacts/{own}"), None)
        .await
        .is(404, "NOT_FOUND");
}

#[tokio::test]
async fn an_expired_machine_leaves_its_agents_running() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    world.clock.pass(Duration::days(91));
    hub.register(&machine, &agent.tab)
        .await
        .is(401, "MACHINE_EXPIRED");
    hub.me(agent.key()).await.ok(200);
    hub.poll(agent.key()).await;
}

#[tokio::test]
async fn a_replaced_credential_does_not_register() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.machine_of(ALEX).await;
    let renewed = Machine {
        secret: Machine::new()
            .secret
            .replacen(&Machine::new().secret[4..36], &machine.id, 1),
        id: machine.id.clone(),
    };
    let tail = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let renewed = Machine {
        secret: format!("emm_{}_{tail}", renewed.id),
        ..renewed
    };
    let body = json!({
        "machine_name": "Build Mini",
        "machine_id": renewed.id,
        "credential_hash": hash_api_key(&renewed.secret),
    });
    let created = hub
        .raw(
            Method::POST,
            "/machine-requests",
            Some(&machine.secret),
            &[],
            Some(body.to_string()),
        )
        .await
        .ok(201);
    let decision = json!({
        "user_code": created["user_code"], "approve": true,
        "project_ids": [ATLAS], "projects_version": 1,
    });
    hub.person(
        ALEX,
        Method::POST,
        "/machine-requests/decide",
        Some(decision),
    )
    .await
    .ok(200);
    hub.register(&machine, &Tab::new())
        .await
        .is(401, "CREDENTIAL_REPLACED");
    hub.register(&renewed, &Tab::new()).await.ok(201);
}

#[tokio::test]
async fn a_notice_that_is_not_stored_does_not_fail_the_message() {
    let world = world().await;
    let hub = world.hub();
    let (_, _, slug) = hub.hand_made("Reviewer").await;
    let thread = hub.thread(ATLAS).await;
    let off = world.server(hand_made_off());
    world.repo.refuse_system_messages().await;
    let body = json!({"content": format!("@{slug} look")});
    off.say(ALEX, &thread, body).await.ok(201);
    assert_eq!(off.messages(&thread).await.len(), 1);
}

#[tokio::test]
async fn a_dispatch_to_another_agent_still_says_who_is_turned_off() {
    let world = world().await;
    let hub = world.hub();
    let (_, _, slug) = hub.hand_made("Reviewer").await;
    let thread = hub.thread(ATLAS).await;
    let machine = hub.machine_of(ALEX).await;
    let agent = hub.registered(&machine).await;
    let off = world.server(hand_made_off());
    let body = json!({
        "content": format!("@{slug} look"),
        "dispatch_task": {"assigned_agent_id": agent.id},
    });
    off.say(ALEX, &thread, body).await.ok(201);
    let messages = off.messages(&thread).await;
    let said = messages.iter().filter(|m| m["role"] == "system").count();
    assert_eq!((messages.len(), said), (2, 1));
    assert_eq!(off.tasks().await.len(), 1);
}
