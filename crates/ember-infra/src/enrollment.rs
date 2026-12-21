//! Storage of machine requests, machines and their events
//! (`docs/design/agent-enrollment.md`, sections 3, 5.4 and 14.1). Each method
//! is one transaction or one read. The rules are in `ember-domain`.

use std::collections::BTreeSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ember_domain::enrollment::{
    Allowlist, AuditEvent, Limit, Machine, MachineRequest, NewMachineRequest, RENEWALS_PER_MACHINE,
    REQUESTS_PER_HUB, REQUESTS_PER_SOURCE, RequestState, Verdict, limit_window,
};
use ember_domain::{
    AgentProfile, AgentStatus, DomainError, EnrollmentError, RegisterRequest, Registered,
    hash_api_key,
};

/// Where a transaction takes the time from, after it has read.
pub type TimeSource = dyn Fn() -> DateTime<Utc> + Send + Sync;

/// What a decision left.
#[derive(Debug, Clone)]
pub struct Decided {
    pub request: MachineRequest,
    /// `false` for a repeat of the same decision.
    pub newly: bool,
}

/// The active agents that `uid` created.
pub(crate) fn active_of<'a>(
    agents: impl IntoIterator<Item = &'a AgentProfile>,
    uid: &str,
) -> usize {
    agents
        .into_iter()
        .filter(|agent| {
            agent.status == AgentStatus::Active && agent.created_by.as_deref() == Some(uid)
        })
        .count()
}

/// One counted limit of a request.
#[derive(Debug)]
pub(crate) struct Counter {
    pub(crate) scope: Limit,
    pub(crate) key: String,
    pub(crate) max: u32,
}

/// The id of the document that counts one limit in the present window. It is a
/// hash, so that no address or user is in it, and the log masks it.
fn counter(scope: Limit, subject: &str, window: i64, max: u32) -> Counter {
    let key = hash_api_key(&format!("{scope:?}|{window}|{subject}"));
    Counter { scope, key, max }
}

/// What a request counts for, in the order of the checks (section 3.3). A
/// renewal counts for its machine only.
pub(crate) fn request_counters(
    new: &NewMachineRequest,
    source: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<Counter> {
    let (window, _) = limit_window(now);
    if new.old_hash.is_some() {
        let machine = &new.machine_id;
        return vec![counter(
            Limit::Machine,
            machine,
            window,
            RENEWALS_PER_MACHINE,
        )];
    }
    source
        .map(|source| counter(Limit::Source, source, window, REQUESTS_PER_SOURCE))
        .into_iter()
        .chain([counter(Limit::Hub, "", window, REQUESTS_PER_HUB)])
        .collect()
}

pub(crate) fn wrong_codes(uid: &str, now: DateTime<Utc>) -> Counter {
    let (window, _) = limit_window(now);
    let max = ember_domain::enrollment::WRONG_CODES_PER_USER;
    counter(Limit::WrongCodes, uid, window, max)
}

pub(crate) fn rate_limited(scope: Limit, now: DateTime<Utc>) -> DomainError {
    let (_, retry_after) = limit_window(now);
    EnrollmentError::RateLimited { scope, retry_after }.into()
}

/// The request of a code that a person can still decide or look at.
pub(crate) fn open_request(
    request: MachineRequest,
    now: DateTime<Utc>,
) -> Result<MachineRequest, DomainError> {
    match request.state(now) {
        RequestState::Pending => Ok(request),
        RequestState::Expired => Err(EnrollmentError::CodeExpired.into()),
        RequestState::Approved | RequestState::Denied => Err(EnrollmentError::CodeUsed.into()),
    }
}

pub(crate) fn unknown_credential() -> DomainError {
    DomainError::Unauthorized("unknown machine credential".into())
}

pub(crate) fn code_not_found() -> DomainError {
    EnrollmentError::CodeNotFound.into()
}

pub(crate) fn request_conflict() -> DomainError {
    DomainError::Conflict("another request has this credential".into())
}

pub(crate) fn no_free_code() -> DomainError {
    DomainError::Busy("no free code; try again".into())
}

/// The machine ids of a request, without their order and double entries.
pub(crate) fn machine_set(ids: &[String]) -> Vec<String> {
    let set: BTreeSet<&String> = ids.iter().collect();
    set.into_iter().cloned().collect()
}

#[async_trait]
pub trait EnrollmentStore: Send + Sync {
    /// Stores a request with its code and counts it, or gives the stored one
    /// and `false` for a repeat. `source` is the address of the caller, if it
    /// is known.
    async fn create_machine_request(
        &self,
        new: &NewMachineRequest,
        source: Option<&str>,
        allowed: &Allowlist,
        now: DateTime<Utc>,
    ) -> Result<(MachineRequest, bool), DomainError>;

    /// The request of a credential hash, also one that has ended.
    async fn machine_request(
        &self,
        credential_hash: &str,
    ) -> Result<Option<MachineRequest>, DomainError>;

    /// The open request of a code. A code that finds nothing is counted for
    /// `uid`, and after too many of them nothing is looked up.
    async fn open_request_of_code(
        &self,
        code: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Result<MachineRequest, DomainError>;

    /// Approves or denies the request of a code, in one transaction with the
    /// machine, the projects and the event. Counts codes as
    /// [`Self::open_request_of_code`].
    async fn decide_machine_request(
        &self,
        code: &str,
        verdict: &Verdict,
        time: &TimeSource,
    ) -> Result<Decided, DomainError>;

    async fn machine(&self, id: &str) -> Result<Option<Machine>, DomainError>;

    /// The active agents that `uid` created.
    async fn active_agents_of(&self, uid: &str) -> Result<usize, DomainError>;

    async fn list_machines(&self) -> Result<Vec<Machine>, DomainError>;

    /// Sets the projects of a machine. `ids` comes from
    /// [`ember_domain::enrollment::machine_projects`].
    async fn change_machine_projects(
        &self,
        id: &str,
        uid: &str,
        ids: &[String],
        version: u64,
        now: DateTime<Utc>,
    ) -> Result<Machine, DomainError>;

    /// Registers an agent for the machine `machine_id` with the credential of
    /// `credential_hash`: checks the credential, decides with
    /// [`ember_domain::register`] and writes, in one transaction.
    async fn register_agent(
        &self,
        machine_id: &str,
        credential_hash: &str,
        request: &RegisterRequest,
        allowed: &Allowlist,
        time: &TimeSource,
    ) -> Result<Registered, DomainError>;

    /// The last 50 events of a machine, newest first.
    async fn machine_events(&self, machine_id: &str) -> Result<Vec<AuditEvent>, DomainError>;
}
