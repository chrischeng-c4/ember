//! An online write between the read and the write of `backfill-runs`. Needs the
//! Firestore emulator: `cargo test -p ember-infra --lib run_write -- --ignored`.

use std::time::Duration;

use chrono::Utc;
use ember_domain::{DomainError, Task, TaskStatus, Thread};
use serde_json::{Value, json};
use uuid::Uuid;

use super::FirestoreRepository;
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
