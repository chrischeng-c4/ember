//! Connecting a machine: requests, approval, renewal and the projects of a
//! machine (`docs/design/agent-enrollment.md`, sections 3, 4, 5.4 and 14.5,
//! and `docs/design/projects.md`, section 12.2). Both stores use these rules,
//! each inside one transaction.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api_key::verify_hash_ct;
use crate::error::DomainError;
use crate::machine::{MACHINE_CREDENTIAL_PREFIX, USER_CODE_ALPHABET};
use crate::model::RevokedBy;
use crate::project::{Project, ProjectStatus, can_be_document_id};

/// How long a request and its short code are valid.
pub const REQUEST_LIFETIME_SECS: i64 = 600;
/// How long a request is kept after it ends.
pub const REQUEST_KEPT_SECS: i64 = 86_400;
/// How often a client may ask for the status.
pub const POLL_INTERVAL_SECS: u64 = 5;
/// Status requests of one known source in a minute.
pub const STATUS_PER_SOURCE_MINUTE: u32 = 120;
/// The window of the limits that are counted in the store.
pub const LIMIT_WINDOW_SECS: i64 = 600;
pub const REQUESTS_PER_SOURCE: u32 = 5;
pub const REQUESTS_PER_HUB: u32 = 60;
pub const RENEWALS_PER_MACHINE: u32 = 5;
pub const WRONG_CODES_PER_USER: u32 = 10;
pub const DEFAULT_APPROVAL_DAYS: u32 = 30;
pub const MAX_APPROVAL_DAYS: u32 = 90;
pub const DEFAULT_MACHINE_AGENTS: u32 = 50;
pub const MAX_MACHINE_AGENTS: u32 = 100;
pub const MAX_MACHINE_PROJECTS: usize = 50;
/// A machine can be renewed until this long after its expiry.
pub const RENEWAL_GRACE_DAYS: i64 = 30;
pub const EVENT_KEPT_DAYS: i64 = 365;
pub const MAX_LISTED_EVENTS: usize = 50;

/// What enrollment refuses (section 13).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnrollmentError {
    #[error("enrollment is turned off in this hub")]
    Disabled,
    #[error("enrollment is paused")]
    Paused,
    #[error("too many requests; try again later")]
    RateLimited { scope: Limit, retry_after: u64 },
    #[error("no such code")]
    CodeNotFound,
    #[error("no such request")]
    RequestNotFound,
    #[error("this code was already used")]
    CodeUsed,
    #[error("this code has expired")]
    CodeExpired,
    #[error("a machine with this id exists")]
    MachineExists,
    /// The credential of a revoked machine.
    #[error("this machine was revoked")]
    MachineRevoked,
    /// A person works on a revoked machine.
    #[error("this machine was revoked")]
    RevokedMachine,
    #[error("this machine has expired")]
    MachineExpired,
    #[error("this machine was renewed with another credential")]
    CredentialReplaced { renewed_at: DateTime<Utc> },
    #[error("the owner of this machine is not on the allowlist")]
    OwnerNotAllowed,
    #[error("only the owner of this machine can do this")]
    NotMachineOwner,
    #[error("this machine expired too long ago to be renewed")]
    RenewalTooLate,
    #[error("the projects of this machine were changed meanwhile")]
    ProjectsChanged {
        project_ids: Vec<String>,
        projects_version: u64,
    },
    #[error("a machine needs at least one project")]
    ProjectRequired,
    /// A registration names no project.
    #[error("name the project of the agent")]
    ProjectMissing,
    #[error("this machine may not put an agent into that project")]
    ProjectNotAllowed,
    /// Hand-made agents are turned off. A person who assigns gets `409`.
    #[error("agents that a person created are turned off in this hub")]
    HandMadeDisabled { assigning: bool },
    #[error("only the owner of this agent can have it work")]
    TriggerNotAllowed,
    #[error("only the owner of this agent can do this")]
    NotAgentOwner,
    #[error("the key of this agent cannot be replaced from this version")]
    KeyMismatch { key_version: u64 },
    #[error("the owner of this agent made its key")]
    KeySetByOwner,
    #[error("this agent was revoked")]
    AgentRevoked { revoked_by: RevokedBy },
    #[error("this agent is in another project")]
    ProjectMismatch { project_id: String },
    #[error("this machine has registered as many agents as it ever may")]
    AgentTotalLimit,
    #[error("no place is free on this machine")]
    AgentLimit { used: u32, max: u32 },
    #[error("too many registrations today")]
    RegistrationLimit { retry_after: u64 },
    #[error("this task is not for this agent to claim")]
    TaskNotClaimable,
    #[error("this agent may not continue this task")]
    ClaimNotPermitted,
}

impl EnrollmentError {
    pub fn status_code(&self) -> u16 {
        match self {
            Self::ProjectRequired | Self::ProjectMissing => 400,
            Self::MachineRevoked | Self::MachineExpired | Self::CredentialReplaced { .. } => 401,
            Self::Disabled
            | Self::Paused
            | Self::OwnerNotAllowed
            | Self::NotMachineOwner
            | Self::ProjectNotAllowed
            | Self::HandMadeDisabled { assigning: false }
            | Self::TriggerNotAllowed
            | Self::NotAgentOwner => 403,
            Self::CodeNotFound | Self::RequestNotFound => 404,
            Self::CodeUsed
            | Self::MachineExists
            | Self::RevokedMachine
            | Self::RenewalTooLate
            | Self::ProjectsChanged { .. }
            | Self::HandMadeDisabled { assigning: true }
            | Self::KeyMismatch { .. }
            | Self::KeySetByOwner
            | Self::AgentRevoked { .. }
            | Self::ProjectMismatch { .. }
            | Self::AgentTotalLimit
            | Self::AgentLimit { .. }
            | Self::TaskNotClaimable
            | Self::ClaimNotPermitted => 409,
            Self::CodeExpired => 410,
            Self::RateLimited { .. } | Self::RegistrationLimit { .. } => 429,
        }
    }

    pub fn error_code(&self) -> &'static str {
        match self {
            Self::Disabled => "ENROLLMENT_DISABLED",
            Self::Paused => "ENROLLMENT_PAUSED",
            Self::RateLimited { .. } => "RATE_LIMITED",
            Self::CodeNotFound => "CODE_NOT_FOUND",
            Self::RequestNotFound => "REQUEST_NOT_FOUND",
            Self::CodeUsed => "CODE_USED",
            Self::CodeExpired => "CODE_EXPIRED",
            Self::MachineExists => "MACHINE_EXISTS",
            Self::MachineRevoked | Self::RevokedMachine => "MACHINE_REVOKED",
            Self::CredentialReplaced { .. } => "CREDENTIAL_REPLACED",
            Self::MachineExpired => "MACHINE_EXPIRED",
            Self::OwnerNotAllowed => "OWNER_NOT_ALLOWED",
            Self::NotMachineOwner => "NOT_MACHINE_OWNER",
            Self::RenewalTooLate => "RENEWAL_TOO_LATE",
            Self::ProjectsChanged { .. } => "PROJECTS_CHANGED",
            Self::ProjectRequired | Self::ProjectMissing => "PROJECT_REQUIRED",
            Self::ProjectNotAllowed => "PROJECT_NOT_ALLOWED",
            Self::HandMadeDisabled { .. } => "HAND_MADE_AGENTS_DISABLED",
            Self::TriggerNotAllowed => "TRIGGER_NOT_ALLOWED",
            Self::NotAgentOwner => "NOT_AGENT_OWNER",
            Self::KeyMismatch { .. } => "KEY_MISMATCH",
            Self::KeySetByOwner => "KEY_SET_BY_OWNER",
            Self::AgentRevoked { .. } => "AGENT_REVOKED",
            Self::ProjectMismatch { .. } => "PROJECT_MISMATCH",
            Self::AgentTotalLimit => "AGENT_TOTAL_LIMIT",
            Self::AgentLimit { .. } => "AGENT_LIMIT",
            Self::RegistrationLimit { .. } => "REGISTRATION_LIMIT",
            Self::TaskNotClaimable => "TASK_NOT_CLAIMABLE",
            Self::ClaimNotPermitted => "CLAIM_NOT_PERMITTED",
        }
    }
}

/// Which counted limit was reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Limit {
    Source,
    Hub,
    Machine,
    WrongCodes,
    Status,
}

/// The users who may sign in, and so own a machine.
#[derive(Debug, Clone, Default)]
pub struct Allowlist {
    pub uids: Vec<String>,
    /// The emulator with an empty list allows everybody.
    pub everybody: bool,
}

impl Allowlist {
    pub fn has(&self, uid: &str) -> bool {
        self.everybody || self.uids.iter().any(|allowed| allowed == uid)
    }
}

/// The document `machines/{id}`. The hashes never leave the server: the API
/// answers with views that have no such field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub id: String,
    pub name: String,
    pub owner_uid: String,
    pub credential_hash: String,
    #[serde(default)]
    pub previous_credential_hash: Option<String>,
    #[serde(default)]
    pub renewed_at: Option<DateTime<Utc>>,
    pub approved_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub max_agents: u32,
    #[serde(default)]
    pub places_used: u32,
    #[serde(default)]
    pub project_ids: Vec<String>,
    #[serde(default)]
    pub projects_version: u64,
    #[serde(default)]
    pub last_registration_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub revoked_at: Option<DateTime<Utc>>,
    /// Revoked together with its agents, which are then refused (E4).
    #[serde(default)]
    pub agents_disabled: bool,
    /// How many agents it has ever registered, also revoked ones.
    #[serde(default)]
    pub agents_total: u32,
    /// What it did on one day, for the limits of section 5.1.
    #[serde(default)]
    pub today: Option<DayCounts>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayCounts {
    /// The day in UTC.
    pub day: NaiveDate,
    pub new_agents: u32,
    pub key_replacements: u32,
}

/// The fields of a machine that registration and a revoke write.
pub const AGENT_COUNT_FIELDS: [&str; 4] = [
    "places_used",
    "agents_total",
    "today",
    "last_registration_at",
];

/// The fields that a renewal writes, and no other.
pub const RENEWAL_FIELDS: [&str; 7] = [
    "credential_hash",
    "previous_credential_hash",
    "renewed_at",
    "expires_at",
    "max_agents",
    "project_ids",
    "projects_version",
];
/// The fields that a change of the projects writes.
pub const PROJECT_FIELDS: [&str; 2] = ["project_ids", "projects_version"];

/// What was decided about a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub approve: bool,
    pub by: String,
    pub by_name: String,
    pub at: DateTime<Utc>,
    /// Zero and empty for a denial.
    pub days: u32,
    pub max_agents: u32,
    pub project_ids: Vec<String>,
}

/// The document `machine_requests/{credential hash}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineRequest {
    pub credential_hash: String,
    pub machine_id: String,
    pub machine_name: String,
    pub user_code: String,
    /// For a renewal, the hash of the credential that asked for it.
    #[serde(default)]
    pub renews: Option<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub decision: Option<Decision>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    Pending,
    Approved,
    Denied,
    Expired,
}

impl MachineRequest {
    pub fn state(&self, now: DateTime<Utc>) -> RequestState {
        match &self.decision {
            Some(decision) if decision.approve => RequestState::Approved,
            Some(_) => RequestState::Denied,
            None if now >= self.expires_at => RequestState::Expired,
            None => RequestState::Pending,
        }
    }

    /// Past the time at which the store deletes it. The store can still return
    /// it, so this is compared.
    pub fn deleted(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at + Duration::seconds(REQUEST_KEPT_SECS)
    }
}

/// An event of a machine (section 14.5). It has no secret and no address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    pub id: String,
    pub at: DateTime<Utc>,
    pub action: AuditAction,
    pub actor: Actor,
    pub machine_id: String,
    pub credential_prefix: String,
    /// Only for the event of an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditAction {
    AgentRegistered,
    AgentKeyReplaced,
    AgentRevoked,
    MachineApproved,
    MachineDenied,
    MachineRenewed,
    MachineProjectsChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Actor {
    User(String),
    Machine(String),
    Agent(String),
}

impl AuditEvent {
    pub fn new(action: AuditAction, uid: &str, machine_id: &str, at: DateTime<Utc>) -> Self {
        let short: String = machine_id.chars().take(8).collect();
        Self {
            id: Uuid::new_v4().to_string(),
            at,
            action,
            actor: Actor::User(uid.to_owned()),
            machine_id: machine_id.to_owned(),
            credential_prefix: format!("{MACHINE_CREDENTIAL_PREFIX}{short}"),
            agent_id: None,
            project_id: None,
            added: Vec::new(),
            removed: Vec::new(),
        }
    }
}

fn refuse(refused: EnrollmentError) -> DomainError {
    DomainError::Enrollment(refused)
}

/// What a request wants to do with a machine credential (section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Register or change something.
    Use,
    /// Ask for a renewal.
    Renew,
    /// Read the own state.
    Read,
    /// Only take access away.
    TakeAway,
}

/// Whether the credential with `hash` may do this with `machine`. Checked in
/// this order: the hash, not revoked, not expired, the owner is allowed.
pub fn check_credential(
    machine: &Machine,
    hash: &str,
    access: Access,
    now: DateTime<Utc>,
    allowed: &Allowlist,
) -> Result<(), DomainError> {
    if !verify_hash_ct(&machine.credential_hash, hash) {
        let replaced = machine
            .previous_credential_hash
            .as_deref()
            .is_some_and(|previous| verify_hash_ct(previous, hash));
        return Err(match machine.renewed_at {
            Some(renewed_at) if replaced => {
                refuse(EnrollmentError::CredentialReplaced { renewed_at })
            }
            _ => DomainError::Unauthorized("unknown machine credential".into()),
        });
    }
    if access == Access::TakeAway {
        return Ok(());
    }
    if machine.revoked_at.is_some() {
        return Err(refuse(EnrollmentError::MachineRevoked));
    }
    if access == Access::Read {
        return Ok(());
    }
    if access == Access::Renew {
        ensure_renewable(machine, now)?;
    } else if now >= machine.expires_at {
        return Err(refuse(EnrollmentError::MachineExpired));
    }
    if !allowed.has(&machine.owner_uid) {
        return Err(refuse(EnrollmentError::OwnerNotAllowed));
    }
    Ok(())
}

/// A renewal does not bring back the credential that the last one replaced.
fn ensure_new_hash(machine: &Machine, hash: &str) -> Result<(), DomainError> {
    let replaced = machine.previous_credential_hash.as_deref();
    if replaced.is_some_and(|previous| verify_hash_ct(previous, hash)) {
        return Err(DomainError::InvalidInput(
            "a renewal needs a new credential".into(),
        ));
    }
    Ok(())
}

fn ensure_renewable(machine: &Machine, now: DateTime<Utc>) -> Result<(), DomainError> {
    if now > machine.expires_at + Duration::days(RENEWAL_GRACE_DAYS) {
        return Err(refuse(EnrollmentError::RenewalTooLate));
    }
    Ok(())
}

/// What a request for a connection sends.
#[derive(Debug, Clone)]
pub struct NewMachineRequest {
    pub machine_id: String,
    /// Cleaned.
    pub machine_name: String,
    pub credential_hash: String,
    /// The hash of the old credential, for a renewal.
    pub old_hash: Option<String>,
}

impl NewMachineRequest {
    /// Whether `stored` is this request, sent before.
    pub fn repeats(&self, stored: &MachineRequest) -> bool {
        stored.machine_id == self.machine_id && stored.renews == self.old_hash
    }

    /// The checks against the machine of this id, if there is one.
    pub fn check_machine(
        &self,
        machine: Option<&Machine>,
        now: DateTime<Utc>,
        allowed: &Allowlist,
    ) -> Result<(), DomainError> {
        match (machine, &self.old_hash) {
            (None, None) => Ok(()),
            (None, Some(_)) => Err(DomainError::Unauthorized(
                "unknown machine credential".into(),
            )),
            (Some(_), None) => Err(refuse(EnrollmentError::MachineExists)),
            (Some(machine), Some(old)) => {
                ensure_new_hash(machine, &self.credential_hash)?;
                match check_credential(machine, old, Access::Renew, now, allowed) {
                    Err(DomainError::Unauthorized(_)) => {
                        Err(refuse(EnrollmentError::MachineExists))
                    }
                    checked => checked,
                }
            }
        }
    }

    pub fn request(&self, user_code: String, now: DateTime<Utc>) -> MachineRequest {
        MachineRequest {
            credential_hash: self.credential_hash.clone(),
            machine_id: self.machine_id.clone(),
            machine_name: self.machine_name.clone(),
            user_code,
            renews: self.old_hash.clone(),
            created_at: now,
            expires_at: now + Duration::seconds(REQUEST_LIFETIME_SECS),
            decision: None,
        }
    }
}

/// A new short code, from the random generator of the operating system.
pub fn new_user_code() -> String {
    let alphabet = USER_CODE_ALPHABET.as_bytes();
    // Bytes from here would make some characters more likely.
    let limit = 256 - 256 % alphabet.len();
    let mut code = String::with_capacity(8);
    while code.len() < 8 {
        let random = Uuid::new_v4().into_bytes();
        for (at, byte) in random.into_iter().enumerate() {
            // Bytes 6 and 8 of a UUID are not all random.
            if at != 6 && at != 8 && usize::from(byte) < limit && code.len() < 8 {
                code.push(char::from(alphabet[usize::from(byte) % alphabet.len()]));
            }
        }
    }
    code
}

/// What a person sends to approve or deny.
#[derive(Debug, Clone, Default)]
pub struct Verdict {
    pub approve: bool,
    pub uid: String,
    pub name: String,
    pub days: Option<u32>,
    pub max_agents: Option<u32>,
    pub project_ids: Vec<String>,
    pub projects_version: Option<u64>,
}

fn sorted(ids: &[String]) -> Vec<String> {
    let set: BTreeSet<&String> = ids.iter().collect();
    set.into_iter().cloned().collect()
}

/// The list of a person: without double entries, at least one, at most 50.
pub fn machine_projects(ids: &[String]) -> Result<Vec<String>, DomainError> {
    let ids = sorted(ids);
    if ids.is_empty() {
        return Err(refuse(EnrollmentError::ProjectRequired));
    }
    if ids.len() > MAX_MACHINE_PROJECTS {
        return Err(too_many_projects());
    }
    if let Some(id) = ids.iter().find(|id| !can_be_document_id(id)) {
        return Err(DomainError::NotFound(format!("project {id}")));
    }
    Ok(ids)
}

fn too_many_projects() -> DomainError {
    DomainError::InvalidInput(format!(
        "a machine has at most {MAX_MACHINE_PROJECTS} projects"
    ))
}

impl Verdict {
    /// The decision as it is stored, with the defaults and the bounds.
    pub fn decision(&self, at: DateTime<Utc>) -> Result<Decision, DomainError> {
        let (days, max_agents, project_ids) = if self.approve {
            let days = self.days.unwrap_or(DEFAULT_APPROVAL_DAYS);
            let max_agents = self.max_agents.unwrap_or(DEFAULT_MACHINE_AGENTS);
            if !(1..=MAX_APPROVAL_DAYS).contains(&days) {
                return Err(DomainError::InvalidInput(format!(
                    "days must be 1 to {MAX_APPROVAL_DAYS}"
                )));
            }
            if !(1..=MAX_MACHINE_AGENTS).contains(&max_agents) {
                return Err(DomainError::InvalidInput(format!(
                    "max_agents must be 1 to {MAX_MACHINE_AGENTS}"
                )));
            }
            (days, max_agents, machine_projects(&self.project_ids)?)
        } else {
            (0, 0, Vec::new())
        };
        Ok(Decision {
            approve: self.approve,
            by: self.uid.clone(),
            by_name: self.name.clone(),
            at,
            days,
            max_agents,
            project_ids,
        })
    }
}

/// Whether `again` is the decision that was made: the same owner, the same
/// answer and the same values.
pub fn same_decision(made: &Decision, again: &Decision) -> bool {
    made.by == again.by
        && made.approve == again.approve
        && made.days == again.days
        && made.max_agents == again.max_agents
        && made.project_ids == again.project_ids
}

/// The projects in `ids` that are not in `present`: those must exist and be
/// active. `default` exists before its document does.
pub fn added_projects(present: &[String], ids: &[String]) -> Vec<String> {
    ids.iter()
        .filter(|id| !present.contains(id))
        .cloned()
        .collect()
}

pub fn ensure_selectable(id: &str, project: Option<&Project>) -> Result<(), DomainError> {
    match project {
        Some(project) if project.status == ProjectStatus::Archived => Err(
            DomainError::ProjectArchived("this project is archived".into()),
        ),
        None if id != crate::project::DEFAULT_PROJECT_ID => {
            Err(DomainError::NotFound(format!("project {id}")))
        }
        _ => Ok(()),
    }
}

/// What an approval writes to the machine.
#[derive(Debug, Clone)]
pub enum MachineWrite {
    None,
    New(Machine),
    /// The fields of [`RENEWAL_FIELDS`].
    Renewed(Machine),
}

/// The checks of a decision that need no project, in their order. Gives the
/// decision that was made before, if this is a repeat.
pub fn check_open(
    request: &MachineRequest,
    verdict: &Verdict,
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    if let Some(made) = &request.decision {
        let same = verdict
            .decision(made.at)
            .is_ok_and(|again| same_decision(made, &again));
        return if same {
            Ok(true)
        } else {
            Err(refuse(EnrollmentError::CodeUsed))
        };
    }
    if now >= request.expires_at {
        return Err(refuse(EnrollmentError::CodeExpired));
    }
    Ok(false)
}

/// Decides an open request. `machine` is the stored one of its id. The caller
/// has checked [`added_projects`] of the decision in the same transaction.
pub fn decide(
    request: &mut MachineRequest,
    machine: Option<&Machine>,
    verdict: &Verdict,
    now: DateTime<Utc>,
) -> Result<(MachineWrite, AuditEvent), DomainError> {
    let decision = verdict.decision(now)?;
    let event = |action| AuditEvent::new(action, &decision.by, &request.machine_id, now);
    if !decision.approve {
        let event = event(AuditAction::MachineDenied);
        request.decision = Some(decision);
        return Ok((MachineWrite::None, event));
    }
    let expires_at = now + Duration::days(i64::from(decision.days));
    let done = match (&request.renews, machine) {
        (None, None) => (
            MachineWrite::New(Machine {
                id: request.machine_id.clone(),
                name: request.machine_name.clone(),
                owner_uid: decision.by.clone(),
                credential_hash: request.credential_hash.clone(),
                previous_credential_hash: None,
                renewed_at: None,
                approved_at: now,
                expires_at,
                max_agents: decision.max_agents,
                places_used: 0,
                project_ids: decision.project_ids.clone(),
                projects_version: 1,
                last_registration_at: None,
                revoked_at: None,
                agents_disabled: false,
                agents_total: 0,
                today: None,
            }),
            event(AuditAction::MachineApproved),
        ),
        (Some(old), Some(machine)) => {
            if machine.owner_uid != decision.by {
                return Err(refuse(EnrollmentError::NotMachineOwner));
            }
            if machine.revoked_at.is_some() {
                return Err(refuse(EnrollmentError::RevokedMachine));
            }
            if !verify_hash_ct(&machine.credential_hash, old) {
                return Err(refuse(EnrollmentError::MachineExists));
            }
            ensure_renewable(machine, now)?;
            ensure_new_hash(machine, &request.credential_hash)?;
            let version = verdict.projects_version.ok_or_else(|| {
                DomainError::InvalidInput("a renewal needs projects_version".into())
            })?;
            let mut renewed = machine.clone();
            change_list(&mut renewed, &decision.project_ids, version)?;
            renewed.previous_credential_hash = Some(old.clone());
            renewed.credential_hash.clone_from(&request.credential_hash);
            renewed.renewed_at = Some(now);
            renewed.expires_at = expires_at;
            renewed.max_agents = decision.max_agents;
            let mut renewal = event(AuditAction::MachineRenewed);
            renewal.added = added_projects(&machine.project_ids, &renewed.project_ids);
            renewal.removed = added_projects(&renewed.project_ids, &machine.project_ids);
            (MachineWrite::Renewed(renewed), renewal)
        }
        (None, Some(_)) => return Err(refuse(EnrollmentError::MachineExists)),
        // Machines are never deleted.
        (Some(_), None) => return Err(refuse(EnrollmentError::MachineExists)),
    };
    request.decision = Some(decision);
    Ok(done)
}

/// Sets the list of `machine` to `ids`, which has no double entries. `false`
/// if it is the present one, whatever `version` says: a repeat.
fn change_list(machine: &mut Machine, ids: &[String], version: u64) -> Result<bool, DomainError> {
    if sorted(&machine.project_ids) == ids {
        return Ok(false);
    }
    if version != machine.projects_version {
        return Err(refuse(EnrollmentError::ProjectsChanged {
            project_ids: machine.project_ids.clone(),
            projects_version: machine.projects_version,
        }));
    }
    machine.project_ids = ids.to_vec();
    machine.projects_version += 1;
    Ok(true)
}

/// Checks that `uid` may set the projects of `machine`.
pub fn ensure_may_change(machine: &Machine, uid: &str) -> Result<(), DomainError> {
    if machine.owner_uid != uid {
        return Err(refuse(EnrollmentError::NotMachineOwner));
    }
    if machine.revoked_at.is_some() {
        return Err(refuse(EnrollmentError::RevokedMachine));
    }
    Ok(())
}

/// The change of the projects by the owner. `ids` comes from
/// [`machine_projects`]. `None` if nothing changes.
pub fn change_projects(
    machine: &mut Machine,
    uid: &str,
    ids: &[String],
    version: u64,
    now: DateTime<Utc>,
) -> Result<Option<AuditEvent>, DomainError> {
    ensure_may_change(machine, uid)?;
    let before = machine.project_ids.clone();
    if !change_list(machine, ids, version)? {
        return Ok(None);
    }
    let mut event = AuditEvent::new(AuditAction::MachineProjectsChanged, uid, &machine.id, now);
    event.added = added_projects(&before, ids);
    event.removed = added_projects(ids, &before);
    Ok(Some(event))
}

/// Adds a new project to a machine that the person named when creating it.
pub fn add_project(
    machine: Option<Machine>,
    uid: &str,
    project_id: &str,
    now: DateTime<Utc>,
) -> Result<(Machine, AuditEvent), DomainError> {
    // A machine that does not exist is nobody's.
    let mut machine = machine.ok_or_else(|| refuse(EnrollmentError::NotMachineOwner))?;
    ensure_may_change(&machine, uid)?;
    if machine.project_ids.len() >= MAX_MACHINE_PROJECTS {
        return Err(too_many_projects());
    }
    machine.project_ids.push(project_id.to_owned());
    machine.project_ids.sort();
    machine.projects_version += 1;
    let mut event = AuditEvent::new(AuditAction::MachineProjectsChanged, uid, &machine.id, now);
    event.added = vec![project_id.to_owned()];
    Ok((machine, event))
}

/// The start of the window of `now` and the seconds until the next one.
pub fn limit_window(now: DateTime<Utc>) -> (i64, u64) {
    let into = now.timestamp().rem_euclid(LIMIT_WINDOW_SECS);
    (
        now.timestamp() - into,
        u64::try_from(LIMIT_WINDOW_SECS - into).unwrap_or(1),
    )
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn at(second: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000 + second, 0).unwrap()
    }

    fn everybody() -> Allowlist {
        Allowlist {
            uids: Vec::new(),
            everybody: true,
        }
    }

    fn machine() -> Machine {
        Machine {
            id: "m".into(),
            name: "Mini".into(),
            owner_uid: "alex".into(),
            credential_hash: "new".into(),
            previous_credential_hash: Some("old".into()),
            renewed_at: Some(at(0)),
            approved_at: at(0),
            expires_at: at(100),
            max_agents: 1,
            places_used: 0,
            project_ids: vec!["default".into()],
            projects_version: 1,
            last_registration_at: None,
            revoked_at: None,
            agents_disabled: false,
            agents_total: 0,
            today: None,
        }
    }

    fn code(outcome: Result<(), DomainError>) -> &'static str {
        outcome.map_or_else(|err| err.error_code(), |()| "OK")
    }

    #[test]
    fn a_replaced_credential_can_do_nothing_and_is_told_so() {
        for access in [Access::Use, Access::Renew, Access::Read, Access::TakeAway] {
            let checked = |hash| check_credential(&machine(), hash, access, at(1), &everybody());
            assert_eq!(code(checked("old")), "CREDENTIAL_REPLACED", "{access:?}");
            assert_eq!(code(checked("other")), "UNAUTHORIZED", "{access:?}");
            assert_eq!(code(checked("new")), "OK", "{access:?}");
        }
    }

    #[test]
    fn only_what_takes_access_away_needs_just_the_hash() {
        let nobody = Allowlist::default();
        let check = |machine: &Machine, access, now, allowed: &Allowlist| {
            code(check_credential(machine, "new", access, now, allowed))
        };
        let good = machine();
        assert_eq!(check(&good, Access::Use, at(99), &everybody()), "OK");
        assert_eq!(
            check(&good, Access::Use, at(100), &everybody()),
            "MACHINE_EXPIRED"
        );
        assert_eq!(
            check(&good, Access::Use, at(99), &nobody),
            "OWNER_NOT_ALLOWED"
        );
        assert_eq!(check(&good, Access::Read, at(100), &nobody), "OK");
        assert_eq!(check(&good, Access::TakeAway, at(100), &nobody), "OK");
        let revoked = Machine {
            revoked_at: Some(at(0)),
            ..machine()
        };
        for access in [Access::Use, Access::Renew, Access::Read] {
            assert_eq!(check(&revoked, access, at(200), &nobody), "MACHINE_REVOKED");
        }
        assert_eq!(check(&revoked, Access::TakeAway, at(1), &nobody), "OK");
        let grace = RENEWAL_GRACE_DAYS * 86_400;
        assert_eq!(
            check(&good, Access::Renew, at(100 + grace), &everybody()),
            "OK"
        );
        assert_eq!(
            check(&good, Access::Renew, at(101 + grace), &everybody()),
            "RENEWAL_TOO_LATE"
        );
    }

    #[test]
    fn codes_have_8_characters_of_the_alphabet() {
        let codes: BTreeSet<String> = (0..2000).map(|_| new_user_code()).collect();
        assert_eq!(codes.len(), 2000);
        let mut seen = BTreeSet::new();
        for code in &codes {
            assert_eq!(code.len(), 8);
            seen.extend(code.chars());
        }
        assert_eq!(seen, USER_CODE_ALPHABET.chars().collect());
    }

    #[test]
    fn a_window_ends_every_10_minutes() {
        let (start, left) = limit_window(at(1));
        assert_eq!(start % 600, 0);
        assert_eq!(left, 599);
        assert_eq!(limit_window(at(600)), (start + 600, 600));
    }

    #[test]
    fn a_renewal_cannot_take_the_replaced_hash() {
        let new = NewMachineRequest {
            machine_id: "m".into(),
            machine_name: "Mini".into(),
            credential_hash: "old".into(),
            old_hash: Some("new".into()),
        };
        let asked = new.check_machine(Some(&machine()), at(1), &everybody());
        assert_eq!(code(asked), "INVALID_INPUT");
        let mut request = new.request("BBBBBBBB".into(), at(1));
        let verdict = Verdict {
            approve: true,
            uid: "alex".into(),
            project_ids: vec!["default".into()],
            projects_version: Some(1),
            ..Verdict::default()
        };
        let decided = decide(&mut request, Some(&machine()), &verdict, at(2));
        assert_eq!(code(decided.map(drop)), "INVALID_INPUT");
        assert!(request.decision.is_none());
    }
}
