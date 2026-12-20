//! The invariant of section 5.1 of the connector protocol, for every write path.
//! It states the rules itself, so that it does not repeat the code that it checks.

use chrono::{DateTime, SubsecRound, Utc};
use ember_domain::{AgentStatus, Task, TaskRun, TaskStatus};
use ember_infra::Repository;

fn expected(task: &Task, agents: &[ember_domain::AgentProfile]) -> TaskRun {
    let open = matches!(
        task.status,
        TaskStatus::Queued | TaskStatus::Running | TaskStatus::WaitingApproval
    );
    let claimable_at: Option<DateTime<Utc>> = match task.status {
        TaskStatus::Queued => Some(task.created_at),
        TaskStatus::Running => task.lease_expires_at,
        _ => None,
    };
    let mut poll_keys: Vec<String> = agents
        .iter()
        .filter(|a| open && a.status == AgentStatus::Active && a.project_id == task.project_id)
        .filter(|a| match &task.assigned_agent_id {
            Some(assigned) => &a.id == assigned,
            None => a.machine_id.is_none(),
        })
        .map(|a| a.id.clone())
        .collect();
    poll_keys.sort();
    TaskRun {
        project_id: task.project_id.clone(),
        status: task.status,
        poll_keys,
        claimable_at: claimable_at.map(|at| at.trunc_subsecs(6)),
    }
}

/// The run record of `task_id` is what follows from the task.
pub async fn assert_run_agrees(repo: &dyn Repository, task_id: &str, path: &str) {
    let task = repo.get_task(task_id).await.expect("task");
    let agents = repo.list_agents().await.expect("agents");
    let run = repo.get_task_run(task_id).await.expect("run record");
    assert_eq!(run, Some(expected(&task, &agents)), "after {path}");
}
