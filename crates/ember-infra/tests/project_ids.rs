//! Every write of the repository keeps `project_id`. See `docs/design/projects.md`.
//! The Firestore variants need the emulator: `cargo test -p ember-infra -- --ignored`.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use ember_domain::{
    AgentProfile, AgentScope, AgentSecret, AgentStatus, AskApprovalRequest, CheckpointTaskRequest,
    CompleteTaskRequest, DecideApprovalRequest, FailTaskRequest, MemoryActor, MemoryEntry,
    MemoryQuery, MemoryScope, Message, MessageRole, Task, TaskStatus, Thread, ThreadStatus,
    UpdateThreadRequest,
};
use ember_infra::{FirestoreRepository, InMemoryRepository, Repository};
use serde_json::{Value, json};
use uuid::Uuid;

const PROJECT: &str = "p-atlas";
const BOT: AgentScope<'static> = AgentScope {
    id: "bot",
    project_id: PROJECT,
};
const OLD_BOT: AgentScope<'static> = AgentScope {
    id: "bot",
    project_id: "default",
};

/// Methods of the trait that write nothing.
const READS: &[&str] = &[
    // Writes nothing: the same store with its settings.
    "with_rules",
    "tasks_of_agent",
    "get_agent",
    "get_agent_by_slug",
    "find_agents_by_slugs",
    "list_agents",
    "find_agent_by_key_hash",
    "agent_ids",
    "agent_keys_complete",
    "get_thread",
    "list_threads",
    "list_messages",
    "list_recent_mentions",
    "get_task",
    "list_tasks",
    "poll_claimable_tasks",
    "get_presence",
    "list_presence",
    "get_task_run",
    "query_memories",
    "get_memory",
    "list_devices_for_users",
];

/// Devices belong to a person, not to a project.
const DEVICE_WRITES: &[&str] = &["upsert_device", "delete_device", "delete_device_by_token"];

/// Keys and their mark belong to an agent or to the hub.
const KEY_WRITES: &[&str] = &[
    "authenticate_agent_key",
    "adopt_agent_key",
    "set_agent_keys_mark",
];

/// Presence belongs to an agent, which has the project.
const PRESENCE_WRITES: &[&str] = &["put_presence"];

/// Calls a method and records its name, so that the list of covered writes
/// cannot differ from what was called.
macro_rules! call {
    ($covered:ident, $repo:ident.$method:ident($($arg:expr),*)) => {{
        $covered.insert(stringify!($method));
        $repo.$method($($arg),*).await.expect(stringify!($method))
    }};
}

fn agent(id: &str, now: DateTime<Utc>) -> (AgentProfile, AgentSecret) {
    let profile = AgentProfile {
        id: id.into(),
        project_id: PROJECT.into(),
        name: id.into(),
        slug: id.into(),
        description: String::new(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        key_prefix: "emb_0000".into(),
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
    (profile, secret(id, "first", now))
}

fn secret(id: &str, hash: &str, now: DateTime<Utc>) -> AgentSecret {
    AgentSecret {
        agent_id: id.into(),
        key_hash: format!("{hash}-{id}"),
        key_prefix: "emb_0000".into(),
        created_at: now,
        revoked_at: None,
    }
}

fn thread(now: DateTime<Utc>) -> Thread {
    Thread {
        id: "thread".into(),
        project_id: PROJECT.into(),
        title: "Ops".into(),
        participants: vec!["uid".into()],
        active_agent_id: None,
        status: ThreadStatus::Open,
        last_message_at: None,
        last_message_preview: None,
        unread_by: BTreeMap::new(),
        created_by: "uid".into(),
        created_at: now,
        updated_at: now,
    }
}

fn task(id: &str, now: DateTime<Utc>) -> Task {
    Task {
        id: id.into(),
        project_id: PROJECT.into(),
        thread_id: "thread".into(),
        title: id.into(),
        description: String::new(),
        assigned_agent_id: None,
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
        created_by: "uid".into(),
        created_at: now,
        updated_at: now,
    }
}

fn memory(id: &str, project_id: &str, now: DateTime<Utc>) -> MemoryEntry {
    MemoryEntry {
        id: id.into(),
        project_id: project_id.into(),
        scope: MemoryScope::Shared,
        title: id.into(),
        summary: id.into(),
        tags: Vec::new(),
        source_thread_id: None,
        embedding: None,
        created_by: "uid".into(),
        created_at: now,
        updated_at: now,
    }
}

async fn memories(repo: &dyn Repository) -> Vec<(String, String)> {
    let mut all: Vec<_> = repo
        .query_memories(&MemoryActor::Human, &MemoryQuery::default())
        .await
        .expect("query")
        .into_iter()
        .map(|m| (m.id, m.project_id))
        .collect();
    all.sort();
    all
}

/// Runs every write on things of [`PROJECT`] and returns the methods it called.
async fn keep_the_project(repo: &dyn Repository) -> BTreeSet<&'static str> {
    let mut covered = BTreeSet::new();
    let now = Utc::now();

    macro_rules! agent_kept {
        ($returned:expr) => {{
            assert_eq!($returned.project_id, PROJECT);
            let stored = repo.get_agent("bot").await.expect("agent");
            assert_eq!(stored.project_id, PROJECT);
        }};
    }
    macro_rules! thread_kept {
        ($returned:expr) => {{
            assert_eq!($returned.project_id, PROJECT);
            let stored = repo.get_thread("thread").await.expect("thread");
            assert_eq!(stored.project_id, PROJECT);
        }};
    }
    macro_rules! task_kept {
        ($returned:expr) => {{
            let returned = $returned;
            assert_eq!(returned.project_id, PROJECT, "{:?}", returned.status);
            let stored = repo.get_task(&returned.id).await.expect("task");
            assert_eq!(stored.project_id, PROJECT, "{:?}", stored.status);
        }};
    }

    let (profile, first) = agent("bot", now);
    agent_kept!(call!(covered, repo.create_agent(profile, first)));
    agent_kept!(call!(
        covered,
        repo.rotate_agent_key("bot", secret("bot", "second", now))
    ));
    agent_kept!(call!(
        covered,
        repo.rotate_agent_key_as("bot", "uid", secret("bot", "third", now))
    ));
    call!(covered, repo.mark_mentions_read("bot", now));
    agent_kept!(repo.get_agent("bot").await.expect("agent"));

    thread_kept!(call!(covered, repo.create_thread(thread(now))));
    let change = UpdateThreadRequest {
        project_id: None,
        title: Some("Renamed".into()),
        status: Some(ThreadStatus::Archived),
        ..UpdateThreadRequest::default()
    };
    thread_kept!(call!(covered, repo.update_thread("thread", change, now)));
    thread_kept!(call!(covered, repo.mark_thread_read("thread", "uid")));
    let message = Message {
        id: "message".into(),
        thread_id: "thread".into(),
        role: MessageRole::Human,
        author_id: "uid".into(),
        author_name: "Alice".into(),
        mentions: Vec::new(),
        content: "hello".into(),
        content_offloaded: false,
        attachments: Vec::new(),
        task_id: None,
        created_at: now,
    };
    let again = Message {
        id: "message-2".into(),
        ..message.clone()
    };
    call!(covered, repo.append_message(message, &["uid".to_owned()]));
    call!(
        covered,
        repo.append_message_in(PROJECT, again, &["uid".to_owned()])
    );
    thread_kept!(repo.get_thread("thread").await.expect("thread"));

    let ask = || AskApprovalRequest {
        summary: "Deploy".into(),
        action_type: "deploy".into(),
        payload: None,
    };
    let decide = |approved| DecideApprovalRequest {
        approved,
        comment: None,
    };
    let done = CompleteTaskRequest {
        result_summary: "done".into(),
        artifact_ids: Vec::new(),
    };
    let failed = FailTaskRequest {
        error_msg: "broken".into(),
    };

    // Approved, then completed.
    task_kept!(call!(covered, repo.create_task(task("one", now))));
    task_kept!(call!(covered, repo.claim_task("one", BOT, 60, now)));
    let checkpoint = CheckpointTaskRequest::default();
    task_kept!(call!(
        covered,
        repo.checkpoint_task("one", BOT, checkpoint, now)
    ));
    task_kept!(call!(
        covered,
        repo.request_task_approval("one", BOT, ask(), now)
    ));
    task_kept!(call!(
        covered,
        repo.decide_task_approval("one", "uid", decide(true), now)
    ));
    task_kept!(call!(covered, repo.claim_task("one", BOT, 60, now)));
    task_kept!(call!(covered, repo.complete_task("one", BOT, done, now)));
    // Failed.
    task_kept!(call!(covered, repo.create_task(task("two", now))));
    task_kept!(call!(covered, repo.claim_task("two", BOT, 60, now)));
    task_kept!(call!(covered, repo.fail_task("two", BOT, failed, now)));
    // Cancelled by a person.
    task_kept!(call!(covered, repo.create_task(task("three", now))));
    task_kept!(call!(covered, repo.cancel_task("three", now)));
    // Rejected.
    task_kept!(call!(covered, repo.create_task(task("four", now))));
    task_kept!(call!(covered, repo.claim_task("four", BOT, 60, now)));
    task_kept!(call!(
        covered,
        repo.request_task_approval("four", BOT, ask(), now)
    ));
    task_kept!(call!(
        covered,
        repo.decide_task_approval("four", "uid", decide(false), now)
    ));

    // Last: a revoked agent gets no approval (agent enrollment, section 8.3).
    agent_kept!(call!(covered, repo.revoke_agent("bot", now)));
    agent_kept!(call!(covered, repo.revoke_agent_as("bot", "uid", now)));

    let human = MemoryActor::Human;
    for id in ["kept", "removed"] {
        let stored = call!(covered, repo.put_memory(&human, memory(id, PROJECT, now)));
        assert_eq!(stored.project_id, PROJECT);
    }
    // A change that names no project of its own carries the default.
    let change = memory("kept", "default", now);
    let stored = call!(covered, repo.put_memory(&human, change));
    assert_eq!(stored.project_id, PROJECT);
    let change = memory("kept", "default", now);
    let stored = call!(covered, repo.update_memory(&human, change));
    assert_eq!(stored.project_id, PROJECT);
    call!(covered, repo.delete_memory(&human, "removed"));
    assert_eq!(
        memories(repo).await,
        [("kept".to_owned(), PROJECT.to_owned())]
    );

    covered
}

/// The names of the methods of `pub trait Repository`.
fn trait_methods() -> BTreeSet<&'static str> {
    let source = include_str!("../src/repo.rs");
    let (_, body) = source
        .split_once("pub trait Repository")
        .expect("the trait");
    let (body, _) = body.split_once("\n}\n").expect("its end");
    body.lines()
        .filter_map(|line| line.trim().split_once("fn "))
        .filter(|(before, _)| !before.starts_with("//"))
        .filter_map(|(_, rest)| rest.split(['(', '<']).next())
        .collect()
}

#[tokio::test]
async fn every_write_keeps_the_project_in_memory() {
    let covered = keep_the_project(&InMemoryRepository::new()).await;
    let mut known = covered;
    known.extend(READS);
    known.extend(DEVICE_WRITES);
    known.extend(PRESENCE_WRITES);
    known.extend(KEY_WRITES);
    assert_eq!(
        trait_methods(),
        known,
        "a new method needs a step in keep_the_project, or a place in READS"
    );
}

const DATABASES: [&str; 2] = ["(default)", "named-db"];

async fn connect(database: &str) -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let project_id = format!("demo-prj-{}", &Uuid::new_v4().simple().to_string()[..12]);
    FirestoreRepository::connect(project_id, database, Some(&host))
        .await
        .expect("connect")
}

async fn insert_raw(repo: &FirestoreRepository, collection: &str, id: &str, doc: Value) {
    repo.db()
        .fluent()
        .insert()
        .into(collection)
        .document_id(id)
        .object(&doc)
        .execute::<Value>()
        .await
        .expect("insert");
}

async fn raw_project(repo: &FirestoreRepository, collection: &str, id: &str) -> Value {
    let doc = repo
        .db()
        .fluent()
        .select()
        .by_id_in(collection)
        .obj::<Value>()
        .one(id)
        .await
        .expect("read")
        .expect("document");
    doc["project_id"].clone()
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn every_write_keeps_the_project_in_firestore() {
    for database in DATABASES {
        let repo = connect(database).await;
        keep_the_project(&repo).await;
        for (collection, id) in [
            ("agents", "bot"),
            ("threads", "thread"),
            ("tasks", "one"),
            ("tasks", "two"),
            ("tasks", "three"),
            ("tasks", "four"),
            ("memories", "kept"),
        ] {
            let stored = raw_project(&repo, collection, id).await;
            assert_eq!(stored, PROJECT, "{database} {collection}/{id}");
        }
    }
}

/// Documents from before projects are read, and a write fills in the default.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn documents_without_a_project_are_read_and_written_in_firestore() {
    let at = "2026-01-02T03:04:05Z";
    let now = Utc::now();
    for database in DATABASES {
        let repo = connect(database).await;
        insert_raw(
            &repo,
            "agents",
            "bot",
            json!({"id": "bot", "name": "bot", "slug": "bot", "status": "active",
                   "key_prefix": "emb_", "created_at": at, "updated_at": at}),
        )
        .await;
        insert_raw(
            &repo,
            "threads",
            "thread",
            json!({"id": "thread", "title": "t", "status": "open", "created_by": "uid",
                   "created_at": at, "updated_at": at}),
        )
        .await;
        insert_raw(
            &repo,
            "tasks",
            "one",
            json!({"id": "one", "thread_id": "thread", "title": "k", "status": "queued",
                   "max_steps": 5, "created_by": "uid", "created_at": at, "updated_at": at}),
        )
        .await;
        insert_raw(
            &repo,
            "memories",
            "old",
            json!({"id": "old", "scope": "shared", "title": "m", "summary": "m",
                   "created_by": "uid", "created_at": at, "updated_at": at}),
        )
        .await;

        repo.mark_mentions_read("bot", now).await.expect("cursor");
        let marked = repo.get_agent("bot").await.expect("agent");
        assert_eq!(marked.project_id, "default", "{database}");
        let thread = repo.mark_thread_read("thread", "uid").await.expect("read");
        assert_eq!(thread.project_id, "default", "{database}");
        let task = repo
            .claim_task("one", OLD_BOT, 60, now)
            .await
            .expect("claim");
        assert_eq!(task.project_id, "default", "{database}");
        let entry = memory("old", "default", now);
        repo.put_memory(&MemoryActor::Human, entry)
            .await
            .expect("put");

        for (collection, id) in [("threads", "thread"), ("tasks", "one"), ("memories", "old")] {
            let stored = raw_project(&repo, collection, id).await;
            assert_eq!(stored, "default", "{database} {collection}/{id}");
        }
    }
}
