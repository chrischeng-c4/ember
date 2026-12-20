//! The order of an archive against the writes that read the project, and what a
//! failed transaction leaves behind. Needs the Firestore emulator:
//! `cargo test -p ember-infra --lib firestore_repo::projects -- --ignored`.

use std::collections::BTreeSet;
use std::future::Future;
use std::time::Duration;

use chrono::Utc;
use ember_domain::{
    AgentProfile, AgentScope, AgentSecret, DomainError, NewProject, Task, TaskStatus,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::super::FirestoreRepository;
use crate::projects::{ProjectAdmin, ProjectStore};
use crate::repo::Repository;

const PROJECT: &str = "6f1d9c2a-0b7e-4a53-9a1f-2f4c8d5e7b10";

async fn firestore() -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("E2E_DATABASE").unwrap_or("(default)".into());
    let project = format!("demo-pj-{}", &Uuid::new_v4().simple().to_string()[..12]);
    FirestoreRepository::connect(project, &database, Some(&host))
        .await
        .expect("connect")
}

fn new_project(id: &str) -> NewProject {
    NewProject {
        id: id.into(),
        name: "Atlas".into(),
        created_by: "u".into(),
        created_at: Utc::now(),
    }
}

async fn atlas() -> FirestoreRepository {
    let repo = firestore().await;
    let now = Utc::now();
    repo.ensure_default_project(now).await.expect("general");
    repo.ensure_project_counter().await.expect("counter");
    repo.record_backfill(true, now).await.expect("mark");
    repo.create_project_as(new_project(PROJECT))
        .await
        .expect("project");
    repo
}

async fn register(repo: FirestoreRepository, id: &str) -> Result<(), DomainError> {
    let now = Utc::now();
    let agent: AgentProfile = serde_json::from_value(json!({
        "id": id, "project_id": PROJECT, "name": id, "slug": id, "status": "active",
        "key_prefix": "p", "created_at": now, "updated_at": now,
    }))
    .expect("agent");
    let secret = AgentSecret {
        agent_id: id.into(),
        key_hash: format!("hash-{id}"),
        key_prefix: "p".into(),
        created_at: now,
        revoked_at: None,
    };
    repo.create_agent(agent, secret).await.map(drop)
}

fn task(id: &str) -> Task {
    serde_json::from_value(json!({
        "id": id, "project_id": PROJECT, "thread_id": "th", "title": "k",
        "status": "queued", "max_steps": 5, "created_by": "u",
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("task")
}

/// Holds `first` after it read the project, archives meanwhile, and lets both
/// end. The archive must not be able to pass in between.
async fn archive_during<T: Send + 'static>(
    repo: &FirestoreRepository,
    first: impl Future<Output = T> + Send + 'static,
) -> T {
    let gate = repo.pause_at_project_check();
    let first = tokio::spawn(first);
    tokio::time::timeout(Duration::from_secs(20), gate.reached())
        .await
        .expect("the project is not read in the transaction");
    let other = repo.clone();
    let mut archive = tokio::spawn(async move {
        loop {
            match other.archive_project(PROJECT, None, "u", Utc::now()).await {
                Err(DomainError::Busy(_)) => tokio::task::yield_now().await,
                done => return done,
            }
        }
    });
    let early = tokio::time::timeout(Duration::from_secs(2), &mut archive).await;
    assert!(early.is_err(), "the archive passed between read and write");
    gate.resume();
    let got = first.await.expect("join");
    archive.await.expect("join").expect("archive");
    got
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn an_archive_waits_for_a_creation_of_a_task() {
    let repo = atlas().await;
    let other = repo.clone();
    archive_during(&repo, async move { other.create_task(task("t")).await })
        .await
        .expect("create");
    assert_eq!(
        repo.open_task_ids_in(PROJECT).await.expect("open"),
        ["t".to_owned()]
    );
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn an_archive_waits_for_a_claim() {
    let repo = atlas().await;
    register(repo.clone(), "a").await.expect("agent");
    repo.create_task(task("t")).await.expect("create");
    let other = repo.clone();
    let claimed = archive_during(&repo, async move {
        let scope = AgentScope {
            id: "a",
            project_id: PROJECT,
        };
        other.claim_task("t", scope, 600, Utc::now()).await
    })
    .await
    .expect("claim");
    assert_eq!(claimed.status, TaskStatus::Running);
    assert!(
        repo.cancel_task_for_archive("t", PROJECT, 1, Utc::now())
            .await
            .expect("cancel")
    );
    let stored = repo.get_task("t").await.expect("task");
    assert!(stored.cancelled_while_running);
    let run = repo.get_task_run("t").await.expect("run").expect("record");
    assert_eq!(run.status, TaskStatus::Cancelled);
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn an_archive_waits_for_a_registration() {
    let repo = atlas().await;
    archive_during(&repo, register(repo.clone(), "a"))
        .await
        .expect("register");
    repo.get_agent("a").await.expect("agent");
    assert!(matches!(
        register(repo.clone(), "b").await,
        Err(DomainError::ProjectArchived(_))
    ));
}

async fn put(repo: &FirestoreRepository, collection: &str, id: &str, document: Value) {
    repo.db
        .fluent()
        .update()
        .in_col(collection)
        .document_id(id)
        .object(&document)
        .execute::<Value>()
        .await
        .expect("write");
}

/// A document that cannot be read as what it is.
fn garbage() -> Value {
    json!({ "name": 1, "active": "x", "accepted": 1 })
}

/// A transaction that failed must not keep its lock on the document.
async fn free(repo: &FirestoreRepository, collection: &str, id: &str) {
    let write = put(repo, collection, id, json!({ "name": 2 }));
    tokio::time::timeout(Duration::from_secs(5), write)
        .await
        .expect("the document is still locked");
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_creation_of_a_project_keeps_no_lock() {
    let repo = firestore().await;
    put(&repo, "projects", PROJECT, garbage()).await;
    repo.create_project(new_project(PROJECT))
        .await
        .expect_err("unreadable");
    free(&repo, "projects", PROJECT).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_creation_of_general_keeps_no_lock() {
    let repo = firestore().await;
    put(&repo, "projects", "default", garbage()).await;
    repo.ensure_default_project(Utc::now())
        .await
        .expect_err("unreadable");
    free(&repo, "projects", "default").await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_count_of_the_projects_keeps_no_lock() {
    let repo = firestore().await;
    put(&repo, "projects", PROJECT, garbage()).await;
    repo.ensure_project_counter().await.expect_err("unreadable");
    free(&repo, "projects", PROJECT).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_acceptance_of_files_keeps_no_lock() {
    let repo = firestore().await;
    put(&repo, "project_counters", "backfill", garbage()).await;
    repo.accept_files(&BTreeSet::from(["a".to_owned()]))
        .await
        .expect_err("unreadable");
    free(&repo, "project_counters", "backfill").await;
}

/// A task that cannot be read is listed, and does not stop the others.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_task_that_cannot_be_read_does_not_hold_up_the_others() {
    let repo = atlas().await;
    let broken = json!({ "project_id": PROJECT, "status": "queued", "title": 1 });
    put(&repo, "tasks", "a", broken).await;
    repo.create_task(task("b")).await.expect("create");
    repo.archive_project(PROJECT, None, "u", Utc::now())
        .await
        .expect("archive");
    let mut open = repo.open_task_ids_in(PROJECT).await.expect("open");
    open.sort();
    assert_eq!(open, ["a".to_owned(), "b".to_owned()]);
    repo.cancel_task_for_archive("a", PROJECT, 1, Utc::now())
        .await
        .expect_err("unreadable");
    assert!(
        repo.cancel_task_for_archive("b", PROJECT, 1, Utc::now())
            .await
            .expect("cancel")
    );
    assert_eq!(
        repo.open_task_ids_in(PROJECT).await.expect("open"),
        ["a".to_owned()]
    );
}
