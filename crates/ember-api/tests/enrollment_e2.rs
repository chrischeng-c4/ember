//! Machine requests, approval, renewal and the machine list: E2 of agent
//! enrollment (`docs/design/agent-enrollment.md`, sections 3, 4, 5.4, 13, 14
//! and 17, and `docs/design/projects.md`, section 12.2).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request};
use base64::Engine;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ember_api::{AppState, router};
use ember_domain::{ClientIpFromRight, Enrollment, NewProject, hash_api_key};
use ember_infra::{
    AgentAuth, EmberInfra, EmberRuntimeConfig, HumanAuth, InMemoryRepository, LocalArtifactStore,
    ProjectAdmin, ProjectStore, RecordingNotifier,
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const ALEX: &str = "demo-user-a";
const BEA: &str = "demo-user-b";
const ATLAS: &str = "6f1d9c2a-0b7e-4a53-9a1f-2f4c8d5e7b10";
const BEACON: &str = "7a2e0d3b-1c8f-4b64-8b20-3a5d9e6f8c21";

/// The time of the hubs of a test. It only moves when a test moves it.
#[derive(Clone)]
struct Clock(Arc<Mutex<DateTime<Utc>>>);

impl Clock {
    fn new() -> Self {
        // The start of a 10-minute window, so that a test does not cross one.
        Self(Arc::new(Mutex::new(
            Utc.with_ymd_and_hms(2027, 1, 10, 12, 0, 0).unwrap(),
        )))
    }

    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }

    fn pass(&self, time: Duration) {
        *self.0.lock().unwrap() += time;
    }
}

struct Setup {
    enrollment: Enrollment,
    ip: ClientIpFromRight,
    allowed: Vec<&'static str>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            enrollment: Enrollment::On,
            ip: ClientIpFromRight::Off,
            allowed: vec![ALEX, BEA],
        }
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
        clock: Clock::new(),
        notifier: Arc::new(RecordingNotifier::new()),
        data_dir: std::env::temp_dir().join(format!("ember-e2-{}", Uuid::new_v4())),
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
            client_ip_from_right: Some(setup.ip),
            hand_made_agents: None,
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

impl Hub {
    async fn raw(
        &self,
        method: Method,
        path: &str,
        bearer: Option<&str>,
        forwarded: &[&str],
        body: Option<String>,
    ) -> Reply {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("content-type", "application/json");
        if let Some(bearer) = bearer {
            request = request.header("authorization", format!("Bearer {bearer}"));
        }
        for value in forwarded {
            request = request.header("x-forwarded-for", *value);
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

    async fn request_from(&self, machine: &Credential, old: Option<&str>, via: &[&str]) -> Reply {
        let body = json!({
            "machine_name": "Build Mini",
            "machine_id": machine.id,
            "credential_hash": machine.hash(),
        });
        self.raw(
            Method::POST,
            "/machine-requests",
            old,
            via,
            Some(body.to_string()),
        )
        .await
    }

    async fn request(&self, machine: &Credential) -> Reply {
        self.request_from(machine, None, &[]).await
    }

    async fn renew(&self, new: &Credential, old: &Credential) -> Reply {
        self.request_from(new, Some(&old.secret), &[]).await
    }

    async fn status(&self, bearer: &str) -> Reply {
        self.raw(
            Method::POST,
            "/machine-requests/status",
            Some(bearer),
            &[],
            None,
        )
        .await
    }

    async fn machine(&self, bearer: &str) -> Reply {
        self.raw(Method::GET, "/machine", Some(bearer), &[], None)
            .await
    }

    async fn lookup(&self, uid: &str, code: &str) -> Reply {
        let body = json!({ "user_code": code });
        self.person(uid, Method::POST, "/machine-requests/lookup", Some(body))
            .await
    }

    async fn decide(&self, uid: &str, body: Value) -> Reply {
        self.person(uid, Method::POST, "/machine-requests/decide", Some(body))
            .await
    }

    async fn approve(&self, uid: &str, code: &str) -> Reply {
        self.decide(uid, approval(code, &[ATLAS])).await
    }

    /// A machine that `uid` approved for `projects`.
    async fn connected(&self, uid: &str, projects: &[&str]) -> Credential {
        let machine = Credential::new();
        let code = code_of(&self.request(&machine).await.ok(201));
        self.decide(uid, approval(&code, projects)).await.ok(200);
        machine
    }

    async fn patch(&self, uid: &str, machine: &str, projects: &[&str], version: u64) -> Reply {
        let body = json!({"project_ids": projects, "projects_version": version});
        self.person(
            uid,
            Method::PATCH,
            &format!("/machines/{machine}"),
            Some(body),
        )
        .await
    }

    async fn listed(&self, machine: &str) -> Value {
        let body = self
            .person(ALEX, Method::GET, "/machines", None)
            .await
            .ok(200);
        body["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == machine)
            .cloned()
            .unwrap_or_else(|| panic!("{machine} is not listed: {body}"))
    }

    async fn events(&self, machine: &str) -> Vec<Value> {
        self.person(
            ALEX,
            Method::GET,
            &format!("/machines/{machine}/events"),
            None,
        )
        .await
        .ok(200)
        .as_array()
        .unwrap()
        .clone()
    }
}

#[derive(Clone)]
struct Credential {
    id: String,
    secret: String,
}

impl Credential {
    fn new() -> Self {
        Self::of(Uuid::new_v4().simple().to_string())
    }

    fn of(id: String) -> Self {
        let random = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        Self {
            secret: format!("emm_{id}_{random}"),
            id,
        }
    }

    /// Another credential of the same machine.
    fn next(&self) -> Self {
        Self::of(self.id.clone())
    }

    fn hash(&self) -> String {
        hash_api_key(&self.secret)
    }
}

fn approval(code: &str, projects: &[&str]) -> Value {
    json!({"user_code": code, "approve": true, "project_ids": projects})
}

fn renewal(code: &str, projects: &[&str], version: u64) -> Value {
    let mut body = approval(code, projects);
    body["projects_version"] = json!(version);
    body
}

fn denial(code: &str) -> Value {
    json!({"user_code": code, "approve": false})
}

fn code_of(created: &Value) -> String {
    created["user_code"].as_str().expect("user_code").to_owned()
}

fn time(value: &Value) -> DateTime<Utc> {
    value.as_str().expect("time").parse().expect("RFC 3339")
}

fn ids(projects: &Value) -> Vec<&str> {
    let mut ids: Vec<&str> = projects
        .as_array()
        .expect("projects")
        .iter()
        .map(|p| p.as_str().or_else(|| p["id"].as_str()).expect("id"))
        .collect();
    ids.sort_unstable();
    ids
}

// ---------------------------------------------------------------------------
// Connect, states and codes (sections 3.1, 3.2 and 3.4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_machine_is_connected_from_request_to_status() {
    let world = world().await;
    let hub = world.hub();
    let machine = Credential::new();
    let created = hub.request(&machine).await.ok(201);
    let code = code_of(&created);
    assert_eq!(code.len(), 9, "{code}");
    assert_eq!(&code[4..5], "-");
    assert_eq!(created["interval_secs"], 5);
    assert_eq!(
        time(&created["expires_at"]),
        world.clock.now() + Duration::minutes(10)
    );
    let status = hub.status(&machine.secret).await.ok(200);
    assert_eq!(status["state"], "pending");
    assert!(status.get("machine").is_none(), "{status}");

    let typed = code.to_lowercase().replace('-', " ");
    let seen = hub.lookup(ALEX, &typed).await.ok(200);
    assert_eq!(seen["machine_name"], "Build Mini");
    assert_eq!(time(&seen["requested_at"]), world.clock.now());
    assert_eq!(seen["owner_agents"], 0);
    assert_eq!(seen["owner_machines"], 0);
    assert!(seen["renewal"].is_null(), "{seen}");

    let decided = hub.approve(ALEX, &code).await.ok(200);
    assert_eq!(decided["state"], "approved");

    world.clock.pass(Duration::seconds(5));
    let status = hub.status(&machine.secret).await.ok(200);
    assert_eq!(status["state"], "approved");
    assert_eq!(status["approved_by_name"], format!("{ALEX}@ember.local"));
    let own = hub.machine(&machine.secret).await.ok(200);
    assert_eq!(status["machine"], own);
    assert_eq!(own["id"], machine.id.as_str());
    assert_eq!(own["max_agents"], 50);
    assert_eq!(own["places_used"], 0);
    assert_eq!(
        time(&own["expires_at"]),
        world.clock.now() - Duration::seconds(5) + Duration::days(30)
    );
    assert_eq!(
        own["projects"],
        json!([{"id": ATLAS, "name": "Atlas", "slug": "atlas", "status": "active"}])
    );

    let listed = hub.listed(&machine.id).await;
    assert_eq!(listed["name"], "Build Mini");
    assert_eq!(listed["owner_uid"], ALEX);
    assert_eq!(ids(&listed["project_ids"]), [ATLAS]);
    assert_eq!(listed["projects_version"], 1);
    let list = hub
        .person(BEA, Method::GET, "/machines", None)
        .await
        .ok(200);
    assert_eq!(list["enrollment"], "on");
    assert_eq!(list["hand_made_agents"], "on");
    let text = list.to_string() + &own.to_string() + &status.to_string();
    assert!(!text.contains(&machine.hash()), "a hash is shown");
    assert!(!text.contains("hash"), "{text}");

    let events = hub.events(&machine.id).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["action"], "machine_approved");
    assert_eq!(events[0]["actor"], json!({"kind": "user", "id": ALEX}));
    assert_eq!(events[0]["machine_id"], machine.id.as_str());
    assert_eq!(
        events[0]["credential_prefix"],
        format!("emm_{}", &machine.id[..8])
    );
    let text = events[0].to_string();
    assert!(!text.contains(&machine.hash()) && !text.contains(&machine.secret));
    assert!(!text.contains(&code.replace('-', "")), "{text}");

    let pushed = world.notifier.recorded().await;
    assert_eq!(pushed.len(), 1, "{pushed:?}");
    assert_eq!(pushed[0].0, ALEX);
    let text = format!("{pushed:?}");
    assert!(!text.contains(&code) && !text.contains(&machine.secret));

    let other = Credential::new();
    let code = code_of(&hub.request(&other).await.ok(201));
    let seen = hub.lookup(ALEX, &code).await.ok(200);
    assert_eq!(seen["owner_machines"], 1);
    assert_eq!(hub.lookup(BEA, &code).await.ok(200)["owner_machines"], 0);
}

#[tokio::test]
async fn an_approval_has_bounds_and_needs_a_project() {
    let world = world().await;
    let hub = world.hub();
    let machine = Credential::new();
    let code = code_of(&hub.request(&machine).await.ok(201));
    let many: Vec<String> = (0..51).map(|_| Uuid::new_v4().to_string()).collect();
    let cases = [
        (json!({"days": 0}), 400, "INVALID_INPUT"),
        (json!({"days": 91}), 400, "INVALID_INPUT"),
        (json!({"max_agents": 0}), 400, "INVALID_INPUT"),
        (json!({"max_agents": 101}), 400, "INVALID_INPUT"),
        (json!({"project_ids": []}), 400, "PROJECT_REQUIRED"),
        (json!({ "project_ids": many }), 400, "INVALID_INPUT"),
        (json!({"project_ids": [Uuid::new_v4()]}), 404, "NOT_FOUND"),
        (json!({"project_ids": ["a/b"]}), 404, "NOT_FOUND"),
    ];
    for (change, status, error) in cases {
        let mut body = approval(&code, &[ATLAS]);
        for (name, value) in change.as_object().unwrap() {
            body[name] = value.clone();
        }
        hub.decide(ALEX, body).await.is(status, error);
    }
    let mut body = approval(&code, &[ATLAS]);
    body.as_object_mut().unwrap().remove("project_ids");
    hub.decide(ALEX, body).await.is(400, "PROJECT_REQUIRED");
    hub.person(
        ALEX,
        Method::POST,
        &format!("/projects/{BEACON}/archive"),
        None,
    )
    .await
    .ok(200);
    hub.decide(ALEX, approval(&code, &[ATLAS, BEACON]))
        .await
        .is(409, "PROJECT_ARCHIVED");
    assert_eq!(
        hub.status(&machine.secret).await.ok(200)["state"],
        "pending"
    );
    hub.machine(&machine.secret).await.is(401, "UNAUTHORIZED");

    let mut body = approval(&code, &[ATLAS, "default", ATLAS]);
    body["days"] = json!(90);
    body["max_agents"] = json!(100);
    hub.decide(ALEX, body).await.ok(200);
    let approved_at = world.clock.now();
    // Its refusal above is remembered for 5 seconds.
    world.clock.pass(Duration::seconds(5));
    let own = hub.machine(&machine.secret).await.ok(200);
    assert_eq!(own["max_agents"], 100);
    assert_eq!(ids(&own["projects"]), [ATLAS, "default"]);
    assert_eq!(time(&own["expires_at"]), approved_at + Duration::days(90));
}

#[tokio::test]
async fn each_code_error() {
    let world = world().await;
    let hub = world.hub();
    for code in ["BBBB-BBBB", "not a code", ""] {
        hub.lookup(ALEX, code).await.is(404, "CODE_NOT_FOUND");
    }
    hub.approve(ALEX, "BBBB-BBBB")
        .await
        .is(404, "CODE_NOT_FOUND");

    let machine = Credential::new();
    let code = code_of(&hub.request(&machine).await.ok(201));
    let first = hub.approve(ALEX, &code).await.ok(200);
    // The same owner and the same decision: the first result.
    assert_eq!(hub.approve(ALEX, &code).await.ok(200), first);
    assert_eq!(hub.events(&machine.id).await.len(), 1);
    assert_eq!(world.notifier.recorded().await.len(), 1);
    hub.decide(ALEX, denial(&code)).await.is(409, "CODE_USED");
    hub.decide(ALEX, approval(&code, &[BEACON]))
        .await
        .is(409, "CODE_USED");
    hub.approve(BEA, &code).await.is(409, "CODE_USED");
    hub.lookup(ALEX, &code).await.is(409, "CODE_USED");

    let denied = Credential::new();
    let code = code_of(&hub.request(&denied).await.ok(201));
    assert_eq!(
        hub.decide(ALEX, denial(&code)).await.ok(200)["state"],
        "denied"
    );
    assert_eq!(
        hub.decide(ALEX, denial(&code)).await.ok(200)["state"],
        "denied"
    );
    hub.approve(ALEX, &code).await.is(409, "CODE_USED");
    assert_eq!(hub.status(&denied.secret).await.ok(200)["state"], "denied");
    hub.machine(&denied.secret).await.is(401, "UNAUTHORIZED");

    let late = Credential::new();
    let code = code_of(&hub.request(&late).await.ok(201));
    world.clock.pass(Duration::seconds(599));
    hub.lookup(ALEX, &code).await.ok(200);
    world.clock.pass(Duration::seconds(1));
    hub.lookup(ALEX, &code).await.is(410, "CODE_EXPIRED");
    hub.approve(ALEX, &code).await.is(410, "CODE_EXPIRED");
    hub.decide(ALEX, denial(&code))
        .await
        .is(410, "CODE_EXPIRED");
    assert_eq!(hub.status(&late.secret).await.ok(200)["state"], "expired");
}

#[tokio::test]
async fn ten_wrong_codes_in_ten_minutes_block_that_user_on_every_instance() {
    let world = world().await;
    let (one, two) = (world.hub(), world.hub());
    let machine = Credential::new();
    let code = code_of(&one.request(&machine).await.ok(201));
    for turn in 0..10 {
        let hub = if turn % 2 == 0 { &one } else { &two };
        if turn % 2 == 0 {
            hub.lookup(ALEX, "BBBB-BBBB")
                .await
                .is(404, "CODE_NOT_FOUND");
        } else {
            hub.approve(ALEX, "CCCC-CCCC")
                .await
                .is(404, "CODE_NOT_FOUND");
        }
    }
    for hub in [&one, &two] {
        let reply = hub.lookup(ALEX, &code).await.is(429, "RATE_LIMITED");
        assert_eq!(reply.retry_after, Some(600));
        hub.approve(ALEX, &code).await.is(429, "RATE_LIMITED");
    }
    one.lookup(BEA, &code).await.ok(200);
    world.clock.pass(Duration::minutes(10));
    // The next window: the code has expired, but the user may try again.
    one.lookup(ALEX, &code).await.is(410, "CODE_EXPIRED");
}

#[tokio::test]
async fn a_repeated_request_gets_the_same_code_and_is_not_counted() {
    let world = world().await;
    let setup = || Setup {
        ip: ClientIpFromRight::Position(1),
        ..Setup::default()
    };
    let (one, two) = (world.server(setup()), world.server(setup()));
    let machine = Credential::new();
    let from = &["203.0.113.7"];
    let first = one.request_from(&machine, None, from).await.ok(201);
    world.clock.pass(Duration::seconds(30));
    for turn in 0..8 {
        let hub = if turn % 2 == 0 { &one } else { &two };
        // An instance answers a repeat once in 5 seconds.
        world.clock.pass(Duration::seconds(5));
        let again = hub.request_from(&machine, None, from).await.ok(200);
        assert_eq!(again, first);
    }
    // The same credential for another machine id is another request.
    let body = json!({
        "machine_name": "x", "machine_id": Uuid::new_v4().simple().to_string(),
        "credential_hash": machine.hash(),
    });
    one.raw(
        Method::POST,
        "/machine-requests",
        None,
        from,
        Some(body.to_string()),
    )
    .await
    .is(409, "CONFLICT");
}

#[tokio::test]
async fn bad_requests_are_refused_and_not_echoed() {
    let world = world().await;
    let hub = world.hub();
    let machine = Credential::new();
    let good = json!({
        "machine_name": "Mini", "machine_id": machine.id, "credential_hash": machine.hash(),
    });
    for (name, value) in [
        ("machine_name", json!("  ")),
        ("machine_name", json!("x".repeat(65))),
        ("machine_id", json!("nope")),
        ("credential_hash", json!("abc")),
        ("credential_hash", json!(machine.hash().to_uppercase())),
        ("credential_hash", json!([machine.hash()])),
    ] {
        let mut body = good.clone();
        body[name] = value;
        let reply = hub
            .raw(
                Method::POST,
                "/machine-requests",
                None,
                &[],
                Some(body.to_string()),
            )
            .await
            .is(400, "INVALID_INPUT");
        assert!(!reply.body.to_string().contains(&machine.hash()));
    }
    let large = format!("{{\"machine_name\":\"{}\"}}", "x".repeat(5000));
    for path in ["/machine-requests", "/machine-requests/status"] {
        let bearer = path.ends_with("status").then_some(&*machine.secret);
        let reply = hub
            .raw(Method::POST, path, bearer, &[], Some(large.clone()))
            .await;
        assert_eq!(reply.status, 413, "{path}: {}", reply.body);
    }
}

// ---------------------------------------------------------------------------
// The public endpoints (section 3.3)
// ---------------------------------------------------------------------------

fn behind(position: u32) -> Setup {
    Setup {
        ip: ClientIpFromRight::Position(position),
        ..Setup::default()
    }
}

#[tokio::test]
async fn five_requests_for_each_source_across_instances() {
    let world = world().await;
    let (one, two) = (world.server(behind(1)), world.server(behind(1)));
    for turn in 0..5 {
        let hub = if turn % 2 == 0 { &one } else { &two };
        hub.request_from(&Credential::new(), None, &["203.0.113.7"])
            .await
            .ok(201);
    }
    world.clock.pass(Duration::seconds(100));
    for hub in [&one, &two, &one] {
        let reply = hub
            .request_from(&Credential::new(), None, &["203.0.113.7"])
            .await
            .is(429, "RATE_LIMITED");
        assert_eq!(reply.retry_after, Some(500));
    }
    one.request_from(&Credential::new(), None, &["203.0.113.8"])
        .await
        .ok(201);
    world.clock.pass(Duration::seconds(500));
    two.request_from(&Credential::new(), None, &["203.0.113.7"])
        .await
        .ok(201);
}

#[tokio::test]
async fn sixty_requests_for_the_hub_and_renewals_count_for_their_machine() {
    let world = world().await;
    let (one, two) = (world.hub(), world.hub());
    let first = one.connected(ALEX, &[ATLAS]).await;
    for turn in 1..60 {
        let hub = if turn % 2 == 0 { &one } else { &two };
        hub.request(&Credential::new()).await.ok(201);
    }
    one.request(&Credential::new())
        .await
        .is(429, "RATE_LIMITED");
    two.request(&Credential::new())
        .await
        .is(429, "RATE_LIMITED");
    // A flood of new requests does not stop renewals: 5 for the machine.
    for turn in 0..5 {
        let hub = if turn % 2 == 0 { &one } else { &two };
        hub.renew(&first.next(), &first).await.ok(201);
    }
    for hub in [&one, &two] {
        hub.renew(&first.next(), &first)
            .await
            .is(429, "RATE_LIMITED");
    }
}

#[tokio::test]
async fn a_source_at_its_limit_does_not_use_up_the_hub() {
    let world = world().await;
    let hub = world.server(behind(1));
    for _ in 0..30 {
        let _ = world
            .server(behind(1))
            .request_from(&Credential::new(), None, &["203.0.113.7"])
            .await;
    }
    for turn in 0..55 {
        let source = format!("198.51.100.{turn}");
        hub.request_from(&Credential::new(), None, &[&source])
            .await
            .ok(201);
    }
    hub.request_from(&Credential::new(), None, &["198.51.100.200"])
        .await
        .is(429, "RATE_LIMITED");
}

#[tokio::test]
async fn only_the_entry_at_the_position_counts() {
    let world = world().await;
    // The client writes the left entries; the balancer appends two.
    let hub = world.server(behind(2));
    for turn in 0..5 {
        let fake = format!("10.0.0.{turn}, 10.1.0.{turn}");
        hub.request_from(&Credential::new(), None, &[&fake, "203.0.113.7, 192.0.2.1"])
            .await
            .ok(201);
    }
    hub.request_from(
        &Credential::new(),
        None,
        &["1.2.3.4, 203.0.113.7, 192.0.2.1"],
    )
    .await
    .is(429, "RATE_LIMITED");
    // Somebody who writes that address does not block it for another one.
    hub.request_from(
        &Credential::new(),
        None,
        &["203.0.113.9, 203.0.113.8, 192.0.2.1"],
    )
    .await
    .ok(201);
}

#[tokio::test]
async fn too_few_entries_share_no_counter_and_the_hub_limit_still_holds() {
    let world = world().await;
    let hub = world.server(behind(3));
    for _ in 0..60 {
        hub.request_from(&Credential::new(), None, &["203.0.113.7"])
            .await
            .ok(201);
    }
    hub.request_from(&Credential::new(), None, &["203.0.113.7"])
        .await
        .is(429, "RATE_LIMITED");
}

#[tokio::test]
async fn ipv6_sources_count_by_their_64_bit_prefix() {
    let world = world().await;
    let hub = world.server(behind(1));
    for turn in 0..5 {
        let source = format!("2001:db8:1:2:{turn}::1");
        hub.request_from(&Credential::new(), None, &[&source])
            .await
            .ok(201);
    }
    hub.request_from(&Credential::new(), None, &["2001:db8:1:2:ffff:ffff::9"])
        .await
        .is(429, "RATE_LIMITED");
    hub.request_from(&Credential::new(), None, &["2001:db8:1:3::1"])
        .await
        .ok(201);
}

#[tokio::test]
async fn status_says_nothing_about_what_it_does_not_know() {
    let world = world().await;
    let hub = world.hub();
    let machine = Credential::new();
    hub.request(&machine).await.ok(201);
    let unknown = hub.status(&Credential::new().secret).await;
    let wrong = hub.status(&machine.next().secret).await;
    // Kept one day after it ends; then it counts as deleted.
    world.clock.pass(Duration::days(1) + Duration::minutes(10));
    let deleted = hub.status(&machine.secret).await;
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.code(), "REQUEST_NOT_FOUND");
    assert_eq!(unknown, wrong);
    assert_eq!(unknown, deleted);
    for bad in ["emm_x", "emb_0123", &machine.secret[..40]] {
        hub.status(bad).await.is(401, "UNAUTHORIZED");
        hub.machine(bad).await.is(401, "UNAUTHORIZED");
        hub.request_from(&Credential::new(), Some(bad), &[])
            .await
            .is(401, "UNAUTHORIZED");
    }
}

#[tokio::test]
async fn status_answers_once_in_5_seconds_and_120_times_a_minute_for_a_source() {
    let world = world().await;
    let hub = world.server(behind(1));
    let machine = Credential::new();
    hub.request_from(&machine, None, &["203.0.113.7"])
        .await
        .ok(201);
    let ask = |secret: String, source: String| {
        let hub = &hub;
        async move {
            hub.raw(
                Method::POST,
                "/machine-requests/status",
                Some(&secret),
                &[&source],
                None,
            )
            .await
        }
    };
    let source = "203.0.113.7".to_owned();
    ask(machine.secret.clone(), source.clone()).await.ok(200);
    world.clock.pass(Duration::seconds(3));
    let reply = ask(machine.secret.clone(), source.clone())
        .await
        .is(429, "RATE_LIMITED");
    assert_eq!(reply.retry_after, Some(2));
    world.clock.pass(Duration::seconds(2));
    ask(machine.secret.clone(), source.clone()).await.ok(200);

    world.clock.pass(Duration::seconds(55));
    for _ in 0..120 {
        ask(Credential::new().secret, source.clone())
            .await
            .is(404, "REQUEST_NOT_FOUND");
    }
    ask(Credential::new().secret, source.clone())
        .await
        .is(429, "RATE_LIMITED");
    ask(Credential::new().secret, "203.0.113.8".into())
        .await
        .is(404, "REQUEST_NOT_FOUND");
}

// ---------------------------------------------------------------------------
// Renewal (section 3.5)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_new_request_cannot_take_an_existing_machine() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &[ATLAS]).await;
    hub.request(&machine.next()).await.is(409, "MACHINE_EXISTS");
    hub.request_from(&machine.next(), Some(&machine.next().secret), &[])
        .await
        .is(409, "MACHINE_EXISTS");
    let other = hub.connected(ALEX, &[ATLAS]).await;
    hub.request_from(&machine.next(), Some(&other.secret), &[])
        .await
        .is(409, "MACHINE_EXISTS");
    // Two requests for a new id: the approval checks again.
    let id = Uuid::new_v4().simple().to_string();
    let (first, second) = (Credential::of(id.clone()), Credential::of(id));
    let one = code_of(&hub.request(&first).await.ok(201));
    let two = code_of(&hub.request(&second).await.ok(201));
    hub.approve(ALEX, &one).await.ok(200);
    hub.approve(BEA, &two).await.is(409, "MACHINE_EXISTS");
}

#[tokio::test]
async fn a_renewal_replaces_credential_expiry_and_limit_of_the_same_machine() {
    let world = world().await;
    let hub = world.hub();
    let old = hub.connected(ALEX, &[ATLAS, BEACON]).await;
    world.repo.alter_machine(&old.id, false, 10).await;
    let approved_at = world.clock.now();
    world.clock.pass(Duration::days(29));
    let new = old.next();
    let code = code_of(&hub.renew(&new, &old).await.ok(201));
    // A lost response: the same request gives the same code.
    assert_eq!(code_of(&hub.renew(&new, &old).await.ok(200)), code);
    let seen = hub.lookup(ALEX, &code).await.ok(200);
    let renewal_of = &seen["renewal"];
    assert_eq!(renewal_of["machine_id"], old.id.as_str());
    assert_eq!(renewal_of["name"], "Build Mini");
    assert_eq!(time(&renewal_of["approved_at"]), approved_at);
    assert!(renewal_of["last_registration_at"].is_null());
    assert_eq!(renewal_of["places_used"], 10);
    assert_eq!(
        time(&renewal_of["expires_at"]),
        approved_at + Duration::days(30)
    );
    assert_eq!(ids(&renewal_of["project_ids"]), [ATLAS, BEACON]);
    assert_eq!(renewal_of["projects_version"], 1);
    // The old credential works until the owner approves.
    hub.machine(&old.secret).await.ok(200);
    hub.machine(&new.secret).await.is(401, "UNAUTHORIZED");

    hub.decide(BEA, renewal(&code, &[ATLAS, BEACON], 1))
        .await
        .is(403, "NOT_MACHINE_OWNER");
    let mut body = renewal(&code, &[ATLAS, BEACON], 1);
    body.as_object_mut().unwrap().remove("projects_version");
    hub.decide(ALEX, body).await.is(400, "INVALID_INPUT");
    let mut body = renewal(&code, &[ATLAS, BEACON], 1);
    body["days"] = json!(10);
    body["max_agents"] = json!(1);
    hub.decide(ALEX, body.clone()).await.ok(200);
    hub.decide(ALEX, body).await.ok(200);

    let renewed_at = world.clock.now();
    // Its refusal above is remembered for 5 seconds.
    world.clock.pass(Duration::seconds(5));
    let own = hub.machine(&new.secret).await.ok(200);
    assert_eq!(own["id"], old.id.as_str());
    assert_eq!(own["max_agents"], 1);
    assert_eq!(own["places_used"], 10);
    assert_eq!(time(&own["expires_at"]), renewed_at + Duration::days(10));
    assert_eq!(ids(&own["projects"]), [ATLAS, BEACON]);
    let listed = hub.listed(&old.id).await;
    assert_eq!(listed["projects_version"], 1, "the list did not change");
    let events = hub.events(&old.id).await;
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0]["action"], "machine_renewed");
    assert_eq!(world.notifier.recorded().await.len(), 2);

    // The replaced credential can do nothing, and is told so.
    // (Its request of 29 days ago is deleted, so its status is not found.)
    for reply in [
        hub.machine(&old.secret).await,
        hub.renew(&old.next(), &old).await,
    ] {
        let reply = reply.is(401, "CREDENTIAL_REPLACED");
        assert_eq!(
            time(&reply.body["renewed_at"]),
            renewed_at,
            "{}",
            reply.body
        );
    }
    // Its own request, sent again after a lost response, still finds its code.
    world.clock.pass(Duration::seconds(5));
    assert_eq!(code_of(&hub.renew(&new, &old).await.ok(200)), code);
    assert_eq!(hub.status(&new.secret).await.ok(200)["state"], "approved");
}

#[tokio::test]
async fn of_two_renewals_of_one_machine_only_one_is_approved() {
    let world = world().await;
    let hub = world.hub();
    let old = hub.connected(ALEX, &[ATLAS]).await;
    let (real, thief) = (old.next(), old.next());
    let one = code_of(&hub.renew(&real, &old).await.ok(201));
    let two = code_of(&hub.renew(&thief, &old).await.ok(201));
    hub.decide(ALEX, renewal(&one, &[ATLAS], 1)).await.ok(200);
    hub.decide(ALEX, renewal(&two, &[ATLAS], 1))
        .await
        .is(409, "MACHINE_EXISTS");
    hub.machine(&thief.secret).await.is(401, "UNAUTHORIZED");
    hub.machine(&real.secret).await.ok(200);
    // The replaced one asks for the status of its own request of today.
    hub.status(&old.secret).await.is(401, "CREDENTIAL_REPLACED");
}

#[tokio::test]
async fn a_renewal_can_change_the_projects_from_the_present_version_only() {
    let world = world().await;
    let hub = world.hub();
    let old = hub.connected(ALEX, &[ATLAS]).await;
    let new = old.next();
    let code = code_of(&hub.renew(&new, &old).await.ok(201));
    hub.patch(ALEX, &old.id, &[ATLAS, BEACON], 1).await.ok(200);
    let reply = hub
        .decide(ALEX, renewal(&code, &[ATLAS, "default"], 1))
        .await
        .is(409, "PROJECTS_CHANGED");
    assert_eq!(ids(&reply.body["project_ids"]), [ATLAS, BEACON]);
    assert_eq!(reply.body["projects_version"], 2);
    hub.decide(ALEX, renewal(&code, &[BEACON], 2)).await.ok(200);
    assert_eq!(hub.listed(&old.id).await["projects_version"], 3);
    assert_eq!(
        ids(&hub.machine(&new.secret).await.ok(200)["projects"]),
        [BEACON]
    );
}

#[tokio::test]
async fn a_renewal_is_too_late_after_30_days_and_refused_when_revoked() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &[ATLAS]).await;
    world.clock.pass(Duration::days(30));
    // Expired: only what takes access away, and its own state.
    hub.machine(&machine.secret).await.ok(200);
    world.clock.pass(Duration::days(30) - Duration::minutes(5));
    let new = machine.next();
    let code = code_of(&hub.renew(&new, &machine).await.ok(201));
    let other = code_of(&hub.renew(&machine.next(), &machine).await.ok(201));
    hub.decide(ALEX, renewal(&code, &[ATLAS], 1)).await.ok(200);
    hub.machine(&new.secret).await.ok(200);

    let stale = hub.connected(ALEX, &[ATLAS]).await;
    world.clock.pass(Duration::days(60) - Duration::minutes(5));
    let code = code_of(&hub.renew(&stale.next(), &stale).await.ok(201));
    world.clock.pass(Duration::minutes(6));
    hub.decide(ALEX, renewal(&code, &[ATLAS], 1))
        .await
        .is(409, "RENEWAL_TOO_LATE");
    hub.renew(&stale.next(), &stale)
        .await
        .is(409, "RENEWAL_TOO_LATE");
    drop(other);

    let renewed = hub.connected(ALEX, &[ATLAS]).await;
    let code = code_of(&hub.renew(&renewed.next(), &renewed).await.ok(201));
    world.repo.alter_machine(&renewed.id, true, 0).await;
    hub.decide(ALEX, renewal(&code, &[ATLAS], 1))
        .await
        .is(409, "MACHINE_REVOKED");
    hub.renew(&renewed.next(), &renewed)
        .await
        .is(401, "MACHINE_REVOKED");
    hub.machine(&renewed.secret)
        .await
        .is(401, "MACHINE_REVOKED");
}

#[tokio::test]
async fn an_owner_outside_the_allowlist_cannot_ask_for_a_renewal() {
    let world = world().await;
    let machine = world.hub().connected(BEA, &[ATLAS]).await;
    let without = world.server(Setup {
        allowed: vec![ALEX],
        ..Setup::default()
    });
    without
        .renew(&machine.next(), &machine)
        .await
        .is(403, "OWNER_NOT_ALLOWED");
    // It can still read its own state.
    without.machine(&machine.secret).await.ok(200);
}

// ---------------------------------------------------------------------------
// `paused` and `off` (section 13)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn paused_stops_requests_and_decisions_and_nothing_else() {
    let world = world().await;
    let on = world.hub();
    let paused = world.server(Setup {
        enrollment: Enrollment::Paused,
        ..Setup::default()
    });
    let approved = Credential::new();
    let code = code_of(&on.request(&approved).await.ok(201));
    on.approve(ALEX, &code).await.ok(200);
    let waiting = Credential::new();
    let pending = code_of(&on.request(&waiting).await.ok(201));

    paused
        .request(&Credential::new())
        .await
        .is(403, "ENROLLMENT_PAUSED");
    paused.request(&waiting).await.is(403, "ENROLLMENT_PAUSED");
    paused
        .renew(&approved.next(), &approved)
        .await
        .is(403, "ENROLLMENT_PAUSED");
    paused
        .lookup(ALEX, &pending)
        .await
        .is(403, "ENROLLMENT_PAUSED");
    paused
        .approve(ALEX, &pending)
        .await
        .is(403, "ENROLLMENT_PAUSED");
    paused
        .decide(ALEX, denial(&pending))
        .await
        .is(403, "ENROLLMENT_PAUSED");

    // A machine approved before the pause finishes its login.
    assert_eq!(
        paused.status(&approved.secret).await.ok(200)["state"],
        "approved"
    );
    assert_eq!(
        paused.status(&waiting.secret).await.ok(200)["state"],
        "pending"
    );
    paused.machine(&approved.secret).await.ok(200);
    let list = paused
        .person(ALEX, Method::GET, "/machines", None)
        .await
        .ok(200);
    assert_eq!(list["enrollment"], "paused");
    paused.events(&approved.id).await;
    paused.patch(ALEX, &approved.id, &[BEACON], 1).await.ok(200);
}

#[tokio::test]
async fn off_refuses_to_connect_machines_and_answers_the_rest() {
    let world = world().await;
    let machine = world.hub().connected(ALEX, &[ATLAS]).await;
    let off = world.server(Setup {
        enrollment: Enrollment::Off,
        ..Setup::default()
    });
    off.request(&Credential::new())
        .await
        .is(403, "ENROLLMENT_DISABLED");
    off.lookup(ALEX, "BBBB-BBBB")
        .await
        .is(403, "ENROLLMENT_DISABLED");
    off.approve(ALEX, "BBBB-BBBB")
        .await
        .is(403, "ENROLLMENT_DISABLED");
    off.status(&machine.secret).await.ok(200);
    off.machine(&machine.secret).await.ok(200);
    let list = off
        .person(ALEX, Method::GET, "/machines", None)
        .await
        .ok(200);
    assert_eq!(list["enrollment"], "off");
}

// ---------------------------------------------------------------------------
// The projects of a machine (section 5.4 and projects.md 12.2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_owner_changes_the_projects_and_nothing_else() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &[ATLAS]).await;
    let before = hub.listed(&machine.id).await;
    hub.patch(BEA, &machine.id, &[BEACON], 1)
        .await
        .is(403, "NOT_MACHINE_OWNER");
    hub.patch(ALEX, &machine.id, &[], 1)
        .await
        .is(400, "PROJECT_REQUIRED");
    let many: Vec<String> = (0..51).map(|_| Uuid::new_v4().to_string()).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    hub.patch(ALEX, &machine.id, &many, 1)
        .await
        .is(400, "INVALID_INPUT");
    hub.patch(ALEX, &Uuid::new_v4().simple().to_string(), &[BEACON], 1)
        .await
        .is(404, "NOT_FOUND");
    assert_eq!(hub.listed(&machine.id).await, before);
    world.clock.pass(Duration::days(40));

    let changed = hub
        .patch(ALEX, &machine.id, &[BEACON, "default"], 1)
        .await
        .ok(200);
    assert_eq!(ids(&changed["project_ids"]), [BEACON, "default"]);
    assert_eq!(changed["projects_version"], 2);
    for field in ["expires_at", "max_agents", "approved_at", "renewed_at"] {
        assert_eq!(changed[field], before[field], "{field}");
    }
    hub.machine(&machine.secret).await.ok(200);
    let events = hub.events(&machine.id).await;
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0]["action"], "machine_projects_changed");
    assert_eq!(ids(&events[0]["added"]), [BEACON, "default"]);
    assert_eq!(ids(&events[0]["removed"]), [ATLAS]);

    // A second dialog with the same version writes nothing.
    let reply = hub
        .patch(ALEX, &machine.id, &[ATLAS], 1)
        .await
        .is(409, "PROJECTS_CHANGED");
    assert_eq!(ids(&reply.body["project_ids"]), [BEACON, "default"]);
    assert_eq!(reply.body["projects_version"], 2);
    // The same list again: a repeat after a lost response.
    hub.patch(ALEX, &machine.id, &["default", BEACON], 1)
        .await
        .ok(200);
    assert_eq!(hub.events(&machine.id).await.len(), 2);
    assert_eq!(hub.listed(&machine.id).await["projects_version"], 2);
}

#[tokio::test]
async fn an_archived_project_can_stay_but_not_be_added() {
    let world = world().await;
    let hub = world.hub();
    let machine = hub.connected(ALEX, &[ATLAS]).await;
    let other = hub.connected(ALEX, &["default"]).await;
    hub.person(
        ALEX,
        Method::POST,
        &format!("/projects/{ATLAS}/archive"),
        None,
    )
    .await
    .ok(200);
    hub.patch(ALEX, &other.id, &[ATLAS], 1)
        .await
        .is(409, "PROJECT_ARCHIVED");
    hub.patch(ALEX, &machine.id, &[ATLAS, BEACON], 1)
        .await
        .ok(200);
    let own = hub.machine(&machine.secret).await.ok(200);
    assert_eq!(own["projects"][0]["status"], "archived");
    world.repo.alter_machine(&machine.id, true, 0).await;
    hub.patch(ALEX, &machine.id, &[BEACON], 2)
        .await
        .is(409, "MACHINE_REVOKED");
}

#[tokio::test]
async fn a_new_project_can_be_added_to_machines() {
    let world = world().await;
    let hub = world.hub();
    let mine = hub.connected(ALEX, &[ATLAS]).await;
    let also = hub.connected(ALEX, &[ATLAS]).await;
    let theirs = hub.connected(BEA, &[ATLAS]).await;
    let id = Uuid::new_v4().to_string();
    let create = |machines: Value| {
        let body = json!({"id": id, "name": "Comet", "machine_ids": machines});
        hub.person(ALEX, Method::POST, "/projects", Some(body))
    };
    let count = || async {
        hub.person(ALEX, Method::GET, "/projects", None)
            .await
            .ok(200)
            .as_array()
            .unwrap()
            .len()
    };
    let before = count().await;
    create(json!([mine.id, theirs.id]))
        .await
        .is(403, "NOT_MACHINE_OWNER");
    create(json!([mine.id, Uuid::new_v4().simple().to_string()]))
        .await
        .is(403, "NOT_MACHINE_OWNER");
    world.repo.alter_machine(&also.id, true, 0).await;
    create(json!([mine.id, also.id]))
        .await
        .is(409, "MACHINE_REVOKED");
    world.repo.alter_machine(&also.id, false, 0).await;
    assert_eq!(count().await, before, "no project was written");
    assert_eq!(hub.listed(&mine.id).await["projects_version"], 1);

    create(json!([mine.id, also.id])).await.ok(201);
    for machine in [&mine, &also] {
        let listed = hub.listed(&machine.id).await;
        assert_eq!(ids(&listed["project_ids"]), {
            let mut both = vec![ATLAS, id.as_str()];
            both.sort_unstable();
            both
        });
        assert_eq!(listed["projects_version"], 2);
        let events = hub.events(&machine.id).await;
        assert_eq!(events[0]["action"], "machine_projects_changed");
        assert_eq!(ids(&events[0]["added"]), [id.as_str()]);
    }
    // A dialog that was open before cannot remove the new project.
    hub.patch(ALEX, &mine.id, &[ATLAS, BEACON], 1)
        .await
        .is(409, "PROJECTS_CHANGED");

    // The same set again, in another order and twice: nothing changes, also
    // for a machine whose list changed since.
    hub.patch(ALEX, &mine.id, &[ATLAS], 2).await.ok(200);
    let answered = create(json!([also.id, mine.id, also.id])).await.ok(200);
    assert!(answered.get("created_machines").is_none(), "{answered}");
    assert_eq!(ids(&hub.listed(&mine.id).await["project_ids"]), [ATLAS]);
    assert_eq!(hub.listed(&also.id).await["projects_version"], 2);
    for other in [
        json!([mine.id]),
        json!([]),
        json!([mine.id, also.id, theirs.id]),
    ] {
        create(other).await.is(409, "CONFLICT");
    }
    assert_eq!(hub.listed(&mine.id).await["projects_version"], 3);
}

#[tokio::test]
async fn a_full_list_takes_no_new_project() {
    let world = world().await;
    let hub = world.hub();
    let mut projects = vec![ATLAS.to_owned()];
    for turn in 0..49 {
        let id = Uuid::new_v4().to_string();
        world
            .repo
            .create_project_as(NewProject {
                id: id.clone(),
                name: format!("P{turn}"),
                created_by: ALEX.into(),
                created_at: Utc::now(),
            })
            .await
            .unwrap();
        projects.push(id);
    }
    let projects: Vec<&str> = projects.iter().map(String::as_str).collect();
    let machine = hub.connected(ALEX, &projects).await;
    let body = json!({"name": "Comet", "machine_ids": [machine.id]});
    hub.person(ALEX, Method::POST, "/projects", Some(body))
        .await
        .is(400, "INVALID_INPUT");
    assert_eq!(hub.listed(&machine.id).await["projects_version"], 1);
}

// ---------------------------------------------------------------------------
// Names, limits of refused credentials and the warning
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_notification_of_a_renewal_has_the_name_of_the_machine() {
    let world = world().await;
    let hub = world.hub();
    let old = hub.connected(ALEX, &[ATLAS]).await;
    let new = old.next();
    let body = json!({
        "machine_name": "Another name",
        "machine_id": new.id,
        "credential_hash": new.hash(),
    });
    let created = hub
        .raw(
            Method::POST,
            "/machine-requests",
            Some(&old.secret),
            &[],
            Some(body.to_string()),
        )
        .await
        .ok(201);
    hub.decide(ALEX, renewal(&code_of(&created), &[ATLAS], 1))
        .await
        .ok(200);
    let pushed = world.notifier.recorded().await;
    assert_eq!(pushed.len(), 2);
    assert_eq!(pushed[1].1.body, "Build Mini");
}

#[tokio::test]
async fn a_renewal_cannot_go_back_to_the_replaced_credential() {
    let world = world().await;
    let hub = world.hub();
    let first = hub.connected(ALEX, &[ATLAS]).await;
    let second = first.next();
    let code = code_of(&hub.renew(&second, &first).await.ok(201));
    hub.decide(ALEX, renewal(&code, &[ATLAS], 1)).await.ok(200);
    // The request of the first credential is deleted by now.
    world.clock.pass(Duration::days(2));
    hub.renew(&first, &second).await.is(400, "INVALID_INPUT");
    hub.machine(&second.secret).await.ok(200);
}

#[tokio::test]
async fn a_refused_credential_is_answered_once_in_5_seconds() {
    let world = world().await;
    let hub = world.hub();
    let new = Credential::new();
    let code = code_of(&hub.request(&new).await.ok(201));
    hub.machine(&new.secret).await.is(401, "UNAUTHORIZED");
    hub.approve(ALEX, &code).await.ok(200);
    // Refused before the store is read, so the approval is not seen yet.
    let reply = hub.machine(&new.secret).await.is(429, "RATE_LIMITED");
    assert_eq!(reply.retry_after, Some(5));
    world.clock.pass(Duration::seconds(5));
    // An accepted credential has no such limit.
    for _ in 0..3 {
        hub.machine(&new.secret).await.ok(200);
    }

    let stranger = Credential::new();
    hub.renew(&stranger.next(), &stranger)
        .await
        .is(401, "UNAUTHORIZED");
    hub.renew(&stranger.next(), &stranger)
        .await
        .is(429, "RATE_LIMITED");
}

#[tokio::test]
async fn a_source_has_120_refused_credentials_a_minute() {
    let world = world().await;
    let hub = world.server(behind(1));
    let get = |bearer: String, source: &'static str| {
        let hub = &hub;
        async move {
            hub.raw(Method::GET, "/machine", Some(&bearer), &[source], None)
                .await
        }
    };
    let good = Credential::new();
    let code = code_of(&hub.request(&good).await.ok(201));
    hub.approve(ALEX, &code).await.ok(200);
    // Accepted requests do not count.
    for _ in 0..130 {
        get(good.secret.clone(), "203.0.113.7").await.ok(200);
    }
    for turn in 0..120 {
        let reply = get(Credential::new().secret, "203.0.113.7").await;
        assert_eq!(reply.status, 401, "{turn}: {}", reply.body);
    }
    let stranger = Credential::new();
    let renewal = hub
        .request_from(&stranger.next(), Some(&stranger.secret), &["203.0.113.7"])
        .await
        .is(429, "RATE_LIMITED");
    assert_eq!(renewal.retry_after, Some(60));
    get(Credential::new().secret, "203.0.113.7")
        .await
        .is(429, "RATE_LIMITED");
    get(Credential::new().secret, "203.0.113.8")
        .await
        .is(401, "UNAUTHORIZED");
    world.clock.pass(Duration::seconds(60));
    get(Credential::new().secret, "203.0.113.7")
        .await
        .is(401, "UNAUTHORIZED");
}

/// What the hub logs on this thread.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn too_few_entries_are_warned_about_once_a_minute() {
    // With only one subscriber, another test's thread can decide that nobody
    // wants the warning. A second one prevents that.
    let _second = tracing::Dispatch::new(tracing_subscriber::fmt().finish());
    let log = Log::default();
    let written = log.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(move || written.clone())
            .finish(),
    );
    let warnings = || {
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        text.matches("the address of a caller is unknown").count()
    };
    let world = world().await;
    let hub = world.server(behind(3));
    let send = || hub.request_from_new("203.0.113.7");
    send().await;
    send().await;
    assert_eq!(warnings(), 1);
    world.clock.pass(Duration::seconds(59));
    send().await;
    assert_eq!(warnings(), 1);
    world.clock.pass(Duration::seconds(1));
    send().await;
    assert_eq!(warnings(), 2);
}

impl Hub {
    async fn request_from_new(&self, via: &str) {
        self.request_from(&Credential::new(), None, &[via])
            .await
            .ok(201);
    }
}
