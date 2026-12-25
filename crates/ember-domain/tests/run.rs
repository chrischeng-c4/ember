//! What a run record says about its task (connector protocol, section 5.1).

use chrono::{DateTime, Duration, Utc};
use ember_domain::{AgentProfile, Task, TaskStatus, may_take, run_of};
use serde_json::{Value, json};

fn at(time: &str) -> DateTime<Utc> {
    time.parse().expect("time")
}

/// The id of a registered agent has this form.
const REGISTERED: &str = "7b213f9a9c04d1ee51aa000000000000";

fn agent(id: &str, project: &str, extra: Value) -> AgentProfile {
    let mut doc = json!({
        "id": id, "project_id": project, "name": id, "slug": id, "status": "active",
        "key_prefix": "emb_", "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-01T00:00:00Z",
    });
    doc.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(doc).expect("agent")
}

fn task(status: TaskStatus, assigned: Option<&str>) -> Task {
    let mut task: Task = serde_json::from_value(json!({
        "id": "t", "project_id": "p", "thread_id": "th", "title": "t", "status": "queued",
        "max_steps": 5, "created_by": "uid", "created_at": "2026-01-01T00:00:00.123456789Z",
        "updated_at": "2026-01-01T00:00:00Z",
    }))
    .expect("task");
    task.status = status;
    task.assigned_agent_id = assigned.map(str::to_owned);
    task
}

fn agents() -> Vec<AgentProfile> {
    vec![
        agent("b", "p", json!({})),
        agent("a", "p", json!({})),
        agent("foreign", "other", json!({})),
        agent("general", "default", json!({})),
        agent("revoked", "p", json!({"status": "revoked"})),
        agent(
            REGISTERED,
            "p",
            json!({"machine_id": "m", "created_by": "owner"}),
        ),
    ]
}

#[test]
fn an_unassigned_task_is_for_the_active_hand_made_agents_of_its_project() {
    let run = run_of(&task(TaskStatus::Queued, None), &agents());
    assert_eq!(run.poll_keys, ["a", "b"]);
    assert_eq!(
        (run.project_id.as_str(), run.status),
        ("p", TaskStatus::Queued)
    );
}

#[test]
fn an_assigned_task_is_only_for_its_assignee_if_it_may() {
    let keys = |assigned| run_of(&task(TaskStatus::Queued, Some(assigned)), &agents()).poll_keys;
    assert_eq!(keys("b"), ["b"]);
    // A registered agent has a task only from its owner (agent enrollment 8.2).
    assert!(keys(REGISTERED).is_empty());
    let mut started = task(TaskStatus::Queued, Some(REGISTERED));
    started.started_by_uid = Some("owner".into());
    assert_eq!(run_of(&started, &agents()).poll_keys, [REGISTERED]);
    started.started_by_uid = Some("somebody".into());
    assert!(run_of(&started, &agents()).poll_keys.is_empty());
    for refused in ["foreign", "general", "revoked", "unknown", ""] {
        assert!(keys(refused).is_empty(), "{refused}");
    }
}

#[test]
fn claimable_at_is_the_creation_or_the_end_of_the_lease() {
    let queued = run_of(&task(TaskStatus::Queued, None), &agents());
    // A store keeps microseconds.
    assert_eq!(queued.claimable_at, Some(at("2026-01-01T00:00:00.123456Z")));

    let mut running = task(TaskStatus::Running, None);
    let end = at("2026-01-02T00:00:00.000000999Z");
    running.lease_expires_at = Some(end);
    let run = run_of(&running, &agents());
    assert_eq!(run.claimable_at, Some(end - Duration::nanoseconds(999)));
    assert_eq!(run.poll_keys, ["a", "b"]);

    let waiting = run_of(&task(TaskStatus::WaitingApproval, Some("a")), &agents());
    assert_eq!(waiting.claimable_at, None);
    assert_eq!(waiting.poll_keys, ["a"]);
}

#[test]
fn an_ended_task_is_for_nobody() {
    for status in [
        TaskStatus::Completed,
        TaskStatus::Failed,
        TaskStatus::Cancelled,
    ] {
        for assigned in [None, Some("a")] {
            let ended = task(status, assigned);
            let run = run_of(&ended, &agents());
            assert_eq!((run.claimable_at, run.poll_keys), (None, Vec::new()));
            assert!(!may_take(&ended, &agent("a", "p", json!({}))));
        }
    }
}
