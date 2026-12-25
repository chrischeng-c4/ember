//! The API of projects, the archive, and the project of what people create
//! (`docs/design/projects.md`, sections 2, 5.4, 8.4, 9 and 11).

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request};
use chrono::Utc;
use ember_api::{AppState, router};
use ember_domain::NewProject;
use ember_infra::{
    AgentAuth, EmberInfra, EmberRuntimeConfig, HumanAuth, InMemoryRepository, LocalArtifactStore,
    ProjectAdmin, ProjectStore, RecordingNotifier, Repository,
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const PERSON: &str = "demo-user-a";
const ATLAS: &str = "6f1d9c2a-0b7e-4a53-9a1f-2f4c8d5e7b10";

struct Hub {
    app: Router,
    repo: InMemoryRepository,
    notifier: Arc<RecordingNotifier>,
    data_dir: PathBuf,
    person: String,
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

fn token() -> String {
    use base64::Engine;
    let encode = |v: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    let now = Utc::now().timestamp();
    format!(
        "{}.{}.",
        encode(json!({"alg": "none", "typ": "JWT"})),
        encode(json!({
            "iss": "https://securetoken.google.com/demo-ember", "aud": "demo-ember",
            "sub": PERSON, "iat": now, "auth_time": now, "exp": now + 3600,
        }))
    )
}

/// A hub without any project document.
fn bare(projects_enabled: bool) -> Hub {
    let data_dir = std::env::temp_dir().join(format!("ember-p4-test-{}", Uuid::new_v4()));
    let repo = InMemoryRepository::new();
    let allowed_uids = vec![PERSON.to_owned()];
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
        projects_enabled,
        enrollment: Default::default(),
        client_ip_from_right: None,
        hand_made_agents: None,
    };
    let notifier = Arc::new(RecordingNotifier::new());
    let client_config = config.client_config();
    let infra = EmberInfra {
        config,
        repo: Arc::new(repo.clone()),
        artifacts: Arc::new(LocalArtifactStore::new(&data_dir)),
        push: notifier.clone(),
        human_auth: HumanAuth::new("demo-ember", &allowed_uids, true).expect("human auth"),
        agent_auth: AgentAuth::new(),
        client_config,
    };
    Hub {
        app: router(Arc::new(AppState::from_infra(infra)), None),
        repo,
        notifier,
        data_dir,
        person: token(),
    }
}

/// The backfill has run: General, the counter and the mark.
async fn backfilled(hub: &Hub) {
    hub.repo.ensure_default_project(Utc::now()).await.unwrap();
    hub.repo.ensure_project_counter().await.unwrap();
    hub.repo.record_backfill(true, Utc::now()).await.unwrap();
}

async fn hub() -> Hub {
    let hub = bare(true);
    backfilled(&hub).await;
    hub
}

struct Agent {
    key: String,
    id: String,
}

impl Hub {
    async fn raw(
        &self,
        method: Method,
        uri: &str,
        bearer: &str,
        headers: &[(&str, &str)],
        body: Option<String>,
    ) -> (u16, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {bearer}"));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request
            .body(body.map_or_else(Body::empty, Body::from))
            .expect("request");
        let response = self.app.clone().oneshot(request).await.expect("response");
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), 1 << 22).await.expect("body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn send(&self, method: Method, uri: &str, bearer: &str, body: Value) -> (u16, Value) {
        let body = (!body.is_null()).then(|| body.to_string());
        let headers = body.as_ref().map(|_| ("content-type", "application/json"));
        self.raw(method, uri, bearer, headers.as_slice(), body)
            .await
    }

    async fn get(&self, uri: &str) -> (u16, Value) {
        self.send(Method::GET, uri, &self.person, Value::Null).await
    }

    async fn post(&self, uri: &str, body: Value) -> (u16, Value) {
        self.send(Method::POST, uri, &self.person, body).await
    }

    async fn ok(&self, uri: &str, body: Value) -> Value {
        let (status, value) = self.post(uri, body).await;
        assert!(status < 300, "{uri}: {status} {value}");
        value
    }

    /// The status and code of a refusal of a person.
    async fn refused(&self, uri: &str, body: Value) -> (u16, String) {
        code(self.post(uri, body).await)
    }

    async fn project(&self, id: &str, name: &str) {
        self.ok("/api/v1/projects", json!({"id": id, "name": name}))
            .await;
    }

    async fn thread(&self, project: &str) -> String {
        let body = json!({"title": "t", "project_id": project});
        let thread = self.ok("/api/v1/threads", body).await;
        thread["id"].as_str().unwrap().to_owned()
    }

    async fn task(&self, thread: &str) -> String {
        let body = json!({"thread_id": thread, "title": "Deploy"});
        let task = self.ok("/api/v1/tasks", body).await;
        task["id"].as_str().unwrap().to_owned()
    }

    async fn task_of(&self, id: &str) -> Value {
        self.get(&format!("/api/v1/tasks/{id}")).await.1
    }

    /// An agent of `project`, stored directly: agents cannot choose a project
    /// over the API yet.
    async fn agent(&self, project: &str) -> Agent {
        let (key, key_prefix, key_hash) = ember_domain::generate_api_key();
        let id = Uuid::new_v4().to_string();
        let now = Utc::now();
        let profile = serde_json::from_value(json!({
            "id": id, "project_id": project, "name": "Bot", "slug": format!("bot-{id}"),
            "status": "active", "key_prefix": key_prefix, "created_at": now, "updated_at": now,
        }))
        .unwrap();
        let secret = ember_domain::AgentSecret {
            agent_id: id.clone(),
            key_hash,
            key_prefix,
            created_at: now,
            revoked_at: None,
        };
        self.repo.create_agent(profile, secret).await.unwrap();
        Agent { key, id }
    }

    async fn claim(&self, agent: &Agent, task: &str) -> (u16, Value) {
        let uri = format!("/api/v1/agent/tasks/{task}/claim");
        self.send(Method::POST, &uri, &agent.key, Value::Null).await
    }

    async fn archive(&self, project: &str, body: Value) -> (u16, Value) {
        self.post(&format!("/api/v1/projects/{project}/archive"), body)
            .await
    }

    async fn unarchive(&self, project: &str) -> (u16, Value) {
        self.post(
            &format!("/api/v1/projects/{project}/unarchive"),
            Value::Null,
        )
        .await
    }
}

fn code((status, body): (u16, Value)) -> (u16, String) {
    (status, body["code"].as_str().unwrap_or("").to_owned())
}

fn is(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_second_project_needs_the_flag_and_the_backfill() {
    let off = bare(false);
    backfilled(&off).await;
    let body = json!({"name": "Atlas"});
    assert_eq!(
        off.refused("/api/v1/projects", body.clone()).await,
        is(403, "PROJECTS_DISABLED")
    );

    let not_run = bare(true);
    assert_eq!(
        not_run.refused("/api/v1/projects", body.clone()).await,
        is(409, "BACKFILL_REQUIRED")
    );
    for action in ["archive", "unarchive"] {
        let uri = format!("/api/v1/projects/{ATLAS}/{action}");
        assert_eq!(
            not_run.refused(&uri, Value::Null).await,
            is(409, "BACKFILL_REQUIRED"),
            "{action}"
        );
    }
    // With a counter but without the mark.
    not_run.repo.ensure_project_counter().await.unwrap();
    assert_eq!(
        not_run.refused("/api/v1/projects", body).await,
        is(409, "BACKFILL_REQUIRED")
    );
}

#[tokio::test]
async fn every_entry_says_whether_a_project_can_be_created() {
    for (enabled, backfill_done, expected) in [
        (true, true, true),
        (true, false, false),
        (false, true, false),
        (false, false, false),
    ] {
        let hub = bare(enabled);
        if backfill_done {
            backfilled(&hub).await;
            // Also an archived one, and one that is not General.
            hub.repo
                .create_project(NewProject {
                    id: ATLAS.into(),
                    name: "Atlas".into(),
                    created_by: PERSON.into(),
                    created_at: Utc::now(),
                })
                .await
                .unwrap();
        }
        for uri in ["/api/v1/projects", "/api/projects?include=archived"] {
            let (status, listed) = hub.get(uri).await;
            assert_eq!(status, 200);
            let listed = listed.as_array().expect("a list");
            assert!(!listed.is_empty());
            for entry in listed {
                assert_eq!(
                    entry["can_create"],
                    json!(expected),
                    "enabled {enabled}, backfill {backfill_done}: {entry}"
                );
            }
        }
    }
}

#[tokio::test]
async fn create_read_and_rename() {
    let hub = hub().await;
    for prefix in ["/api/v1", "/api"] {
        let (status, listed) = hub.get(&format!("{prefix}/projects")).await;
        assert_eq!(status, 200);
        assert_eq!(listed[0]["id"], "default");
        assert_eq!(listed[0]["is_default"], true);
    }
    let body = json!({"id": ATLAS, "name": "  Atlas website  "});
    let (status, created) = hub.post("/api/v1/projects", body.clone()).await;
    assert_eq!(status, 201);
    assert_eq!(created["name"], "Atlas website");
    assert_eq!(created["slug"], "atlas-website");
    assert_eq!(created["is_default"], false);
    let (status, again) = hub.post("/api/v1/projects", body).await;
    assert_eq!((status, &again["id"]), (200, &created["id"]));
    assert_eq!(
        hub.refused("/api/v1/projects", json!({"id": ATLAS, "name": "Other"}))
            .await,
        is(409, "CONFLICT")
    );
    assert_eq!(
        hub.get("/api/v1/projects")
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        2
    );

    for bad in [
        json!({"name": " "}),
        json!({"name": "x".repeat(65)}),
        json!({"name": "ok", "id": "default"}),
        json!({"name": "ok", "id": "abc"}),
    ] {
        assert_eq!(
            hub.refused("/api/v1/projects", bad.clone()).await,
            is(400, "INVALID_INPUT"),
            "{bad}"
        );
    }

    let uri = format!("/api/v1/projects/{ATLAS}");
    let (status, renamed) = hub
        .send(Method::PATCH, &uri, &hub.person, json!({"name": "Atlas 2"}))
        .await;
    assert_eq!((status, &renamed["name"]), (200, &json!("Atlas 2")));
    assert_eq!(renamed["slug"], "atlas-website");
    assert_eq!(hub.get(&uri).await.1["name"], "Atlas 2");

    let unknown = "/api/v1/projects/9c04d1ee-0000-4000-8000-000000000000";
    assert_eq!(code(hub.get(unknown).await), is(404, "NOT_FOUND"));
    let patched = hub
        .send(Method::PATCH, unknown, &hub.person, json!({"name": "n"}))
        .await;
    assert_eq!(code(patched), is(404, "NOT_FOUND"));
}

#[tokio::test]
async fn two_creations_with_the_same_name_get_two_slugs() {
    let hub = hub().await;
    let create = || hub.ok("/api/v1/projects", json!({"name": "Atlas"}));
    let (one, two) = tokio::join!(create(), create());
    assert_ne!(one["id"], two["id"]);
    assert_ne!(one["slug"], two["slug"]);
}

#[tokio::test]
async fn at_the_limit_one_of_two_creations_succeeds() {
    let hub = hub().await;
    for n in 0..98 {
        hub.repo
            .create_project_as(NewProject {
                id: Uuid::new_v4().to_string(),
                name: format!("p{n}"),
                created_by: PERSON.into(),
                created_at: Utc::now(),
            })
            .await
            .unwrap();
    }
    let create = || hub.refused("/api/v1/projects", json!({"name": "last"}));
    let (one, two) = tokio::join!(create(), create());
    let mut got = [one.0, two.0];
    got.sort();
    assert_eq!(got, [201, 409]);
    assert!([one.1, two.1].contains(&"PROJECT_LIMIT".to_owned()));
}

// ---------------------------------------------------------------------------
// What people create
// ---------------------------------------------------------------------------

#[tokio::test]
async fn without_a_project_it_is_general_until_there_are_two() {
    let hub = hub().await;
    let thread = json!({"title": "t"});
    let memory = json!({"scope": "shared", "title": "m", "summary": "s"});
    let upload = |project: Option<&'static str>| {
        let headers: Vec<_> = project
            .map(|p| ("x-ember-project", p))
            .into_iter()
            .collect();
        let hub = &hub;
        async move {
            hub.raw(
                Method::POST,
                "/api/v1/artifacts",
                &hub.person,
                &headers,
                Some("data".into()),
            )
            .await
        }
    };
    assert_eq!(
        hub.ok("/api/v1/threads", thread.clone()).await["project_id"],
        "default"
    );
    assert_eq!(
        hub.ok("/api/v1/memories", memory.clone()).await["project_id"],
        "default"
    );
    assert_eq!(upload(None).await.1["project_id"], "default");

    hub.project(ATLAS, "Atlas").await;
    let not_chosen = is(409, "PROJECT_NOT_CHOSEN");
    let (status, body) = hub.post("/api/v1/threads", thread.clone()).await;
    assert_eq!(body["message"], "Reload this page to choose a project.");
    assert_eq!(code((status, body)), not_chosen);
    assert_eq!(
        hub.refused("/api/v1/memories", memory.clone()).await,
        not_chosen
    );
    assert_eq!(code(upload(None).await), not_chosen);
    assert_eq!(
        hub.get("/api/v1/threads").await.1.as_array().unwrap().len(),
        1
    );
    assert_eq!(
        hub.get("/api/v1/memories")
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Named.
    let in_atlas = json!({"title": "t", "project_id": ATLAS});
    assert_eq!(
        hub.ok("/api/v1/threads", in_atlas).await["project_id"],
        ATLAS
    );
    let mut named = memory.clone();
    named["project_id"] = json!(ATLAS);
    assert_eq!(hub.ok("/api/v1/memories", named).await["project_id"], ATLAS);
    assert_eq!(upload(Some(ATLAS)).await.1["project_id"], ATLAS);
    let unknown = json!({"title": "t", "project_id": "nowhere"});
    assert_eq!(
        hub.refused("/api/v1/threads", unknown).await,
        is(404, "NOT_FOUND")
    );
    assert_eq!(code(upload(Some("nowhere")).await), is(404, "NOT_FOUND"));

    // The only other one is archived: nothing to choose from.
    assert_eq!(hub.archive(ATLAS, Value::Null).await.0, 200);
    assert_eq!(
        hub.ok("/api/v1/threads", thread).await["project_id"],
        "default"
    );
}

#[tokio::test]
async fn a_project_never_changes() {
    let hub = hub().await;
    hub.project(ATLAS, "Atlas").await;
    let thread = hub.thread(ATLAS).await;
    let uri = format!("/api/v1/threads/{thread}");
    for value in [json!(ATLAS), json!("default"), Value::Null] {
        let body = json!({"title": "new", "project_id": value});
        let got = hub.send(Method::PATCH, &uri, &hub.person, body).await;
        assert_eq!(code(got), is(400, "PROJECT_FIXED"));
    }
    assert_eq!(hub.get(&uri).await.1["title"], "t");

    let mut memory = json!({"scope": "shared", "title": "m", "summary": "s", "project_id": ATLAS});
    let stored = hub.ok("/api/v1/memories", memory.clone()).await;
    memory["id"] = stored["id"].clone();
    memory["project_id"] = json!("default");
    assert_eq!(
        hub.refused("/api/v1/memories", memory.clone()).await,
        is(400, "PROJECT_FIXED")
    );
    memory.as_object_mut().unwrap().remove("project_id");
    assert_eq!(
        hub.ok("/api/v1/memories", memory).await["project_id"],
        ATLAS
    );
}

#[tokio::test]
async fn the_lists_filter_by_project() {
    let hub = hub().await;
    hub.project(ATLAS, "Atlas").await;
    for project in ["default", ATLAS] {
        let thread = hub.thread(project).await;
        hub.task(&thread).await;
        hub.agent(project).await;
        let memory =
            json!({"scope": "shared", "title": "m", "summary": "s", "project_id": project});
        hub.ok("/api/v1/memories", memory).await;
    }
    let kinds = ["threads", "tasks", "agents", "memories"];
    let projects = |list: Value| -> Vec<String> {
        let mut ids: Vec<String> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["project_id"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    };
    for kind in kinds {
        let all = hub.get(&format!("/api/v1/{kind}")).await.1;
        assert_eq!(projects(all), [ATLAS, "default"], "{kind}");
        let one = hub
            .get(&format!("/api/v1/{kind}?project_id={ATLAS}"))
            .await
            .1;
        assert_eq!(projects(one), [ATLAS], "{kind}");
        let unknown = hub.get(&format!("/api/v1/{kind}?project_id=nowhere")).await;
        assert_eq!(code(unknown), is(404, "NOT_FOUND"), "{kind}");
    }
    // The limit counts after the filter.
    let got = hub
        .get("/api/v1/memories?limit=1&project_id=default")
        .await
        .1;
    assert_eq!(projects(got), ["default"]);

    hub.archive(ATLAS, Value::Null).await;
    for kind in kinds {
        let all = hub.get(&format!("/api/v1/{kind}")).await.1;
        assert_eq!(projects(all), ["default"], "{kind}");
        let one = hub
            .get(&format!("/api/v1/{kind}?project_id={ATLAS}"))
            .await
            .1;
        assert_eq!(projects(one), [ATLAS], "{kind}");
    }
    let active = hub.get("/api/v1/projects").await.1;
    assert_eq!(active.as_array().unwrap().len(), 1);
    let every = hub.get("/api/v1/projects?include=archived").await.1;
    assert_eq!(every.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn no_get_writes() {
    let hub = bare(true);
    for uri in [
        "/api/v1/projects",
        "/api/v1/projects?include=archived",
        "/api/v1/projects/default",
        "/api/v1/threads?project_id=default",
    ] {
        assert_eq!(hub.get(uri).await.0, 200, "{uri}");
    }
    assert_eq!(hub.repo.get_project("default").await.unwrap(), None);
    assert_eq!(hub.repo.project_counter().await.unwrap(), None);
}

// ---------------------------------------------------------------------------
// Archive
// ---------------------------------------------------------------------------

/// A project with an agent and `count` queued tasks.
async fn atlas(count: usize) -> (Hub, Agent, String, Vec<String>) {
    let hub = hub().await;
    hub.project(ATLAS, "Atlas").await;
    let agent = hub.agent(ATLAS).await;
    let thread = hub.thread(ATLAS).await;
    let mut tasks = Vec::new();
    for _ in 0..count {
        tasks.push(hub.task(&thread).await);
    }
    (hub, agent, thread, tasks)
}

#[tokio::test]
async fn general_is_never_archived() {
    let hub = hub().await;
    let got = hub.archive("default", Value::Null).await;
    assert_eq!(code(got), is(409, "PROJECT_IS_DEFAULT"));
    assert_eq!(
        code(hub.archive(ATLAS, Value::Null).await),
        is(404, "NOT_FOUND")
    );
}

#[tokio::test]
async fn more_than_fifty_tasks_take_several_requests() {
    let (hub, _, _, tasks) = atlas(120).await;
    let (status, first) = hub.archive(ATLAS, Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(first["status"], "archived");
    assert_eq!(first["cleanup_pending"], true);
    assert_eq!(first["archive_seq"], 1);
    assert_eq!(
        (&first["cancelled_tasks"], &first["remaining_tasks"]),
        (&json!(50), &json!(70))
    );
    assert_eq!(
        code(hub.unarchive(ATLAS).await),
        is(409, "PROJECT_CLEANUP_PENDING")
    );
    let second = hub.archive(ATLAS, json!({"archive_seq": 1})).await.1;
    assert_eq!(
        (&second["cancelled_tasks"], &second["remaining_tasks"]),
        (&json!(50), &json!(20))
    );
    let third = hub.archive(ATLAS, json!({"archive_seq": 1})).await.1;
    assert_eq!(
        (&third["cancelled_tasks"], &third["remaining_tasks"]),
        (&json!(20), &json!(0))
    );
    assert_eq!(third["cleanup_pending"], false);
    let again = hub.archive(ATLAS, Value::Null).await.1;
    assert_eq!(
        (&again["cancelled_tasks"], &again["archive_seq"]),
        (&json!(0), &json!(1))
    );
    for task in &tasks {
        assert_eq!(hub.task_of(task).await["cancel_reason"], "project_archived");
    }
    let (status, project) = hub.unarchive(ATLAS).await;
    assert_eq!((status, &project["status"]), (200, &json!("active")));
    assert_eq!(hub.task_of(&tasks[0]).await["status"], "cancelled");
}

/// Also a request that does not say what its body is.
#[tokio::test]
async fn a_request_with_a_number_never_starts_an_archive() {
    let (hub, _, _, _) = atlas(1).await;
    hub.archive(ATLAS, Value::Null).await;
    hub.unarchive(ATLAS).await;
    let uri = format!("/api/v1/projects/{ATLAS}/archive");
    for headers in [&[("content-type", "application/json")][..], &[]] {
        let body = Some(r#"{"archive_seq":1}"#.to_owned());
        let got = hub
            .raw(Method::POST, &uri, &hub.person, headers, body)
            .await;
        assert_eq!(code(got), is(409, "CONFLICT"));
    }
    let broken = hub
        .raw(Method::POST, &uri, &hub.person, &[], Some("{".into()))
        .await;
    assert_eq!(broken.0, 400);
    let project = hub.get(&format!("/api/v1/projects/{ATLAS}")).await.1;
    assert_eq!(project["status"], "active");
}

/// The first task that the cleanup tries fails every time. The request leaves
/// it out after that, and cancels all the others.
#[tokio::test]
async fn one_task_that_cannot_be_cancelled_does_not_block_the_others() {
    let (hub, _, _, tasks) = atlas(20).await;
    let refusals = hub.repo.refuse_first_cancel().await;
    for request in [Value::Null, json!({"archive_seq": 1})] {
        let before = refusals.attempts();
        let got = hub.archive(ATLAS, request).await.1;
        assert_eq!(got["remaining_tasks"], 1);
        assert_eq!(got["cleanup_pending"], true);
        assert_eq!(refusals.attempts(), before + 1, "once in one request");
    }
    let mut left = 0;
    for task in &tasks {
        left += usize::from(hub.task_of(task).await["status"] == "queued");
    }
    assert_eq!(left, 1);
}

/// The clock of the test is paused: a cancel that takes 4 seconds takes no
/// time to run.
#[tokio::test]
async fn an_archive_request_stops_after_ten_seconds() {
    let (hub, _, _, _) = atlas(5).await;
    tokio::time::pause();
    hub.repo
        .cancel_takes(std::time::Duration::from_secs(4))
        .await;
    let got = hub.archive(ATLAS, Value::Null).await.1;
    assert_eq!(
        (&got["cancelled_tasks"], &got["remaining_tasks"]),
        (&json!(3), &json!(2))
    );
    assert_eq!(got["cleanup_pending"], true);
}

#[tokio::test]
async fn a_task_that_ends_during_the_cleanup_counts_as_done() {
    let (hub, _, _, tasks) = atlas(3).await;
    let gate = hub.repo.pause_at("open_task_ids").await;
    let (archived, ()) = tokio::join!(hub.archive(ATLAS, Value::Null), async {
        gate.reached().await;
        hub.ok(&format!("/api/v1/tasks/{}/cancel", tasks[0]), Value::Null)
            .await;
        gate.resume();
    });
    assert_eq!(archived.0, 200);
    assert_eq!(archived.1["cancelled_tasks"], 2);
    assert_eq!(archived.1["cleanup_pending"], false);
    assert_eq!(hub.task_of(&tasks[0]).await.get("cancel_reason"), None);
}

/// The project is archived and its tasks are not cancelled yet.
#[tokio::test]
async fn a_poll_before_the_cleanup_gives_no_task() {
    let (hub, agent, _, tasks) = atlas(2).await;
    let poll = async || {
        let uri = "/api/v1/agent/poll";
        hub.send(Method::GET, uri, &agent.key, Value::Null).await.1
    };
    assert_eq!(poll().await["tasks"].as_array().map(Vec::len), Some(2));
    let gate = hub.repo.pause_at("open_task_ids").await;
    let (archived, ()) = tokio::join!(hub.archive(ATLAS, Value::Null), async {
        gate.reached().await;
        assert_eq!(hub.task_of(&tasks[0]).await["status"], "queued");
        assert_eq!(poll().await["tasks"], json!([]));
        gate.resume();
    });
    assert_eq!(archived.0, 200);
}

/// A's request is in the middle of its cleanup while B unarchives, a task
/// starts and C archives.
#[tokio::test]
async fn an_old_request_answers_conflict_and_changes_nothing() {
    let (hub, _, thread, _) = atlas(0).await;
    let gate = hub.repo.pause_at("open_task_ids").await;
    let (old, task) = tokio::join!(hub.archive(ATLAS, Value::Null), async {
        gate.reached().await;
        assert_eq!(hub.archive(ATLAS, json!({"archive_seq": 1})).await.0, 200);
        assert_eq!(hub.unarchive(ATLAS).await.0, 200);
        let task = hub.task(&thread).await;
        let now = Utc::now();
        hub.repo
            .archive_project(ATLAS, None, "c", now)
            .await
            .unwrap();
        gate.resume();
        task
    });
    assert_eq!(code(old), is(409, "CONFLICT"));
    assert_eq!(hub.task_of(&task).await["status"], "queued");
    let project = hub.get(&format!("/api/v1/projects/{ATLAS}")).await.1;
    assert_eq!(project["cleanup_pending"], true);
}

#[tokio::test]
async fn every_write_of_an_agent_in_an_archived_project_says_so() {
    let (hub, agent, thread, tasks) = atlas(3).await;
    // Running at its step limit, running with an ended lease, queued.
    let claim = |task: &str| {
        let uri = format!("/api/v1/agent/tasks/{task}/claim");
        let (hub, key) = (&hub, agent.key.clone());
        async move {
            hub.send(Method::POST, &uri, &key, json!({"lease_secs": 1}))
                .await
        }
    };
    for task in &tasks[..2] {
        assert_eq!(claim(task).await.0, 200);
    }
    for _ in 0..15 {
        let uri = format!("/api/v1/agent/tasks/{}/checkpoint", tasks[0]);
        let got = hub.send(Method::POST, &uri, &agent.key, json!({})).await;
        assert_eq!(got.0, 200);
    }
    let file = hub
        .raw(
            Method::POST,
            "/api/v1/artifacts",
            &agent.key,
            &[],
            Some("x".into()),
        )
        .await
        .1;
    let memory = json!({"scope": "shared", "title": "m", "summary": "s"});
    let stored = hub
        .send(Method::POST, "/api/v1/memories", &agent.key, memory.clone())
        .await
        .1;
    std::thread::sleep(std::time::Duration::from_millis(1100));
    hub.archive(ATLAS, Value::Null).await;

    let mut change = memory.clone();
    change["id"] = stored["id"].clone();
    for prefix in ["/api/v1", "/api"] {
        let mut writes = vec![
            (
                format!("agent/threads/{thread}/messages"),
                json!({"content": "hi"}),
            ),
            ("memories".to_owned(), memory.clone()),
            ("memories".to_owned(), change.clone()),
        ];
        for task in &tasks {
            for (action, body) in [
                ("claim", json!({})),
                ("checkpoint", json!({})),
                ("ask-approval", json!({"summary": "s", "action_type": "a"})),
                ("complete", json!({"result_summary": "r"})),
                (
                    "complete",
                    json!({"result_summary": "r", "artifact_ids": ["none"]}),
                ),
                ("fail", json!({"error_msg": "e"})),
            ] {
                writes.push((format!("agent/tasks/{task}/{action}"), body));
            }
        }
        for (path, body) in writes {
            let uri = format!("{prefix}/{path}");
            let got = hub.send(Method::POST, &uri, &agent.key, body).await;
            assert_eq!(code(got), is(409, "PROJECT_ARCHIVED"), "{uri}");
        }
        let got = hub
            .raw(
                Method::POST,
                &format!("{prefix}/artifacts"),
                &agent.key,
                &[],
                Some("x".into()),
            )
            .await;
        assert_eq!(code(got), is(409, "PROJECT_ARCHIVED"));
        let uri = format!("{prefix}/memories/{}", stored["id"].as_str().unwrap());
        let got = hub
            .send(Method::DELETE, &uri, &agent.key, Value::Null)
            .await;
        assert_eq!(code(got), is(409, "PROJECT_ARCHIVED"));

        // Reading stays.
        for path in ["agent/me".to_owned(), "memories".to_owned()] {
            let uri = format!("{prefix}/{path}");
            let got = hub.send(Method::GET, &uri, &agent.key, Value::Null).await;
            assert_eq!(got.0, 200, "{uri}");
        }
        let uri = format!("{prefix}/artifacts/{}", file["id"].as_str().unwrap());
        let got = hub.send(Method::GET, &uri, &agent.key, Value::Null).await;
        assert_eq!(got.0, 200);
        let uri = format!("{prefix}/agent/poll");
        let poll = hub.send(Method::GET, &uri, &agent.key, Value::Null).await.1;
        assert_eq!(poll["tasks"], json!([]));
        assert_eq!(poll["unread_mentions"], json!([]));
        assert_eq!(poll["project"]["status"], "archived");
    }
}

/// The project of a foreign object is compared first: 404, archived or not.
#[tokio::test]
async fn an_agent_of_another_project_still_learns_nothing() {
    let (hub, _, thread, tasks) = atlas(1).await;
    let outsider = hub.agent("default").await;
    hub.archive(ATLAS, Value::Null).await;
    assert_eq!(
        code(hub.claim(&outsider, &tasks[0]).await),
        is(404, "NOT_FOUND")
    );
    let uri = format!("/api/v1/agent/threads/{thread}/messages");
    let got = hub
        .send(Method::POST, &uri, &outsider.key, json!({"content": "x"}))
        .await;
    assert_eq!(code(got), is(404, "NOT_FOUND"));
    assert!(!outsider.id.is_empty());
}

#[tokio::test]
async fn people_read_and_take_away_but_do_not_add() {
    let (hub, agent, thread, tasks) = atlas(2).await;
    for task in &tasks {
        hub.claim(&agent, task).await;
        let uri = format!("/api/v1/agent/tasks/{task}/ask-approval");
        let body = json!({"summary": "s", "action_type": "a"});
        hub.send(Method::POST, &uri, &agent.key, body).await;
    }
    let memory = json!({"scope": "shared", "title": "m", "summary": "s", "project_id": ATLAS});
    let stored = hub.ok("/api/v1/memories", memory.clone()).await;
    // Archived, with the tasks still waiting: the cleanup is held up.
    let gate = hub.repo.pause_at("open_task_ids").await;
    let (cleanup, ()) = tokio::join!(hub.archive(ATLAS, Value::Null), async {
        gate.reached().await;
        refusals(&hub, &thread, &tasks, &memory, &stored).await;
        gate.resume();
    });
    assert_eq!(cleanup.0, 200);

    let uri = format!("/api/v1/threads/{thread}");
    let messages = format!("{uri}/messages");
    assert_eq!(hub.get(&uri).await.0, 200);
    assert_eq!(hub.get(&messages).await.1, json!([]));
    assert_eq!(hub.post(&format!("{uri}/read"), Value::Null).await.0, 200);
    let revoke = format!("/api/v1/agents/{}/revoke", agent.id);
    assert_eq!(hub.post(&revoke, Value::Null).await.0, 200);
    let memory = format!("/api/v1/memories/{}", stored["id"].as_str().unwrap());
    let got = hub
        .send(Method::DELETE, &memory, &hub.person, Value::Null)
        .await;
    assert_eq!(got.0, 204);
}

/// What a person can and cannot do while two tasks of the project still wait.
async fn refusals(hub: &Hub, thread: &str, tasks: &[String], memory: &Value, stored: &Value) {
    let archived = is(409, "PROJECT_ARCHIVED");
    let approve = format!("/api/v1/tasks/{}/approve", tasks[0]);
    assert_eq!(hub.refused(&approve, Value::Null).await, archived);
    let decide = format!("/api/v1/tasks/{}/decide", tasks[0]);
    assert_eq!(
        hub.refused(&decide, json!({"approved": true})).await,
        archived
    );
    let reject = format!("/api/v1/tasks/{}/reject", tasks[0]);
    assert_eq!(hub.ok(&reject, Value::Null).await["status"], "cancelled");
    let decide = format!("/api/v1/tasks/{}/decide", tasks[1]);
    assert_eq!(
        hub.ok(&decide, json!({"approved": false})).await["status"],
        "cancelled"
    );

    let messages = format!("/api/v1/threads/{thread}/messages");
    let dispatch = json!({"content": "go", "dispatch_task": {}});
    let mut change = memory.clone();
    change["id"] = stored["id"].clone();
    let memory = memory.clone();
    for (uri, body) in [
        (
            "/api/v1/threads".to_owned(),
            json!({"title": "t", "project_id": ATLAS}),
        ),
        (messages.clone(), json!({"content": "hi"})),
        (messages.clone(), dispatch),
        (
            "/api/v1/tasks".to_owned(),
            json!({"thread_id": thread, "title": "k"}),
        ),
        ("/api/v1/memories".to_owned(), memory),
        ("/api/v1/memories".to_owned(), change),
    ] {
        assert_eq!(hub.refused(&uri, body).await, archived, "{uri}");
    }
    let uri = format!("/api/v1/threads/{thread}");
    let got = hub
        .send(Method::PATCH, &uri, &hub.person, json!({"title": "new"}))
        .await;
    assert_eq!(code(got), archived);
    let upload = hub
        .raw(
            Method::POST,
            "/api/v1/artifacts",
            &hub.person,
            &[("x-ember-project", ATLAS)],
            Some("x".into()),
        )
        .await;
    assert_eq!(code(upload), archived);
}

#[tokio::test]
async fn an_archive_between_completion_and_its_message_leaves_the_message_out() {
    let (hub, agent, thread, tasks) = atlas(1).await;
    hub.claim(&agent, &tasks[0]).await;
    let uri = format!(
        "/api/v1/agent/tasks/{}/complete?post_to_thread=true",
        tasks[0]
    );
    let gate = hub.repo.pause_at("task_completed").await;
    let (completed, ()) = tokio::join!(
        hub.send(
            Method::POST,
            &uri,
            &agent.key,
            json!({"result_summary": "r"})
        ),
        async {
            gate.reached().await;
            assert_eq!(hub.archive(ATLAS, Value::Null).await.0, 200);
            gate.resume();
        }
    );
    assert_eq!(completed.0, 200);
    assert_eq!(hub.task_of(&tasks[0]).await["result_summary"], "r");
    let messages = hub
        .get(&format!("/api/v1/threads/{thread}/messages"))
        .await
        .1;
    assert_eq!(messages, json!([]));
    assert!(hub.notifier.recorded().await.is_empty());
}

// ---------------------------------------------------------------------------
// Notifications
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_title_names_the_project_when_there_are_several() {
    let hub = hub().await;
    let long = "A".repeat(50);
    let ask = async |project: &str| {
        let agent = hub.agent(project).await;
        let thread = hub.thread(project).await;
        let task = hub.task(&thread).await;
        hub.claim(&agent, &task).await;
        let uri = format!("/api/v1/agent/tasks/{task}/ask-approval");
        let body = json!({"summary": "s", "action_type": "a"});
        assert_eq!(hub.send(Method::POST, &uri, &agent.key, body).await.0, 200);
        let (_, event) = hub.notifier.recorded().await.pop().expect("a push");
        event
    };
    let alone = ask("default").await;
    assert_eq!(alone.title, "Approval needed: Deploy");
    assert_eq!(alone.project_id.as_deref(), Some("default"));

    hub.project(ATLAS, &long).await;
    let event = ask(ATLAS).await;
    assert_eq!(
        event.title,
        format!("{} · Approval needed: Deploy", "A".repeat(40))
    );
    assert_eq!(event.project_id.as_deref(), Some(ATLAS));
    assert_eq!(
        ask("default").await.title,
        "General · Approval needed: Deploy"
    );
}

#[tokio::test]
async fn an_agent_is_created_in_the_named_project() {
    let hub = hub().await;
    let create = async |body: Value| hub.post("/api/v1/agents", body).await;
    let (status, one) = create(json!({"name": "one"})).await;
    assert_eq!(
        (status, &one["agent"]["project_id"]),
        (201, &json!("default"))
    );

    hub.project(ATLAS, "Atlas").await;
    let before = hub.get("/api/v1/agents").await.1;
    assert_eq!(
        code(create(json!({"name": "two"})).await),
        is(409, "PROJECT_NOT_CHOSEN")
    );
    assert_eq!(
        code(create(json!({"name": "two", "project_id": "nowhere"})).await),
        is(404, "NOT_FOUND")
    );
    assert_eq!(hub.get("/api/v1/agents").await.1, before);
    let (status, two) = create(json!({"name": "two", "project_id": ATLAS})).await;
    assert_eq!((status, &two["agent"]["project_id"]), (201, &json!(ATLAS)));

    hub.archive(ATLAS, Value::Null).await;
    assert_eq!(
        code(create(json!({"name": "three", "project_id": ATLAS})).await),
        is(409, "PROJECT_ARCHIVED")
    );
}
