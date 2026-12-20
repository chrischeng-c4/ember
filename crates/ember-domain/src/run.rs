//! The run record of a task and the presence of an agent
//! (`docs/design/agent-connector-protocol.md`, sections 5.1 and 12).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::{AgentProfile, Task, TaskStatus};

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

/// Whether `agent` may be offered `task`.
#[must_use]
pub fn may_take(task: &Task, agent: &AgentProfile) -> bool {
    let _ = (task, agent);
    false
}

/// The run record that follows from `task`. `agents` has every agent that could
/// be one of its `poll_keys`.
#[must_use]
pub fn run_of(task: &Task, agents: &[AgentProfile]) -> TaskRun {
    let _ = agents;
    TaskRun {
        project_id: task.project_id.clone(),
        status: task.status,
        poll_keys: Vec::new(),
        claimable_at: None,
    }
}
