//! Each transaction that leaves a task open against an archive, in both orders
//! (`docs/design/projects.md`, section 9).
//!
//! Every scenario runs in memory and, ignored by default, on the Firestore
//! emulator: `cargo test -p ember-infra --test project_archive -- --ignored`.

#[path = "../src/test_wait.rs"]
mod test_wait;

use std::sync::Arc;

use chrono::Utc;
use ember_domain::{
    AgentProfile, AgentScope, AgentSecret, AskApprovalRequest, CheckpointTaskRequest,
    CompleteTaskRequest, DecideApprovalRequest, DomainError, FailTaskRequest, NewProject,
    OPEN_TASK_STATUSES, Task, TaskStatus,
};
use ember_infra::{FirestoreRepository, InMemoryRepository, Repository};
use serde_json::json;
use test_wait::within;
use uuid::Uuid;

const PROJECT: &str = "6f1d9c2a-0b7e-4a53-9a1f-2f4c8d5e7b10";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Create,
    Claim,
    Checkpoint,
    Ask,
    Approve,
    /// Not in [`OPS`] of the first scenario: it ends the task, so a person may.
    Reject,
    Complete,
    Fail,
}

type Store = Arc<dyn Repository>;

async fn memory() -> Store {
    Arc::new(InMemoryRepository::new())
}

/// A database of its own for each store.
async fn firestore() -> Store {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("E2E_DATABASE").unwrap_or("(default)".into());
    let project = format!("demo-pa-{}", &Uuid::new_v4().simple().to_string()[..12]);
    Arc::new(
        FirestoreRepository::connect(project, &database, Some(&host))
            .await
            .expect("connect"),
    )
}

/// General after a backfill, the project Atlas and one agent in it.
async fn seeded(repo: Store) -> Store {
    let now = Utc::now();
    repo.ensure_default_project(now).await.unwrap();
    repo.ensure_project_counter().await.unwrap();
    repo.record_backfill(true, now).await.unwrap();
    repo.create_project_as(NewProject {
        id: PROJECT.into(),
        name: "Atlas".into(),
        created_by: "u".into(),
        created_at: now,
    })
    .await
    .unwrap();
    register(&*repo, "a", PROJECT).await.unwrap();
    repo
}

async fn register(repo: &dyn Repository, id: &str, project: &str) -> Result<(), DomainError> {
    let now = Utc::now();
    let agent: AgentProfile = serde_json::from_value(json!({
        "id": id, "project_id": project, "name": id, "slug": id, "status": "active",
        "key_prefix": "p", "created_at": now, "updated_at": now,
    }))
    .unwrap();
    let secret = AgentSecret {
        agent_id: id.into(),
        key_hash: format!("hash-{id}"),
        key_prefix: "p".into(),
        created_at: now,
        revoked_at: None,
    };
    repo.create_agent(agent, secret).await.map(drop)
}

fn scope() -> AgentScope<'static> {
    AgentScope {
        id: "a",
        project_id: PROJECT,
    }
}

fn new_task() -> Task {
    let now = Utc::now();
    serde_json::from_value(json!({
        "id": Uuid::new_v4().to_string(), "project_id": PROJECT, "thread_id": "th",
        "title": "k", "status": "queued", "max_steps": 5, "created_by": "u",
        "created_at": now, "updated_at": now,
    }))
    .unwrap()
}

fn ask() -> AskApprovalRequest {
    AskApprovalRequest {
        summary: "s".into(),
        action_type: "t".into(),
        payload: None,
    }
}

/// A task in the state that `op` starts from.
async fn prepared(repo: &dyn Repository, op: Op) -> Task {
    let task = new_task();
    if op == Op::Create {
        return task;
    }
    let task = repo.create_task(task).await.unwrap();
    if matches!(op, Op::Claim) {
        return task;
    }
    let task = repo
        .claim_task(&task.id, scope(), 600, Utc::now())
        .await
        .unwrap();
    if !matches!(op, Op::Approve | Op::Reject) {
        return task;
    }
    repo.request_task_approval(&task.id, scope(), ask(), Utc::now())
        .await
        .unwrap()
}

async fn run(repo: &dyn Repository, op: Op, task: &Task) -> Result<Task, DomainError> {
    let now = Utc::now();
    let id = task.id.as_str();
    match op {
        Op::Create => repo.create_task(task.clone()).await,
        Op::Claim => repo.claim_task(id, scope(), 600, now).await,
        Op::Checkpoint => {
            let req = CheckpointTaskRequest::default();
            repo.checkpoint_task(id, scope(), req, now).await
        }
        Op::Ask => repo.request_task_approval(id, scope(), ask(), now).await,
        Op::Approve | Op::Reject => {
            let req = DecideApprovalRequest {
                approved: op == Op::Approve,
                comment: None,
            };
            repo.decide_task_approval(id, "u", req, now).await
        }
        Op::Complete => {
            let req = CompleteTaskRequest {
                result_summary: "r".into(),
                artifact_ids: Vec::new(),
            };
            repo.complete_task(id, scope(), req, now).await
        }
        Op::Fail => {
            let req = FailTaskRequest {
                error_msg: "e".into(),
            };
            repo.fail_task(id, scope(), req, now).await
        }
    }
}

async fn sweep(repo: &dyn Repository, seq: u64) {
    for id in repo.open_task_ids_in(PROJECT).await.unwrap() {
        repo.cancel_task_for_archive(&id, PROJECT, seq, Utc::now())
            .await
            .unwrap();
    }
    repo.finish_archive(PROJECT, seq, Utc::now()).await.unwrap();
}

async fn open(repo: &dyn Repository) -> usize {
    let tasks = repo.list_tasks(None, None).await.unwrap();
    tasks
        .iter()
        .filter(|t| OPEN_TASK_STATUSES.contains(&t.status))
        .count()
}

const OPS: [Op; 7] = [
    Op::Create,
    Op::Claim,
    Op::Checkpoint,
    Op::Ask,
    Op::Approve,
    Op::Complete,
    Op::Fail,
];

async fn an_archive_that_was_first_refuses_every_write_of_a_task(new: impl AsyncFn() -> Store) {
    for op in OPS {
        let repo = seeded(new().await).await;
        let task = prepared(&*repo, op).await;
        repo.archive_project(PROJECT, None, "u", Utc::now())
            .await
            .unwrap();
        // Before the sweep, and after it, when the task is cancelled.
        for swept in [false, true] {
            let before = repo.list_tasks(None, None).await.unwrap();
            assert!(
                matches!(
                    run(&*repo, op, &task).await,
                    Err(DomainError::ProjectArchived(_))
                ),
                "{op:?} swept={swept}"
            );
            assert_eq!(repo.list_tasks(None, None).await.unwrap(), before, "{op:?}");
            if !swept {
                sweep(&*repo, 1).await;
            }
        }
        repo.unarchive_project(PROJECT, Utc::now()).await.unwrap();
        assert_eq!(open(&*repo).await, 0, "{op:?}");
    }
}

async fn an_archive_that_comes_second_cancels_what_was_left_open(new: impl AsyncFn() -> Store) {
    for op in OPS {
        let repo = seeded(new().await).await;
        let task = prepared(&*repo, op).await;
        let after = run(&*repo, op, &task).await.unwrap();
        repo.archive_project(PROJECT, None, "u", Utc::now())
            .await
            .unwrap();
        sweep(&*repo, 1).await;
        repo.unarchive_project(PROJECT, Utc::now()).await.unwrap();
        assert_eq!(open(&*repo).await, 0, "{op:?}");
        let stored = repo.get_task(&after.id).await.unwrap();
        if matches!(op, Op::Complete | Op::Fail) {
            assert_eq!(stored, after, "{op:?}");
        } else {
            assert_eq!(stored.status, TaskStatus::Cancelled, "{op:?}");
            assert_eq!(stored.cancel_reason.as_deref(), Some("project_archived"));
            assert_eq!(
                stored.cancelled_while_running,
                after.status == TaskStatus::Running,
                "{op:?}"
            );
            let run = repo.get_task_run(&after.id).await.unwrap().unwrap();
            assert_eq!(run.status, TaskStatus::Cancelled);
            assert!(run.poll_keys.is_empty() && run.claimable_at.is_none());
        }
    }
}

/// A archives and finds nothing, B unarchives, a task starts, C archives: the
/// rest of A changes nothing.
async fn an_old_archive_cannot_end_a_newer_one(new: impl AsyncFn() -> Store) {
    let repo = seeded(new().await).await;
    let now = Utc::now();
    let a = repo.archive_project(PROJECT, None, "a", now).await.unwrap();
    assert!(repo.open_task_ids_in(PROJECT).await.unwrap().is_empty());
    sweep(&*repo, a.archive_seq).await;
    repo.unarchive_project(PROJECT, now).await.unwrap();
    let task = repo.create_task(new_task()).await.unwrap();

    // Active again: a request with the number does not archive it.
    for _ in 0..2 {
        assert!(matches!(
            repo.archive_project(PROJECT, Some(a.archive_seq), "a", now)
                .await,
            Err(DomainError::Conflict(_))
        ));
        assert!(matches!(
            repo.finish_archive(PROJECT, a.archive_seq, now).await,
            Err(DomainError::Conflict(_))
        ));
        assert!(matches!(
            repo.cancel_task_for_archive(&task.id, PROJECT, a.archive_seq, now)
                .await,
            Err(DomainError::Conflict(_))
        ));
        assert_eq!(repo.get_task(&task.id).await.unwrap(), task);
        if repo
            .get_project(PROJECT)
            .await
            .unwrap()
            .unwrap()
            .archive_seq
            == a.archive_seq
        {
            repo.archive_project(PROJECT, None, "c", now).await.unwrap();
        }
    }
    let project = repo.get_project(PROJECT).await.unwrap().unwrap();
    assert!(project.cleanup_pending);
    assert_eq!(project.archive_seq, 2);
}

async fn the_counter_follows_archive_and_unarchive(new: impl AsyncFn() -> Store) {
    let repo = seeded(new().await).await;
    let now = Utc::now();
    let counter = async || {
        let c = repo.project_counter().await.unwrap().unwrap();
        (c.active, c.total)
    };
    assert_eq!(counter().await, (2, 2));
    for _ in 0..2 {
        repo.archive_project(PROJECT, None, "u", now).await.unwrap();
        assert_eq!(counter().await, (1, 2));
    }
    sweep(&*repo, 1).await;
    for _ in 0..2 {
        repo.unarchive_project(PROJECT, now).await.unwrap();
        assert_eq!(counter().await, (2, 2));
    }
    assert_eq!(
        repo.archive_project("default", None, "u", now)
            .await
            .map(drop),
        Err(DomainError::ProjectIsDefault(
            "General cannot be archived".into()
        ))
    );
}

#[derive(Debug)]
struct Both(Result<Task, DomainError>, Result<(), DomainError>);

/// The write and the archive at the same time, without a given order.
async fn an_archive_at_the_same_time_leaves_no_open_task(new: impl AsyncFn() -> Store) {
    for op in OPS {
        let repo = seeded(new().await).await;
        let task = prepared(&*repo, op).await;
        let got = async {
            let both = async {
                tokio::join!(
                    run(&*repo, op, &task),
                    repo.archive_project(PROJECT, None, "u", Utc::now()),
                )
            };
            let (written, archived) = within("a write and an archive", both).await;
            Both(written, archived.map(drop))
        }
        .await;
        got.1.as_ref().expect("archive");
        assert!(
            matches!(
                got.0,
                Ok(_)
                    | Err(DomainError::ProjectArchived(_)
                        | DomainError::Conflict(_)
                        | DomainError::Busy(_))
            ),
            "{op:?}: {got:?}"
        );
        sweep(&*repo, 1).await;
        assert_eq!(open(&*repo).await, 0, "{op:?}");
    }
}

async fn an_archived_project_takes_no_new_agent(new: impl AsyncFn() -> Store) {
    let repo = seeded(new().await).await;
    register(&*repo, "first", PROJECT).await.unwrap();
    repo.archive_project(PROJECT, None, "u", Utc::now())
        .await
        .unwrap();
    assert!(matches!(
        register(&*repo, "late", PROJECT).await,
        Err(DomainError::ProjectArchived(_))
    ));
    assert!(repo.get_agent("late").await.is_err());
    repo.get_agent("first").await.unwrap();
}

async fn a_project_is_created_once_and_renamed(new: impl AsyncFn() -> Store) {
    let repo = seeded(new().await).await;
    let now = Utc::now();
    let request = |id: &str, name: &str| NewProject {
        id: id.into(),
        name: name.into(),
        created_by: "u".into(),
        created_at: now,
    };
    let (second, third) = (
        "0a000000-0000-4000-8000-000000000001",
        "0a000000-0000-4000-8000-000000000002",
    );
    let both = async {
        tokio::join!(
            repo.create_project_as(request(second, "Borealis")),
            repo.create_project_as(request(third, "Borealis")),
        )
    };
    let (one, other) = within("two projects with one name", both).await;
    let (one, other) = (one.unwrap(), other.unwrap());
    assert!(one.1 && other.1);
    assert_ne!(one.0.slug, other.0.slug);
    let again = repo.create_project_as(request(second, "Borealis")).await;
    assert_eq!(again.unwrap(), (one.0.clone(), false));
    assert!(matches!(
        repo.create_project_as(request(second, "Other")).await,
        Err(DomainError::Conflict(_))
    ));
    let counter = repo.project_counter().await.unwrap().unwrap();
    assert_eq!((counter.active, counter.total), (4, 4));

    let renamed = repo.rename_project(second, "  Cetus  ", now).await.unwrap();
    assert_eq!(
        (renamed.name.as_str(), &renamed.slug),
        ("Cetus", &one.0.slug)
    );
    let general = repo.rename_project("default", "Home", now).await.unwrap();
    assert_eq!(
        (general.name.as_str(), general.slug.as_str()),
        ("Home", "general")
    );
    assert!(general.backfilled_at.is_some());
    assert!(matches!(
        repo.rename_project("missing", "x", now).await,
        Err(DomainError::NotFound(_))
    ));
    assert_eq!(repo.list_projects().await.unwrap().len(), 4);
}

/// Unarchive waits for the cleanup, and clears what the archive wrote.
async fn an_unarchive_waits_for_the_cleanup(new: impl AsyncFn() -> Store) {
    let repo = seeded(new().await).await;
    let now = Utc::now();
    let archived = repo.archive_project(PROJECT, None, "u", now).await.unwrap();
    assert_eq!(archived.archived_by.as_deref(), Some("u"));
    assert!(matches!(
        repo.unarchive_project(PROJECT, now).await,
        Err(DomainError::ProjectCleanupPending(_))
    ));
    repo.finish_archive(PROJECT, 1, now).await.unwrap();
    let back = repo.unarchive_project(PROJECT, now).await.unwrap();
    let stored = repo.get_project(PROJECT).await.unwrap().unwrap();
    assert_eq!(stored, back);
    assert_eq!((stored.archived_at, stored.archived_by), (None, None));
}

async fn a_person_can_still_reject_in_an_archived_project(new: impl AsyncFn() -> Store) {
    let repo = seeded(new().await).await;
    let task = prepared(&*repo, Op::Reject).await;
    repo.archive_project(PROJECT, None, "u", Utc::now())
        .await
        .unwrap();
    let rejected = run(&*repo, Op::Reject, &task).await.expect("reject");
    assert_eq!(rejected.status, TaskStatus::Cancelled);
    assert_eq!(rejected.cancel_reason, None, "the person ended it");
    assert_eq!(repo.get_task(&task.id).await.unwrap(), rejected);
    let record = repo.get_task_run(&task.id).await.unwrap().unwrap();
    assert_eq!(record.status, TaskStatus::Cancelled);
    assert!(record.poll_keys.is_empty() && record.claimable_at.is_none());
}

macro_rules! on_both {
    ($($name:ident),+ $(,)?) => {
        mod in_memory {
            $(
                #[tokio::test]
                async fn $name() {
                    super::$name(super::memory).await;
                }
            )+
        }
        mod on_firestore {
            $(
                #[tokio::test]
                #[ignore = "needs the Firestore emulator"]
                async fn $name() {
                    super::$name(super::firestore).await;
                }
            )+
        }
    };
}

on_both!(
    an_archive_that_was_first_refuses_every_write_of_a_task,
    an_archive_that_comes_second_cancels_what_was_left_open,
    an_old_archive_cannot_end_a_newer_one,
    the_counter_follows_archive_and_unarchive,
    an_archive_at_the_same_time_leaves_no_open_task,
    an_archived_project_takes_no_new_agent,
    a_project_is_created_once_and_renamed,
    an_unarchive_waits_for_the_cleanup,
    a_person_can_still_reject_in_an_archived_project,
);
