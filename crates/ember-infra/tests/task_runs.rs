//! Run records, the poll that reads them, presence and the mention cursor
//! (connector protocol, sections 5.1, 7.2 and 12). The Firestore variants need
//! the emulator: `cargo test -p ember-infra --test task_runs -- --ignored`.

#[path = "support/invariant.rs"]
mod invariant;

#[path = "../src/test_wait.rs"]
mod test_wait;

use chrono::{DateTime, Duration, Utc};
use ember_domain::{
    AgentPresence, AgentProfile, AgentScope, AgentSecret, AskApprovalRequest,
    CheckpointTaskRequest, CompleteTaskRequest, DecideApprovalRequest, DomainError,
    FailTaskRequest, PollState, Task, TaskStatus, Thread,
};
use ember_infra::run_backfill::backfill_runs;
use ember_infra::{FirestoreRepository, InMemoryRepository, POLL_TASK_LIMIT, Polled, Repository};
use gcloud_sdk::google::firestore::v1::value::ValueType;
use invariant::assert_run_agrees;
use serde_json::{Value, json};
use test_wait::within;
use tokio::task::JoinSet;
use uuid::Uuid;

const DATABASES: [&str; 2] = ["(default)", "named-db"];

async fn firestore(database: &str) -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let project_id = format!("demo-run-{}", &Uuid::new_v4().simple().to_string()[..12]);
    FirestoreRepository::connect(project_id, database, Some(&host))
        .await
        .expect("connect")
}

fn profile(id: &str, project: &str) -> AgentProfile {
    serde_json::from_value(json!({
        "id": id, "project_id": project, "name": id, "slug": id, "status": "active",
        "key_prefix": "emb_", "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("agent")
}

async fn add_agent(repo: &dyn Repository, id: &str, project: &str) -> AgentProfile {
    let secret = AgentSecret {
        agent_id: id.into(),
        key_hash: format!("hash-{id}"),
        key_prefix: "emb_".into(),
        created_at: Utc::now(),
        revoked_at: None,
    };
    repo.create_agent(profile(id, project), secret)
        .await
        .expect("create agent")
}

async fn add_thread(repo: &dyn Repository, id: &str, project: &str) {
    let thread: Thread = serde_json::from_value(json!({
        "id": id, "project_id": project, "title": "t", "status": "open", "created_by": "uid",
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("thread");
    repo.create_thread(thread).await.expect("create thread");
}

fn new_task(id: &str, thread_id: &str, assigned: Option<&str>) -> Task {
    serde_json::from_value(json!({
        "id": id, "thread_id": thread_id, "title": "k", "status": "queued", "max_steps": 5,
        "assigned_agent_id": assigned, "created_by": "uid",
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("task")
}

/// Two agents in General, one in another project, and a thread in each.
async fn seed(repo: &dyn Repository) -> (AgentProfile, AgentProfile, AgentProfile) {
    let a = add_agent(repo, "a", "default").await;
    let b = add_agent(repo, "b", "default").await;
    let far = add_agent(repo, "far", "other").await;
    add_thread(repo, "mine", "default").await;
    add_thread(repo, "theirs", "other").await;
    (a, b, far)
}

async fn create(repo: &dyn Repository, id: &str, assigned: Option<&str>) {
    repo.create_task(new_task(id, "mine", assigned))
        .await
        .expect("create task");
}

fn ask() -> AskApprovalRequest {
    AskApprovalRequest {
        summary: "Deploy".into(),
        action_type: "deploy".into(),
        payload: None,
    }
}

fn decide(approved: bool) -> DecideApprovalRequest {
    DecideApprovalRequest {
        approved,
        comment: None,
    }
}

fn done() -> CompleteTaskRequest {
    CompleteTaskRequest {
        result_summary: "done".into(),
        artifact_ids: Vec::new(),
    }
}

fn step() -> CheckpointTaskRequest {
    CheckpointTaskRequest {
        checkpoint_state: None,
        progress_message: None,
        lease_secs: Some(300),
    }
}

fn scope(agent: &AgentProfile) -> AgentScope<'_> {
    AgentScope::from(agent)
}

async fn ids(repo: &dyn Repository, agent: &AgentProfile, now: DateTime<Utc>) -> Vec<String> {
    let Polled { tasks, .. } = repo.poll_claimable_tasks(agent, now).await.expect("poll");
    tasks.into_iter().map(|t| t.id).collect()
}

/// Every write of a task, and the run record after each.
async fn every_write_path_keeps_the_run_record(repo: &dyn Repository) {
    let (a, b, _) = seed(repo).await;
    let now = Utc::now();
    macro_rules! agrees {
        ($id:expr, $path:expr) => {
            assert_run_agrees(repo, $id, $path).await
        };
    }

    create(repo, "one", Some("a")).await;
    agrees!("one", "create, assigned");
    create(repo, "open", None).await;
    agrees!("open", "create, unassigned");
    repo.create_task(new_task("theirs", "theirs", None))
        .await
        .expect("create");
    agrees!("theirs", "create, another project");

    repo.claim_task("one", scope(&a), 60, now)
        .await
        .expect("claim");
    agrees!("one", "claim");
    repo.checkpoint_task("one", scope(&a), step(), now + Duration::seconds(1))
        .await
        .expect("checkpoint");
    agrees!("one", "checkpoint");
    repo.request_task_approval("one", scope(&a), ask(), now)
        .await
        .expect("ask");
    agrees!("one", "ask-approval");
    repo.decide_task_approval("one", "uid", decide(true), now)
        .await
        .expect("approve");
    agrees!("one", "approve");
    repo.claim_task("one", scope(&a), 60, now)
        .await
        .expect("claim");
    repo.complete_task("one", scope(&a), done(), now)
        .await
        .expect("complete");
    agrees!("one", "complete");

    // The approval of an unassigned task assigns it to the agent that asked.
    repo.claim_task("open", scope(&b), 60, now)
        .await
        .expect("claim");
    agrees!("open", "claim, unassigned");
    repo.request_task_approval("open", scope(&b), ask(), now)
        .await
        .expect("ask");
    repo.decide_task_approval("open", "uid", decide(true), now)
        .await
        .expect("approve");
    agrees!("open", "approve, assignee changes");
    assert_eq!(
        repo.get_task_run("open").await.unwrap().unwrap().poll_keys,
        ["b"]
    );

    create(repo, "no", Some("a")).await;
    repo.claim_task("no", scope(&a), 60, now)
        .await
        .expect("claim");
    repo.request_task_approval("no", scope(&a), ask(), now)
        .await
        .expect("ask");
    repo.decide_task_approval("no", "uid", decide(false), now)
        .await
        .expect("reject");
    agrees!("no", "reject");

    create(repo, "bad", None).await;
    repo.claim_task("bad", scope(&a), 60, now)
        .await
        .expect("claim");
    repo.claim_task("bad", scope(&b), 60, now + Duration::seconds(61))
        .await
        .expect("take over");
    agrees!("bad", "claim after the lease ended");
    repo.fail_task(
        "bad",
        scope(&b),
        FailTaskRequest {
            error_msg: "no".into(),
        },
        now,
    )
    .await
    .expect("fail");
    agrees!("bad", "fail");

    create(repo, "stop", None).await;
    repo.cancel_task("stop", now).await.expect("cancel");
    agrees!("stop", "cancel");

    // A repeat writes nothing.
    let mut first = new_task("again", "mine", None);
    first.idempotency_key = Some("key".into());
    repo.create_task(first.clone()).await.expect("create");
    repo.create_task(first).await.expect("repeat");
    agrees!("again", "repeated create");

    // A refused write leaves the record as it was.
    let before = repo.get_task_run("again").await.expect("record");
    repo.complete_task("again", scope(&a), done(), now)
        .await
        .expect_err("not running");
    assert_eq!(repo.get_task_run("again").await.expect("record"), before);
    assert_eq!(
        repo.create_task(new_task("refused", "mine", Some("far")))
            .await
            .map(|t| t.id)
            .map_err(|e| e.status_code()),
        Err(409)
    );
    assert_eq!(repo.get_task_run("refused").await.expect("record"), None);
}

/// Neither a registered agent nor a revoked one is offered a task by a write.
async fn poll_keys_leave_out_registered_and_revoked_agents(repo: &dyn Repository) {
    let (a, b, _) = seed(repo).await;
    let mut machine = profile("machine", "default");
    machine.machine_id = Some("m1".into());
    let secret = AgentSecret {
        agent_id: "machine".into(),
        key_hash: "hash-machine".into(),
        key_prefix: "emb_".into(),
        created_at: Utc::now(),
        revoked_at: None,
    };
    repo.create_agent(machine, secret).await.expect("agent");
    let keys = async |id: &str| repo.get_task_run(id).await.unwrap().unwrap().poll_keys;
    let now = Utc::now();

    create(repo, "open", None).await;
    assert_eq!(keys("open").await, ["a", "b"]);
    create(repo, "for-b", Some("b")).await;
    repo.claim_task("for-b", scope(&b), 60, now)
        .await
        .expect("claim");
    repo.request_task_approval("for-b", scope(&b), ask(), now)
        .await
        .expect("ask");

    repo.revoke_agent("b", now).await.expect("revoke");
    repo.claim_task("open", scope(&a), 60, now)
        .await
        .expect("claim");
    assert_eq!(keys("open").await, ["a"]);
    // A revoked agent gets no approval (agent enrollment, section 8.3). The
    // rejection is a write of its task.
    repo.decide_task_approval("for-b", "uid", decide(true), now)
        .await
        .expect_err("approve");
    repo.decide_task_approval("for-b", "uid", decide(false), now)
        .await
        .expect("reject");
    assert!(keys("for-b").await.is_empty());
    create(repo, "later", None).await;
    assert_eq!(keys("later").await, ["a"]);
}

async fn a_poll_returns_what_the_records_offer(repo: &dyn Repository) {
    let (a, b, far) = seed(repo).await;
    create(repo, "for-a", Some("a")).await;
    create(repo, "any", None).await;
    repo.create_task(new_task("theirs", "theirs", None))
        .await
        .expect("create");

    let now = Utc::now() + Duration::seconds(1);
    assert_eq!(ids(repo, &a, now).await, ["for-a", "any"]);
    assert_eq!(ids(repo, &b, now).await, ["any"]);
    assert_eq!(ids(repo, &far, now).await, ["theirs"]);

    repo.claim_task("any", scope(&a), 60, now)
        .await
        .expect("claim");
    assert!(ids(repo, &b, now).await.is_empty(), "the lease is valid");
    let later = now + Duration::seconds(61);
    assert_eq!(ids(repo, &b, later).await, ["any"]);
}

async fn a_poll_returns_at_most_ten_tasks(repo: &dyn Repository) {
    let (a, _, _) = seed(repo).await;
    // The order of creation is not the order of the ids.
    for i in (0..POLL_TASK_LIMIT + 2).rev() {
        create(repo, &format!("t{i:02}"), None).await;
    }
    let found = ids(repo, &a, Utc::now() + Duration::seconds(1)).await;
    assert_eq!(POLL_TASK_LIMIT, 10);
    let oldest: Vec<String> = (2..POLL_TASK_LIMIT + 2)
        .rev()
        .map(|i| format!("t{i:02}"))
        .collect();
    assert_eq!(found, oldest);
}

/// `finished` ended tasks and two open ones: what one poll reads.
async fn reads_with_finished_tasks(repo: std::sync::Arc<dyn Repository>, finished: usize) -> usize {
    let (a, _, _) = seed(repo.as_ref()).await;
    for start in (0..finished).step_by(50) {
        let mut writes = JoinSet::new();
        for i in start..finished.min(start + 50) {
            let id = format!("done-{i}");
            let repo = repo.clone();
            writes.spawn(async move {
                create(repo.as_ref(), &id, Some("a")).await;
                repo.cancel_task(&id, Utc::now()).await.expect("cancel");
            });
        }
        within("fifty tasks to end", writes.join_all()).await;
    }
    create(repo.as_ref(), "open-1", None).await;
    create(repo.as_ref(), "open-2", Some("a")).await;
    let polled = repo
        .poll_claimable_tasks(&a, Utc::now() + Duration::seconds(1))
        .await
        .expect("poll");
    assert_eq!(polled.tasks.len(), 2);
    polled.documents_read
}

async fn presence_and_the_mention_cursor(repo: &dyn Repository) {
    let (a, _, _) = seed(repo).await;
    assert_eq!(repo.get_presence("a").await.expect("get"), None);
    let seen: DateTime<Utc> = "2026-03-04T05:06:07.123456Z".parse().unwrap();
    let presence = AgentPresence {
        last_seen_at: seen,
        state: Some(PollState::NoSession),
        slots: Some(1),
    };
    repo.put_presence("a", presence).await.expect("put");
    assert_eq!(repo.get_presence("a").await.expect("get"), Some(presence));
    let bare = AgentPresence {
        state: None,
        slots: None,
        ..presence
    };
    repo.put_presence("a", bare).await.expect("put");
    let all = repo.list_presence().await.expect("list");
    assert_eq!(all.len(), 1);
    assert_eq!(all.get("a"), Some(&bare));
    assert_eq!(repo.get_agent("a").await.expect("agent"), a);

    repo.mark_mentions_read("a", seen).await.expect("cursor");
    let mut marked = a.clone();
    marked.mentions_read_at = Some(seen);
    assert_eq!(repo.get_agent("a").await.expect("agent"), marked);
    assert!(matches!(
        repo.mark_mentions_read("gone", seen).await,
        Err(DomainError::NotFound(_))
    ));
    assert!(repo.get_agent("gone").await.is_err());
}

macro_rules! on_both_stores {
    ($($test:ident),+ $(,)?) => {
        mod memory {
            $(#[tokio::test]
            async fn $test() {
                super::$test(&super::InMemoryRepository::new()).await;
            })+
        }
        mod on_firestore {
            $(#[tokio::test]
            #[ignore = "needs the Firestore emulator"]
            async fn $test() {
                for database in super::DATABASES {
                    super::$test(&super::firestore(database).await).await;
                }
            })+
        }
    };
}

on_both_stores!(
    every_write_path_keeps_the_run_record,
    a_poll_returns_what_the_records_offer,
    a_poll_returns_at_most_ten_tasks,
    poll_keys_leave_out_registered_and_revoked_agents,
    presence_and_the_mention_cursor,
);

#[tokio::test]
async fn the_reads_of_a_poll_do_not_grow_with_finished_tasks() {
    let store = || std::sync::Arc::new(InMemoryRepository::new()) as std::sync::Arc<dyn Repository>;
    let few = reads_with_finished_tasks(store(), 10).await;
    let many = reads_with_finished_tasks(store(), 1000).await;
    assert_eq!(few, many);
    assert!(few > 0 && few <= 4, "{few}");
}

async fn raw(repo: &FirestoreRepository, collection: &str, id: &str) -> Option<Value> {
    repo.db()
        .fluent()
        .select()
        .by_id_in(collection)
        .obj::<Value>()
        .one(id)
        .await
        .expect("read")
}

async fn put_raw(repo: &FirestoreRepository, collection: &str, id: &str, doc: &Value) {
    repo.db()
        .fluent()
        .update()
        .in_col(collection)
        .document_id(id)
        .object(doc)
        .execute::<Value>()
        .await
        .expect("write");
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn the_reads_of_a_poll_do_not_grow_with_finished_tasks_in_firestore() {
    let mut counts = Vec::new();
    for finished in [10, 1000] {
        let repo = std::sync::Arc::new(firestore("(default)").await);
        // Cannot be read as a task: a poll that reads every task fails on it.
        put_raw(
            &repo,
            "tasks",
            "not-a-task",
            &json!({"status": "completed"}),
        )
        .await;
        counts.push(reads_with_finished_tasks(repo, finished).await);
    }
    assert_eq!(counts[0], counts[1], "{counts:?}");
    assert!(counts[0] > 0 && counts[0] <= 4, "{counts:?}");
}

/// A record that an older version left behind starts nothing, and the poll
/// that finds it takes itself out of it.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_poll_trusts_the_task_and_not_the_record() {
    for database in DATABASES {
        let repo = firestore(database).await;
        let (a, b, _) = seed(&repo).await;
        create(&repo, "ended", None).await;
        create(&repo, "moved", None).await;
        create(&repo, "gone", None).await;
        create(&repo, "taken", None).await;
        repo.create_task(new_task("foreign", "theirs", None))
            .await
            .expect("create");
        let now = Utc::now() + Duration::seconds(1);

        // As an older version writes: the task only.
        let mut doc = raw(&repo, "tasks", "ended").await.expect("task");
        doc["status"] = json!("cancelled");
        put_raw(&repo, "tasks", "ended", &doc).await;
        let mut doc = raw(&repo, "tasks", "moved").await.expect("task");
        doc["assigned_agent_id"] = json!("b");
        put_raw(&repo, "tasks", "moved", &doc).await;
        let mut doc = raw(&repo, "tasks", "taken").await.expect("task");
        doc["status"] = json!("running");
        doc["lease_expires_at"] = json!(now + Duration::seconds(600));
        put_raw(&repo, "tasks", "taken", &doc).await;
        repo.db()
            .fluent()
            .delete()
            .from("tasks")
            .document_id("gone")
            .execute()
            .await
            .expect("delete");
        // A record that names an agent of another project.
        repo.db()
            .fluent()
            .update()
            .fields(["poll_keys"])
            .in_col("task_runs")
            .document_id("foreign")
            .object(&json!({"poll_keys": ["far", "a"]}))
            .execute::<Value>()
            .await
            .expect("write");

        assert!(ids(&repo, &a, now).await.is_empty(), "{database}");
        let keys = async |id: &str| repo.get_task_run(id).await.unwrap().unwrap().poll_keys;
        for id in ["ended", "moved", "gone"] {
            assert_eq!(keys(id).await, ["b"], "{database} {id}");
        }
        assert_eq!(keys("foreign").await, ["far"], "{database}");
        // Claimable again when its lease ends: it stays.
        assert_eq!(keys("taken").await, ["a", "b"], "{database}");
        assert_eq!(ids(&repo, &b, now).await, ["moved"], "{database}");
        // A poll changes no task.
        let stored = raw(&repo, "tasks", "moved").await.expect("task");
        assert_eq!(stored["status"], "queued");
    }
}

/// A task from before run records, or of an older version.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_task_without_a_record_is_claimed_and_gets_one() {
    for database in DATABASES {
        let repo = firestore(database).await;
        let (a, _, _) = seed(&repo).await;
        create(&repo, "old", None).await;
        repo.db()
            .fluent()
            .delete()
            .from("task_runs")
            .document_id("old")
            .execute()
            .await
            .expect("delete");
        let now = Utc::now() + Duration::seconds(1);
        assert!(ids(&repo, &a, now).await.is_empty(), "not offered yet");
        repo.claim_task("old", scope(&a), 60, now)
            .await
            .expect("claim");
        assert_run_agrees(&repo, "old", "claim without a record").await;
    }
}

async fn value_type(
    repo: &FirestoreRepository,
    collection: &str,
    id: &str,
    field: &str,
) -> ValueType {
    let document = repo
        .db()
        .fluent()
        .select()
        .by_id_in(collection)
        .one(id)
        .await
        .expect("read")
        .expect("document");
    document.fields[field].value_type.clone().expect("type")
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn new_time_fields_are_timestamps_and_old_ones_stay_text() {
    let repo = firestore("(default)").await;
    seed(&repo).await;
    create(&repo, "one", None).await;
    let presence = AgentPresence {
        last_seen_at: Utc::now(),
        state: None,
        slots: None,
    };
    repo.put_presence("a", presence).await.expect("put");
    let of = async |c, id, field| value_type(&repo, c, id, field).await;
    let at = of("task_runs", "one", "claimable_at").await;
    assert!(matches!(at, ValueType::TimestampValue(_)), "{at:?}");
    let at = of("agent_presence", "a", "last_seen_at").await;
    assert!(matches!(at, ValueType::TimestampValue(_)), "{at:?}");
    let at = of("tasks", "one", "created_at").await;
    assert!(matches!(at, ValueType::StringValue(_)), "{at:?}");
}

/// A write of the record keeps what a later version has added to it.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_write_keeps_the_fields_of_a_record_that_it_does_not_know() {
    let repo = firestore("(default)").await;
    seed(&repo).await;
    create(&repo, "one", None).await;
    repo.db()
        .fluent()
        .update()
        .fields(["claim_id"])
        .in_col("task_runs")
        .document_id("one")
        .object(&json!({"claim_id": "later"}))
        .execute::<Value>()
        .await
        .expect("write");
    repo.cancel_task("one", Utc::now()).await.expect("cancel");
    let stored = raw(&repo, "task_runs", "one").await.expect("record");
    assert_eq!(stored["claim_id"], "later");
    assert_eq!(stored["status"], "cancelled");
    assert!(stored.get("claimable_at").is_none(), "{stored}");
}

/// As an older version writes: the task only.
async fn change_task(repo: &FirestoreRepository, id: &str, fields: Value) {
    let mut doc = raw(repo, "tasks", id).await.expect("task");
    doc.as_object_mut()
        .expect("object")
        .extend(fields.as_object().expect("fields").clone());
    put_raw(repo, "tasks", id, &doc).await;
}

/// Ten records that offer what cannot be claimed do not hide the task behind
/// them for longer than one poll.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn stale_records_do_not_block_the_tasks_behind_them() {
    for database in DATABASES {
        let repo = firestore(database).await;
        let (a, _, _) = seed(&repo).await;
        let stale: Vec<String> = (0..POLL_TASK_LIMIT).map(|i| format!("s{i}")).collect();
        for id in &stale {
            create(&repo, id, None).await;
        }
        create(&repo, "behind", None).await;
        let now = Utc::now() + Duration::seconds(1);
        let lease: DateTime<Utc> = now + Duration::seconds(600);
        for id in &stale {
            let claimed = json!({
                "status": "running", "claimed_by_agent_id": "b", "lease_expires_at": lease,
            });
            change_task(&repo, id, claimed).await;
        }

        assert!(ids(&repo, &a, now).await.is_empty(), "{database}");
        assert_eq!(ids(&repo, &a, now).await, ["behind"], "{database}");
        assert_run_agrees(&repo, "s0", "a poll that found it stale").await;

        repo.claim_task("behind", scope(&a), 3600, now)
            .await
            .expect("claim");
        let later = lease + Duration::seconds(1);
        let mut found = ids(&repo, &a, later).await;
        found.sort();
        assert_eq!(found, stale, "{database}");
    }
}

/// A record that says queued or running while the task waits for a person.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_poll_stops_offering_a_task_that_waits() {
    let repo = firestore("(default)").await;
    let (a, _, _) = seed(&repo).await;
    create(&repo, "one", None).await;
    change_task(&repo, "one", json!({"status": "waiting_approval"})).await;
    let now = Utc::now() + Duration::seconds(1);
    assert!(ids(&repo, &a, now).await.is_empty());
    assert_run_agrees(&repo, "one", "a poll that found it waiting").await;
}

/// A running task without a lease can be claimed again (section 16.1), and the
/// poll and `backfill-runs` write the same about it.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_running_task_without_a_lease_is_offered_and_claimed() {
    for database in DATABASES {
        let repo = firestore(database).await;
        let (a, _, _) = seed(&repo).await;
        create(&repo, "one", None).await;
        let running = json!({"status": "running", "claimed_by_agent_id": "b"});
        change_task(&repo, "one", running).await;
        let now = Utc::now() + Duration::seconds(1);

        assert_eq!(ids(&repo, &a, now).await, ["one"], "{database}");
        let repaired = repo
            .get_task_run("one")
            .await
            .expect("read")
            .expect("record");
        assert_eq!(repaired.status, TaskStatus::Running);
        assert!(repaired.claimable_at.is_some_and(|at| at <= now));
        let report = backfill_runs(&repo, false, now + Duration::seconds(60))
            .await
            .expect("backfill-runs");
        assert_eq!((report.created, report.changed), (0, 0), "{database}");
        let later = now + Duration::seconds(120);
        assert_eq!(ids(&repo, &a, later).await, ["one"]);
        assert_eq!(repo.get_task_run("one").await.unwrap(), Some(repaired));
        repo.claim_task("one", scope(&a), 60, later)
            .await
            .expect("claim");
    }
}
