//! Each transaction that leaves a task open against an archive, in both orders
//! (`docs/design/projects.md`, section 9).

use chrono::Utc;
use ember_domain::{
    AgentProfile, AgentScope, AgentSecret, AskApprovalRequest, CheckpointTaskRequest,
    CompleteTaskRequest, DecideApprovalRequest, DomainError, FailTaskRequest, NewProject,
    OPEN_TASK_STATUSES, Task, TaskStatus,
};
use ember_infra::{InMemoryRepository, ProjectAdmin, ProjectStore, Repository};
use serde_json::json;
use uuid::Uuid;

const PROJECT: &str = "6f1d9c2a-0b7e-4a53-9a1f-2f4c8d5e7b10";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Create,
    Claim,
    Checkpoint,
    Ask,
    Approve,
    Complete,
    Fail,
}

async fn store() -> InMemoryRepository {
    let repo = InMemoryRepository::new();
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
    let agent: AgentProfile = serde_json::from_value(json!({
        "id": "a", "project_id": PROJECT, "name": "a", "slug": "a", "status": "active",
        "key_prefix": "p", "created_at": now, "updated_at": now,
    }))
    .unwrap();
    let secret = AgentSecret {
        agent_id: "a".into(),
        key_hash: "h".into(),
        key_prefix: "p".into(),
        created_at: now,
        revoked_at: None,
    };
    repo.create_agent(agent, secret).await.unwrap();
    repo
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
async fn prepared(repo: &InMemoryRepository, op: Op) -> Task {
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
    if op != Op::Approve {
        return task;
    }
    repo.request_task_approval(&task.id, scope(), ask(), Utc::now())
        .await
        .unwrap()
}

async fn run(repo: &InMemoryRepository, op: Op, task: &Task) -> Result<Task, DomainError> {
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
        Op::Approve => {
            let req = DecideApprovalRequest {
                approved: true,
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

async fn sweep(repo: &InMemoryRepository, seq: u64) {
    for id in repo.open_task_ids_in(PROJECT).await.unwrap() {
        repo.cancel_task_for_archive(&id, PROJECT, seq, Utc::now())
            .await
            .unwrap();
    }
    repo.finish_archive(PROJECT, seq, Utc::now()).await.unwrap();
}

async fn open(repo: &InMemoryRepository) -> usize {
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

#[tokio::test]
async fn an_archive_that_was_first_refuses_every_write_of_a_task() {
    for op in OPS {
        let repo = store().await;
        let task = prepared(&repo, op).await;
        repo.archive_project(PROJECT, None, "u", Utc::now())
            .await
            .unwrap();
        // Before the sweep, and after it, when the task is cancelled.
        for swept in [false, true] {
            let before = repo.list_tasks(None, None).await.unwrap();
            assert!(
                matches!(
                    run(&repo, op, &task).await,
                    Err(DomainError::ProjectArchived(_))
                ),
                "{op:?} swept={swept}"
            );
            assert_eq!(repo.list_tasks(None, None).await.unwrap(), before, "{op:?}");
            if !swept {
                sweep(&repo, 1).await;
            }
        }
        repo.unarchive_project(PROJECT, Utc::now()).await.unwrap();
        assert_eq!(open(&repo).await, 0, "{op:?}");
    }
}

#[tokio::test]
async fn an_archive_that_comes_second_cancels_what_was_left_open() {
    for op in OPS {
        let repo = store().await;
        let task = prepared(&repo, op).await;
        let after = run(&repo, op, &task).await.unwrap();
        repo.archive_project(PROJECT, None, "u", Utc::now())
            .await
            .unwrap();
        sweep(&repo, 1).await;
        repo.unarchive_project(PROJECT, Utc::now()).await.unwrap();
        assert_eq!(open(&repo).await, 0, "{op:?}");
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
#[tokio::test]
async fn an_old_archive_cannot_end_a_newer_one() {
    let repo = store().await;
    let now = Utc::now();
    let a = repo.archive_project(PROJECT, None, "a", now).await.unwrap();
    assert!(repo.open_task_ids_in(PROJECT).await.unwrap().is_empty());
    sweep(&repo, a.archive_seq).await;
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

#[tokio::test]
async fn the_counter_follows_archive_and_unarchive() {
    let repo = store().await;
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
    sweep(&repo, 1).await;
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
