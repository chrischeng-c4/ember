//! An online write between the read and the write of `backfill-runs`. Needs the
//! Firestore emulator: `cargo test -p ember-infra --lib run_write -- --ignored`.

use std::time::Duration;

use chrono::{DateTime, Duration as Seconds, Utc};
use ember_domain::{
    AgentProfile, AgentScope, AgentSecret, AskApprovalRequest, DecideApprovalRequest, DomainError,
    Task, TaskStatus, Thread, run_of,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{COL_TASK_RUNS, FirestoreRepository, StoredRun, read_in};
use crate::repo::Repository;

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn run_write_of_the_backfill_does_not_undo_a_newer_state() {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("EMBER_FIRESTORE_DATABASE").unwrap_or("(default)".into());
    let project = format!("demo-rw-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let repo = FirestoreRepository::connect(project, &database, Some(&host))
        .await
        .expect("connect");
    let thread: Thread = serde_json::from_value(json!({
        "id": "th", "title": "t", "status": "open", "created_by": "uid",
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("thread");
    repo.create_thread(thread).await.expect("thread");
    let task: Task = serde_json::from_value(json!({
        "id": "one", "thread_id": "th", "title": "k", "status": "queued", "max_steps": 5,
        "created_by": "uid", "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("task");
    repo.create_task(task).await.expect("create");
    // Without a record, so that there is something to write.
    repo.db
        .fluent()
        .delete()
        .from("task_runs")
        .document_id("one")
        .execute()
        .await
        .expect("delete");

    let other = repo.clone();
    let mut cancel = None;
    let between = async {
        let mut running = tokio::spawn(async move {
            loop {
                match other.cancel_task("one", Utc::now()).await {
                    Err(DomainError::Conflict(_)) => tokio::task::yield_now().await,
                    done => return done,
                }
            }
        });
        // It waits for the transaction of the backfill, or has finished.
        let early = tokio::time::timeout(Duration::from_secs(2), &mut running).await;
        cancel = Some((running, early.ok()));
    };
    let outcome = repo.try_backfill_run("one", Utc::now(), between).await;
    let (running, early) = cancel.expect("between ran");
    match early {
        Some(done) => done.expect("join"),
        None => running.await.expect("join"),
    }
    .expect("cancel");
    // A backfill that lost to the cancel runs again, as the command does.
    if outcome.is_err() {
        repo.try_backfill_run("one", Utc::now(), async {})
            .await
            .expect("again");
    }

    let run = repo
        .get_task_run("one")
        .await
        .expect("read")
        .expect("record");
    assert_eq!(run.status, TaskStatus::Cancelled);
    assert_eq!((run.claimable_at, run.poll_keys), (None, Vec::new()));
    let stored: Value = repo
        .db
        .fluent()
        .select()
        .by_id_in("tasks")
        .obj()
        .one("one")
        .await
        .expect("read")
        .expect("task");
    assert_eq!(stored["status"], "cancelled");
}

// The repairs of a poll, with a write between its reads and its repair.

/// Two agents and one queued task.
async fn with_a_task() -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("EMBER_FIRESTORE_DATABASE").unwrap_or("(default)".into());
    let project = format!("demo-rp-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let repo = FirestoreRepository::connect(project, &database, Some(&host))
        .await
        .expect("connect");
    for id in ["a", "b"] {
        let agent: AgentProfile = serde_json::from_value(json!({
            "id": id, "name": id, "slug": id, "status": "active", "key_prefix": "emb_",
            "created_at": Utc::now(), "updated_at": Utc::now(),
        }))
        .expect("agent");
        let secret = AgentSecret {
            agent_id: id.into(),
            key_hash: format!("hash-{id}"),
            key_prefix: "emb_".into(),
            created_at: Utc::now(),
            revoked_at: None,
        };
        repo.create_agent(agent, secret).await.expect("agent");
    }
    let thread: Thread = serde_json::from_value(json!({
        "id": "th", "title": "t", "status": "open", "created_by": "uid",
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("thread");
    repo.create_thread(thread).await.expect("thread");
    let task: Task = serde_json::from_value(json!({
        "id": "one", "thread_id": "th", "title": "k", "status": "queued", "max_steps": 5,
        "created_by": "uid", "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("task");
    repo.create_task(task).await.expect("create");
    repo
}

/// As an older version writes: the task only.
async fn change_task(repo: &FirestoreRepository, change: impl FnOnce(&mut Task)) {
    let mut task = repo.get_task("one").await.expect("task");
    change(&mut task);
    repo.db
        .fluent()
        .update()
        .in_col("tasks")
        .document_id("one")
        .object(&task)
        .execute::<Value>()
        .await
        .expect("write");
}

/// What a poll has in hand before it repairs.
async fn read_by_a_poll(repo: &FirestoreRepository) -> (StoredRun, Task) {
    let record = read_in(&repo.db, COL_TASK_RUNS, "one")
        .await
        .expect("read")
        .expect("record");
    (record, repo.get_task("one").await.expect("task"))
}

async fn assert_record_of_the_task(repo: &FirestoreRepository) {
    let task = repo.get_task("one").await.expect("task");
    let agents = repo.list_agents().await.expect("agents");
    let run = repo.get_task_run("one").await.expect("read");
    assert_eq!(run, Some(run_of(&task, &agents)));
}

async fn offered(repo: &FirestoreRepository, agent: &str, now: DateTime<Utc>) -> usize {
    let agent = repo.get_agent(agent).await.expect("agent");
    let polled = repo.poll_claimable_tasks(&agent, now).await.expect("poll");
    polled.tasks.len()
}

fn scope(id: &str) -> AgentScope<'_> {
    AgentScope {
        id,
        project_id: "default",
    }
}

#[derive(Debug, Clone, Copy)]
enum Meanwhile {
    Approve,
    Claim,
    Cancel,
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn run_write_of_a_poll_does_not_undo_a_newer_state() {
    for meanwhile in [Meanwhile::Approve, Meanwhile::Claim, Meanwhile::Cancel] {
        let repo = with_a_task().await;
        let now = Utc::now() + Seconds::seconds(1);
        // The record still says queued; the poll is about to write running.
        let lease = match meanwhile {
            Meanwhile::Claim => now - Seconds::seconds(1),
            _ => now + Seconds::seconds(600),
        };
        change_task(&repo, |task| {
            task.status = TaskStatus::Running;
            task.claimed_by_agent_id = Some("b".into());
            task.lease_expires_at = Some(lease);
        })
        .await;
        let (record, task) = read_by_a_poll(&repo).await;

        match meanwhile {
            Meanwhile::Approve => {
                let ask = AskApprovalRequest {
                    summary: "s".into(),
                    action_type: "a".into(),
                    payload: None,
                };
                repo.request_task_approval("one", scope("b"), ask, now)
                    .await
                    .expect("ask");
                let yes = DecideApprovalRequest {
                    approved: true,
                    comment: None,
                };
                repo.decide_task_approval("one", "uid", yes, now)
                    .await
                    .expect("approve");
            }
            Meanwhile::Claim => {
                repo.claim_task("one", scope("a"), 60, now)
                    .await
                    .expect("claim");
            }
            Meanwhile::Cancel => {
                repo.cancel_task("one", now).await.expect("cancel");
            }
        }
        repo.correct_record("one", &record, &task, now).await;

        assert_record_of_the_task(&repo).await;
        // Approved: for b alone, at once. Claimed: for b when the lease ends.
        let offers = usize::from(!matches!(meanwhile, Meanwhile::Cancel));
        let later = now + Seconds::seconds(120);
        assert_eq!(offered(&repo, "b", later).await, offers, "{meanwhile:?}");
    }
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn run_write_of_a_poll_keeps_a_key_that_a_newer_write_has_set() {
    let repo = with_a_task().await;
    let now = Utc::now() + Seconds::seconds(1);
    // The task is for b alone: the poll of a is about to leave the record.
    change_task(&repo, |task| task.assigned_agent_id = Some("b".into())).await;
    let (record, _) = read_by_a_poll(&repo).await;

    // It is for both again, and is claimed.
    change_task(&repo, |task| task.assigned_agent_id = None).await;
    repo.claim_task("one", scope("b"), 60, now)
        .await
        .expect("claim");
    repo.drop_poll_key("one", &record, "a").await;

    assert_record_of_the_task(&repo).await;
    assert_eq!(offered(&repo, "a", now + Seconds::seconds(120)).await, 1);
}
