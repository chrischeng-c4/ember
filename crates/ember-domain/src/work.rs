//! Whether an agent may do work (`docs/design/agent-enrollment.md`, sections
//! 8.2 and 8.3). Every place that decides this calls [`may_work`], inside the
//! transaction that writes.

use crate::agent_key::is_registered_id;
use crate::enrollment::{Allowlist, EnrollmentError, Machine};
use crate::error::DomainError;
use crate::machine::HandMadeAgents;
use crate::model::{AgentProfile, AgentStatus, Task};
use crate::project::in_project;

/// The settings of the server that the rule needs.
#[derive(Debug, Clone)]
pub struct WorkRules {
    pub hand_made: HandMadeAgents,
    pub allowed: Allowlist,
}

impl Default for WorkRules {
    /// What a store does before a server gives it its settings.
    fn default() -> Self {
        Self {
            hand_made: HandMadeAgents::On,
            allowed: Allowlist {
                uids: Vec::new(),
                everybody: true,
            },
        }
    }
}

/// The work that is asked about: its stored project, whom it is for and who
/// started it.
#[derive(Debug, Clone, Copy)]
pub struct Work<'a> {
    pub project_id: &'a str,
    pub project_active: bool,
    pub assigned: Option<&'a str>,
    pub started_by: Option<&'a str>,
}

impl<'a> Work<'a> {
    pub fn of(task: &'a Task, project_active: bool) -> Self {
        Self {
            project_id: &task.project_id,
            project_active,
            assigned: task.assigned_agent_id.as_deref(),
            started_by: task.started_by_uid.as_deref(),
        }
    }
}

/// Which point of section 8.3 failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    OtherProject,
    ProjectArchived,
    Revoked,
    Dormant,
    HandMadeOff,
    MachineRevoked,
    OwnerNotAllowed,
    /// A registered agent works only on what its owner gave to it.
    NotStartedByOwner,
}

impl Refusal {
    /// For a person who assigns, approves or retries.
    pub fn for_person(self) -> DomainError {
        let conflict = |why: &str| DomainError::Conflict(why.into());
        match self {
            Self::OtherProject => DomainError::AgentNotInProject(
                "this agent is not in the project of the thread".into(),
            ),
            Self::ProjectArchived => {
                DomainError::ProjectArchived("this project is archived".into())
            }
            Self::Revoked => conflict("this agent is revoked"),
            Self::Dormant => conflict("this agent is not in use; its machine has to resume it"),
            Self::MachineRevoked => conflict("the machine of this agent was revoked"),
            Self::OwnerNotAllowed => conflict("the owner of this agent is not on the allowlist"),
            Self::HandMadeOff => EnrollmentError::HandMadeDisabled { assigning: true }.into(),
            Self::NotStartedByOwner => EnrollmentError::TriggerNotAllowed.into(),
        }
    }

    /// For an agent that claims.
    pub fn for_claim(self, task_id: &str) -> DomainError {
        match self {
            Self::OtherProject => DomainError::NotFound(format!("task {task_id}")),
            Self::ProjectArchived => {
                DomainError::ProjectArchived("this project is archived".into())
            }
            _ => EnrollmentError::TaskNotClaimable.into(),
        }
    }

    /// For an agent that goes on with a claim it has.
    pub fn for_running(self, task_id: &str) -> DomainError {
        match self {
            Self::OtherProject | Self::ProjectArchived => self.for_claim(task_id),
            _ => EnrollmentError::ClaimNotPermitted.into(),
        }
    }
}

/// Whether a claim, or going on with one, has to read the agent: a hand-made
/// one with hand-made agents on has nothing that could refuse it, and is not
/// read for it.
pub fn must_read_agent(rules: &WorkRules, agent_id: &str) -> bool {
    rules.hand_made == HandMadeAgents::Off || is_registered_id(agent_id)
}

/// Point 2: the agent itself, whatever the work is. `machine` is that of a
/// registered agent.
pub fn may_act(
    rules: &WorkRules,
    agent: &AgentProfile,
    machine: Option<&Machine>,
) -> Result<(), Refusal> {
    if agent.status != AgentStatus::Active {
        return Err(Refusal::Revoked);
    }
    if agent.registration.dormant_at.is_some() {
        return Err(Refusal::Dormant);
    }
    match &agent.machine_id {
        // The id still tells a registered agent that lost its machine id.
        None if is_registered_id(&agent.id) => return Err(Refusal::Revoked),
        None if rules.hand_made == HandMadeAgents::Off => return Err(Refusal::HandMadeOff),
        None => {}
        Some(_) if machine.is_none_or(|machine| machine.agents_disabled) => {
            return Err(Refusal::MachineRevoked);
        }
        Some(_) => {}
    }
    match &agent.created_by {
        Some(owner) if !rules.allowed.has(owner) => Err(Refusal::OwnerNotAllowed),
        _ => Ok(()),
    }
}

/// The one rule of section 8.3: points 1, 2 and 4. Point 3 (the agent accepts
/// tasks) comes with E5.
pub fn may_work(
    rules: &WorkRules,
    agent: &AgentProfile,
    machine: Option<&Machine>,
    work: Work<'_>,
) -> Result<(), Refusal> {
    let same = in_project(&agent.id, &agent.project_id, work.project_id);
    if !same {
        return Err(Refusal::OtherProject);
    }
    if !work.project_active {
        return Err(Refusal::ProjectArchived);
    }
    may_act(rules, agent, machine)?;
    if agent.machine_id.is_some() && !owner_started(agent, work.assigned, work.started_by) {
        return Err(Refusal::NotStartedByOwner);
    }
    Ok(())
}

/// Whether a registered agent has this work from its owner.
pub(crate) fn owner_started(
    agent: &AgentProfile,
    assigned: Option<&str>,
    started_by: Option<&str>,
) -> bool {
    assigned == Some(agent.id.as_str())
        && started_by.is_some()
        && started_by == agent.created_by.as_deref()
}
