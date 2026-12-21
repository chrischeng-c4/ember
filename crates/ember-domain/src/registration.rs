//! Registering an agent from a connected machine
//! (`docs/design/agent-enrollment.md`, sections 5, 5.4 and 6). [`register`]
//! decides; a store reads what it needs and writes what it says, in one
//! transaction.

use chrono::{DateTime, Days, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agent_key::{AgentKey, KeyState, registered_agent_slugs};
use crate::api_key::{API_KEY_PREFIX, hash_api_key};
use crate::enrollment::{Actor, AuditAction, AuditEvent, DayCounts, EnrollmentError, Machine};
use crate::error::DomainError;
use crate::model::{AgentProfile, AgentStatus, Registration, RevokedBy};
use crate::project::{DEFAULT_PROJECT_ID, Project, ProjectStatus, can_be_document_id, clean_name};

pub const NEW_AGENTS_PER_DAY: u32 = 100;
pub const AGENTS_PER_MACHINE_EVER: u32 = 3000;
pub const KEY_REPLACEMENTS_PER_DAY: u32 = 200;
const MAX_DESCRIPTION_CHARS: usize = 500;
const MAX_CAPABILITIES: usize = 20;
const MAX_CAPABILITY_CHARS: usize = 40;

/// The body of `POST /machine/agents`.
#[derive(Debug, Clone, Deserialize)]
pub struct RegisterRequest {
    pub installation_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub key_prefix: String,
    pub key_hash: String,
    #[serde(default)]
    pub accepts_tasks: bool,
    #[serde(default)]
    pub replace_key_version: Option<u64>,
    #[serde(default)]
    pub project_id: Option<String>,
}

impl RegisterRequest {
    /// The request with its values in the stored form, or what is wrong.
    pub fn checked(mut self) -> Result<Self, DomainError> {
        let invalid = |why: &str| Err(DomainError::InvalidInput(why.into()));
        let Ok(installation) = Uuid::parse_str(&self.installation_id) else {
            return invalid("installation_id must be a UUID");
        };
        self.installation_id = installation.to_string();
        self.name = clean_name(&self.name)?;
        if self.description.chars().count() > MAX_DESCRIPTION_CHARS {
            return invalid("a description has at most 500 characters");
        }
        if self.capabilities.len() > MAX_CAPABILITIES
            || self
                .capabilities
                .iter()
                .any(|one| one.chars().count() > MAX_CAPABILITY_CHARS)
        {
            return invalid("at most 20 capabilities of 40 characters");
        }
        let hex = |text: &str, length: usize| {
            text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        };
        // Only for display, so nothing else of the key may be in it.
        if !self
            .key_prefix
            .strip_prefix(API_KEY_PREFIX)
            .is_some_and(|rest| hex(rest, 8))
        {
            return invalid("key_prefix must be `emb_` and 8 lowercase hex characters");
        }
        if !hex(&self.key_hash, 64) {
            return invalid("key_hash must be 64 lowercase hex characters");
        }
        self.project_id = self.project_id.filter(|id| !id.is_empty());
        match &self.project_id {
            None => Err(EnrollmentError::ProjectMissing.into()),
            Some(id) if !can_be_document_id(id) => Err(EnrollmentError::ProjectNotAllowed.into()),
            Some(_) => Ok(self),
        }
    }
}

/// The id of the agent of one installation on one machine.
pub fn agent_id_of(machine_id: &str, installation_id: &str) -> String {
    let digest = hash_api_key(&format!("ember-agent:v1:{machine_id}:{installation_id}"));
    digest.chars().take(32).collect()
}

/// What the store has for one registration. The credential of `machine` has
/// been checked.
pub struct Registering<'a> {
    pub machine: &'a Machine,
    /// The record of [`agent_id_of`].
    pub agent: Option<&'a AgentProfile>,
    /// The document of the hash of the request.
    pub key: Option<&'a AgentKey>,
    /// An agent from before the key documents has this hash.
    pub hash_in_secrets: bool,
    /// The project of the request.
    pub project: Option<&'a Project>,
    /// The first of [`registered_agent_slugs`] that nobody has. Only needed
    /// for a new agent.
    pub slug: Option<String>,
    pub now: DateTime<Utc>,
}

/// What happens to the keys of the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySlot {
    Unchanged,
    /// The first key.
    First,
    /// Every active key ends.
    Replaced,
}

/// What a registration changes.
#[derive(Debug, Clone)]
pub struct Step {
    pub agent: AgentProfile,
    pub machine: Option<Machine>,
    pub key: KeySlot,
    pub events: Vec<AuditEvent>,
}

impl Step {
    pub fn is_new(&self) -> bool {
        self.key == KeySlot::First
    }
}

/// The answer to a registration.
#[derive(Debug, Clone, Serialize)]
pub struct Registered {
    pub agent: AgentProfile,
    pub key_version: u64,
    pub places_used: u32,
    pub max_agents: u32,
    /// Whether the agent is new.
    pub created: bool,
}

/// Decides a registration (the tables of sections 5 and 5.4).
pub fn register(request: &RegisterRequest, state: &Registering<'_>) -> Result<Step, DomainError> {
    let Registering { machine, now, .. } = *state;
    let id = agent_id_of(&machine.id, &request.installation_id);
    let project_id = request
        .project_id
        .clone()
        .ok_or(EnrollmentError::ProjectMissing)?;
    let Some(present) = state.agent else {
        return new_agent(request, state, id, project_id);
    };
    if present.status == AgentStatus::Revoked {
        let revoked_by = present
            .registration
            .revoked_by
            .unwrap_or(RevokedBy::Unknown);
        return Err(EnrollmentError::AgentRevoked { revoked_by }.into());
    }
    // A record without one of these was written by an older server, and counts
    // as revoked (section 14.6).
    if present.machine_id.is_none() || present.key_version.is_none() {
        let revoked_by = RevokedBy::Unknown;
        return Err(EnrollmentError::AgentRevoked { revoked_by }.into());
    }
    if project_id != present.project_id {
        return Err(EnrollmentError::ProjectMismatch {
            project_id: present.project_id.clone(),
        }
        .into());
    }
    let version = present.key_version.unwrap_or(1);
    let mut agent = present.clone();
    let mut changed = machine.clone();
    let mut events = Vec::new();
    let mut key = KeySlot::Unchanged;
    let same = state
        .key
        .is_some_and(|key| key.agent_id == id && key.state == KeyState::Active);
    if !same {
        // The owner made the present key: only a repeat of that one goes on.
        if present.registration.key_set_by.is_some() {
            return Err(EnrollmentError::KeySetByOwner.into());
        }
        if state.key.is_some() || state.hash_in_secrets {
            return Err(key_in_use());
        }
        if request.replace_key_version != Some(version) {
            return Err(EnrollmentError::KeyMismatch {
                key_version: version,
            }
            .into());
        }
        let mut today = counts(machine, now);
        if today.key_replacements >= KEY_REPLACEMENTS_PER_DAY {
            return Err(limit(now));
        }
        today.key_replacements += 1;
        changed.today = Some(today);
        agent.key_version = Some(version + 1);
        agent.key_prefix.clone_from(&request.key_prefix);
        agent.updated_at = now;
        key = KeySlot::Replaced;
        events.push(event(AuditAction::AgentKeyReplaced, machine, &agent, now));
    }
    if agent.registration.dormant_at.is_some() {
        ensure_active(state.project, &project_id)?;
        take_place(&mut changed)?;
        agent.registration.dormant_at = None;
        agent.registration.holds_place = true;
        agent.updated_at = now;
    }
    Ok(Step {
        machine: (changed != *machine).then_some(changed),
        agent,
        key,
        events,
    })
}

fn new_agent(
    request: &RegisterRequest,
    state: &Registering<'_>,
    id: String,
    project_id: String,
) -> Result<Step, DomainError> {
    let Registering { machine, now, .. } = *state;
    if !machine.project_ids.contains(&project_id) {
        return Err(EnrollmentError::ProjectNotAllowed.into());
    }
    ensure_active(state.project, &project_id)?;
    if state.key.is_some() || state.hash_in_secrets {
        return Err(key_in_use());
    }
    let mut changed = machine.clone();
    let mut today = counts(machine, now);
    if machine.agents_total >= AGENTS_PER_MACHINE_EVER {
        return Err(EnrollmentError::AgentTotalLimit.into());
    }
    if today.new_agents >= NEW_AGENTS_PER_DAY {
        return Err(limit(now));
    }
    take_place(&mut changed)?;
    today.new_agents += 1;
    changed.today = Some(today);
    changed.agents_total += 1;
    changed.last_registration_at = Some(now);
    let slug = state
        .slug
        .clone()
        .ok_or_else(|| DomainError::Conflict("no free slug".into()))?;
    let agent = AgentProfile {
        id,
        project_id,
        name: request.name.clone(),
        slug,
        description: request.description.clone(),
        capabilities: request.capabilities.clone(),
        status: AgentStatus::Active,
        key_prefix: request.key_prefix.clone(),
        last_polled_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
        mentions_read_at: None,
        machine_id: Some(machine.id.clone()),
        created_by: Some(machine.owner_uid.clone()),
        key_version: Some(1),
        registration: Registration {
            accepts_tasks: Some(request.accepts_tasks),
            holds_place: true,
            ..Registration::default()
        },
    };
    let events = vec![event(AuditAction::AgentRegistered, machine, &agent, now)];
    Ok(Step {
        agent,
        machine: Some(changed),
        key: KeySlot::First,
        events,
    })
}

/// The slugs to try for the agent of `request` on `machine_id`.
pub fn slugs_of(machine_id: &str, request: &RegisterRequest) -> Vec<String> {
    registered_agent_slugs(
        &request.name,
        &agent_id_of(machine_id, &request.installation_id),
    )
}

/// The event of something that a machine did to an agent.
fn event(
    action: AuditAction,
    machine: &Machine,
    agent: &AgentProfile,
    now: DateTime<Utc>,
) -> AuditEvent {
    let mut event = AuditEvent::new(action, "", &machine.id, now);
    event.actor = Actor::Machine(machine.id.clone());
    event.agent_id = Some(agent.id.clone());
    event.project_id = Some(agent.project_id.clone());
    event
}

fn key_in_use() -> DomainError {
    DomainError::KeyInUse("this key belongs to another agent".into())
}

fn ensure_active(project: Option<&Project>, id: &str) -> Result<(), DomainError> {
    match project {
        Some(project) if project.status == ProjectStatus::Archived => Err(
            DomainError::ProjectArchived("this project is archived".into()),
        ),
        // General needs no document.
        None if id == DEFAULT_PROJECT_ID => Ok(()),
        // A machine lists it, but there is no such project.
        None => Err(EnrollmentError::ProjectNotAllowed.into()),
        Some(_) => Ok(()),
    }
}

fn take_place(machine: &mut Machine) -> Result<(), DomainError> {
    if machine.places_used >= machine.max_agents {
        return Err(EnrollmentError::AgentLimit {
            used: machine.places_used,
            max: machine.max_agents,
        }
        .into());
    }
    machine.places_used += 1;
    Ok(())
}

fn counts(machine: &Machine, now: DateTime<Utc>) -> DayCounts {
    let day = now.date_naive();
    match machine.today {
        Some(today) if today.day == day => today,
        _ => DayCounts {
            day,
            new_agents: 0,
            key_replacements: 0,
        },
    }
}

/// Refused until midnight UTC.
fn limit(now: DateTime<Utc>) -> DomainError {
    let midnight = now
        .date_naive()
        .checked_add_days(Days::new(1))
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map_or(now, |at| at.and_utc());
    let retry_after = u64::try_from((midnight - now).num_seconds())
        .unwrap_or(0)
        .max(1);
    EnrollmentError::RegistrationLimit { retry_after }.into()
}
