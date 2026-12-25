//! The run record of a task and the presence of an agent
//! (`docs/design/agent-connector-protocol.md`, sections 5.1 and 12).

use chrono::{DateTime, SubsecRound, Utc};
use serde::{Deserialize, Serialize};

use crate::model::{AgentProfile, AgentStatus, Task, TaskStatus};
use crate::project::in_project;
use crate::work::owner_started;

/// The index of one task for the poll. The task stays the source of truth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRun {
    pub project_id: String,
    pub status: TaskStatus,
    /// The agents that may take the task.
    pub poll_keys: Vec<String>,
    /// When the task can be claimed: its creation, or the end of its lease.
    pub claimable_at: Option<DateTime<Utc>>,
}

/// What an agent says about itself in a poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PollState {
    Idle,
    Busy,
    NoSession,
}

/// The document `agent_presence/{agent id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentPresence {
    pub last_seen_at: DateTime<Utc>,
    pub state: Option<PollState>,
    pub slots: Option<u8>,
}

/// Whether `agent` may be offered `task`, now or when its lease ends: the task
/// is open, both are in one project, and the agent is active and is the
/// assignee. Nobody but a hand-made agent is offered a task without one.
#[must_use]
pub fn may_take(task: &Task, agent: &AgentProfile) -> bool {
    !task.status.is_terminal()
        && agent.status == AgentStatus::Active
        && in_project(&agent.id, &agent.project_id, &task.project_id)
        && match task.assigned_agent_id.as_deref() {
            Some(assigned) => {
                assigned == agent.id
                    && (agent.machine_id.is_none()
                        || owner_started(agent, Some(assigned), task.started_by_uid.as_deref()))
            }
            None => agent.machine_id.is_none(),
        }
}

/// The run record that follows from `task`. `agents` has every agent that could
/// be one of its `poll_keys`.
#[must_use]
pub fn run_of(task: &Task, agents: &[AgentProfile]) -> TaskRun {
    let mut poll_keys: Vec<String> = agents
        .iter()
        .filter(|agent| may_take(task, agent))
        .map(|agent| agent.id.clone())
        .collect();
    poll_keys.sort();
    let claimable_at = match task.status {
        TaskStatus::Queued => Some(task.created_at),
        TaskStatus::Running => task.lease_expires_at,
        TaskStatus::WaitingApproval
        | TaskStatus::Completed
        | TaskStatus::Failed
        | TaskStatus::Cancelled => None,
    };
    TaskRun {
        project_id: task.project_id.clone(),
        status: task.status,
        poll_keys,
        // A store keeps microseconds.
        claimable_at: claimable_at.map(|at| at.trunc_subsecs(6)),
    }
}
