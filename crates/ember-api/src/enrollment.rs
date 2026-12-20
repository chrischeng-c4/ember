//! The API of machine requests and machines
//! (`docs/design/agent-enrollment.md`, sections 3, 5.4 and 13).
//!
//! Two endpoints need no sign-in, so nothing here echoes a body or puts a code,
//! a credential or a hash into an error or a log.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ember_domain::enrollment::{
    Access, Allowlist, AuditEvent, LIMIT_WINDOW_SECS, Limit, Machine, MachineRequest,
    NewMachineRequest, POLL_INTERVAL_SECS, RequestState, STATUS_PER_SOURCE_MINUTE, Verdict,
    check_credential, limit_window, machine_projects,
};
use ember_domain::{
    AgentStatus, ClientIpFromRight, DEFAULT_PROJECT_ID, DomainError, Enrollment, EnrollmentError,
    ProjectSummary, can_be_document_id, clean_name, hash_api_key, machine_credential_id,
    normalize_user_code, show_user_code,
};
use ember_infra::PushEvent;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::HumanUser;
use crate::error::ApiError;
use crate::projects::general_without_document;
use crate::state::AppState;

/// The most entries that the memory of an instance keeps of one kind.
const REMEMBERED: usize = 10_000;

/// What this instance remembers of the public endpoints. It saves reads; the
/// limits themselves are counted in the store, but for the two of the status.
#[derive(Default)]
pub(crate) struct Memory(Mutex<Remembered>);

#[derive(Default)]
struct Remembered {
    /// Limits that the store said are full, until their window ends.
    full: HashMap<(Limit, String), DateTime<Utc>>,
    /// When a credential hash last got a status.
    answered: HashMap<String, DateTime<Utc>>,
    /// Status requests of a source in one minute.
    sources: HashMap<String, (i64, u32)>,
    warned: Option<DateTime<Utc>>,
}

impl Memory {
    fn lock(&self) -> std::sync::MutexGuard<'_, Remembered> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn check_full(&self, limit: Limit, key: &str, now: DateTime<Utc>) -> Result<(), DomainError> {
        let until = self.lock().full.get(&(limit, key.to_owned())).copied();
        match until {
            Some(until) if now < until => Err(limited(limit, until - now)),
            _ => Ok(()),
        }
    }

    fn remember_full(&self, limit: Limit, key: &str, now: DateTime<Utc>) {
        let (_, left) = limit_window(now);
        let until = now + Duration::seconds(i64::try_from(left).unwrap_or(LIMIT_WINDOW_SECS));
        let mut memory = self.lock();
        if memory.full.len() >= REMEMBERED {
            memory.full.clear();
        }
        memory.full.insert((limit, key.to_owned()), until);
    }

    /// One status for each credential in 5 seconds, and 120 in a minute for a
    /// known source (section 3.3). Best effort.
    fn ask_status(
        &self,
        credential_hash: &str,
        source: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let interval = Duration::seconds(i64::try_from(POLL_INTERVAL_SECS).unwrap_or(5));
        let mut memory = self.lock();
        if let Some(last) = memory.answered.get(credential_hash)
            && now < *last + interval
        {
            return Err(limited(Limit::Status, *last + interval - now));
        }
        if let Some(source) = source {
            let minute = now.timestamp().div_euclid(60);
            if memory.sources.len() >= REMEMBERED {
                memory.sources.retain(|_, (at, _)| *at == minute);
            }
            let (at, count) = memory.sources.entry(source.to_owned()).or_default();
            if *at != minute {
                (*at, *count) = (minute, 0);
            }
            if *count >= STATUS_PER_SOURCE_MINUTE {
                let left = 60 - now.timestamp().rem_euclid(60);
                return Err(limited(Limit::Status, Duration::seconds(left)));
            }
            *count += 1;
        }
        if memory.answered.len() >= REMEMBERED {
            memory.answered.retain(|_, last| now < *last + interval);
        }
        memory.answered.insert(credential_hash.to_owned(), now);
        Ok(())
    }

    /// At most one warning a minute.
    fn warn_unknown_source(&self, now: DateTime<Utc>) {
        let mut memory = self.lock();
        if memory
            .warned
            .is_some_and(|at| now < at + Duration::minutes(1))
        {
            return;
        }
        memory.warned = Some(now);
        tracing::warn!(
            "the address of a caller is unknown: X-Forwarded-For does not have the entry that \
             EMBER_CLIENT_IP_FROM_RIGHT names, so no limit per source applies"
        );
    }
}

fn limited(scope: Limit, left: Duration) -> DomainError {
    // Rounded up: a client that waits this long is answered.
    let retry_after = u64::try_from((left.num_milliseconds() + 999) / 1000).unwrap_or(0);
    EnrollmentError::RateLimited { scope, retry_after }.into()
}

/// The address of the caller from the entry that the setting names, counted
/// from the right. An IPv6 address stands for its /64.
fn source_of(headers: &HeaderMap, position: u32) -> Option<String> {
    // Split as bytes: a caller can send bytes that are not text, and those
    // must not change the entry that a proxy added.
    let entries: Vec<&[u8]> = headers
        .get_all("x-forwarded-for")
        .iter()
        .flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
        .collect();
    let at = entries.len().checked_sub(usize::try_from(position).ok()?)?;
    let entry = std::str::from_utf8(entries.get(at)?).ok()?.trim();
    let address = entry
        .parse::<IpAddr>()
        .or_else(|_| entry.parse::<SocketAddr>().map(|socket| socket.ip()))
        .ok()?;
    Some(match address.to_canonical() {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => {
            let [a, b, c, d, ..] = address.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
    })
}

fn source(state: &AppState, headers: &HeaderMap, now: DateTime<Utc>) -> Option<String> {
    let Some(ClientIpFromRight::Position(position)) = state.config.client_ip_from_right else {
        return None;
    };
    let source = source_of(headers, position);
    if source.is_none() {
        state.machines.warn_unknown_source(now);
    }
    source
}

/// A machine credential of the right form: its hash and its machine id.
struct Credential {
    hash: String,
    machine_id: String,
}

/// The credential of the request, if there is an `Authorization` header. One of
/// the wrong form is refused before anything is read.
fn optional_credential(headers: &HeaderMap) -> Result<Option<Credential>, DomainError> {
    let Some(value) = headers.get(AUTHORIZATION) else {
        return Ok(None);
    };
    let credential = value
        .to_str()
        .ok()
        .and_then(|value| value.trim().split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim())
        .and_then(|token| {
            machine_credential_id(token).map(|id| Credential {
                hash: hash_api_key(token),
                machine_id: id.simple().to_string(),
            })
        });
    credential.map(Some).ok_or_else(unknown_credential)
}

fn credential(headers: &HeaderMap) -> Result<Credential, DomainError> {
    optional_credential(headers)?.ok_or_else(unknown_credential)
}

fn unknown_credential() -> DomainError {
    DomainError::Unauthorized("unknown machine credential".into())
}

fn ensure_on(state: &AppState) -> Result<(), DomainError> {
    match state.config.enrollment {
        Enrollment::On => Ok(()),
        Enrollment::Paused => Err(EnrollmentError::Paused.into()),
        Enrollment::Off => Err(EnrollmentError::Disabled.into()),
    }
}

fn allowlist(state: &AppState) -> Allowlist {
    Allowlist {
        uids: state.config.allowed_uids.clone(),
        everybody: state.config.allowed_uids.is_empty()
            && state.config.firebase_auth_emulator_host.is_some(),
    }
}

/// The body, without a message that repeats a part of it.
fn parsed<T: DeserializeOwned>(body: &Bytes, form: &str) -> Result<T, DomainError> {
    serde_json::from_slice(body)
        .map_err(|_| DomainError::InvalidInput(format!("the body is not {form}")))
}

#[derive(Deserialize)]
struct ConnectBody {
    machine_name: String,
    machine_id: String,
    credential_hash: String,
}

#[derive(Serialize)]
pub struct CodeView {
    user_code: String,
    expires_at: DateTime<Utc>,
    interval_secs: u64,
}

fn new_request(body: &Bytes, old: Option<&Credential>) -> Result<NewMachineRequest, DomainError> {
    let body: ConnectBody = parsed(body, "{machine_name, machine_id, credential_hash}")?;
    let invalid = |what: &str| DomainError::InvalidInput(what.to_owned());
    let machine_id = Uuid::try_parse(&body.machine_id)
        .map_err(|_| invalid("machine_id must be a UUID"))?
        .simple()
        .to_string();
    let hash = body.credential_hash;
    if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(invalid("credential_hash must be 64 lower-case hex digits"));
    }
    if old.is_some_and(|old| old.hash == hash) {
        return Err(invalid("a renewal needs a new credential"));
    }
    Ok(NewMachineRequest {
        machine_id,
        machine_name: clean_name(&body.machine_name)?,
        credential_hash: hash,
        old_hash: old.map(|old| old.hash.clone()),
    })
}

/// `POST /machine-requests`: without a sign-in, or with the old credential.
pub async fn create_request(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<CodeView>), ApiError> {
    let old = optional_credential(&headers)?;
    ensure_on(&state)?;
    let now = (state.clock)();
    let new = new_request(&body, old.as_ref())?;
    let source = match old {
        Some(_) => None,
        None => source(&state, &headers, now),
    };
    // What each limit of this request is remembered by.
    let limits: Vec<(Limit, &str)> = match (&new.old_hash, &source) {
        (Some(_), _) => vec![(Limit::Machine, new.machine_id.as_str())],
        (None, source) => source
            .iter()
            .map(|source| (Limit::Source, source.as_str()))
            .chain([(Limit::Hub, "")])
            .collect(),
    };
    for &(limit, key) in &limits {
        state.machines.check_full(limit, key, now)?;
    }
    let stored = state
        .repo
        .create_machine_request(&new, source.as_deref(), &allowlist(&state), now)
        .await;
    if let Err(DomainError::Enrollment(EnrollmentError::RateLimited { scope, .. })) = &stored {
        for &(limit, key) in limits.iter().filter(|(limit, _)| limit == scope) {
            state.machines.remember_full(limit, key, now);
        }
    }
    let (request, created) = stored?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(CodeView {
            user_code: show_user_code(&request.user_code),
            expires_at: request.expires_at,
            interval_secs: POLL_INTERVAL_SECS,
        }),
    ))
}

/// What a machine sees of itself. Apart from this it can read nothing.
#[derive(Serialize)]
pub struct OwnMachine {
    id: String,
    name: String,
    approved_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    max_agents: u32,
    places_used: u32,
    projects: Vec<ProjectSummary>,
}

async fn own_machine(state: &AppState, machine: Machine) -> Result<OwnMachine, DomainError> {
    let mut projects = Vec::new();
    for id in &machine.project_ids {
        // Read anew, so that the status is the present one.
        let project = match state.repo.get_project(id).await? {
            Some(project) => Some(project),
            None => (id == DEFAULT_PROJECT_ID).then(general_without_document),
        };
        projects.extend(project.map(ProjectSummary::from));
    }
    Ok(OwnMachine {
        id: machine.id,
        name: machine.name,
        approved_at: machine.approved_at,
        expires_at: machine.expires_at,
        max_agents: machine.max_agents,
        places_used: machine.places_used,
        projects,
    })
}

#[derive(Serialize)]
pub struct StatusView {
    state: RequestState,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<OwnMachine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    approved_by_name: Option<String>,
}

/// `POST /machine-requests/status`, with the new credential. The short code
/// plays no part.
pub async fn request_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    _body: Bytes,
) -> Result<Json<StatusView>, ApiError> {
    let credential = credential(&headers)?;
    let now = (state.clock)();
    let source = source(&state, &headers, now);
    state
        .machines
        .ask_status(&credential.hash, source.as_deref(), now)?;
    let not_found = || DomainError::from(EnrollmentError::RequestNotFound);
    let request = state
        .repo
        .machine_request(&credential.hash)
        .await?
        .filter(|request| !request.deleted(now))
        .ok_or_else(not_found)?;
    let mut view = StatusView {
        state: request.state(now),
        machine: None,
        approved_by_name: None,
    };
    if view.state == RequestState::Approved {
        let machine = state
            .repo
            .machine(&request.machine_id)
            .await?
            .ok_or_else(not_found)?;
        // A replaced or revoked credential gets its error and no state.
        check_credential(
            &machine,
            &credential.hash,
            Access::Read,
            now,
            &allowlist(&state),
        )
        .map_err(|refused| match refused {
            DomainError::Unauthorized(_) => not_found(),
            other => other,
        })?;
        view.machine = Some(own_machine(&state, machine).await?);
        view.approved_by_name = request.decision.map(|decision| decision.by_name);
    }
    Ok(Json(view))
}

/// `GET /machine`: the own state of a machine, also an expired one.
pub async fn get_own_machine(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<OwnMachine>, ApiError> {
    let credential = credential(&headers)?;
    let machine = state
        .repo
        .machine(&credential.machine_id)
        .await?
        .ok_or_else(unknown_credential)?;
    check_credential(
        &machine,
        &credential.hash,
        Access::Read,
        (state.clock)(),
        &allowlist(&state),
    )?;
    Ok(Json(own_machine(&state, machine).await?))
}

/// A machine as people see it. It has no hash.
#[derive(Serialize)]
pub struct MachineView {
    id: String,
    name: String,
    owner_uid: String,
    approved_at: DateTime<Utc>,
    renewed_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
    max_agents: u32,
    places_used: u32,
    project_ids: Vec<String>,
    projects_version: u64,
    last_registration_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

impl From<Machine> for MachineView {
    fn from(machine: Machine) -> Self {
        Self {
            id: machine.id,
            name: machine.name,
            owner_uid: machine.owner_uid,
            approved_at: machine.approved_at,
            renewed_at: machine.renewed_at,
            expires_at: machine.expires_at,
            max_agents: machine.max_agents,
            places_used: machine.places_used,
            project_ids: machine.project_ids,
            projects_version: machine.projects_version,
            last_registration_at: machine.last_registration_at,
            revoked_at: machine.revoked_at,
        }
    }
}

#[derive(Deserialize)]
struct CodeBody {
    user_code: String,
}

#[derive(Serialize)]
pub struct RenewalView {
    machine_id: String,
    name: String,
    approved_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    last_registration_at: Option<DateTime<Utc>>,
    places_used: u32,
    max_agents: u32,
    project_ids: Vec<String>,
    projects_version: u64,
}

/// What the approval screen shows (section 3.2).
#[derive(Serialize)]
pub struct LookupView {
    machine_name: String,
    requested_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    /// Active agents and machines that the person already has.
    owner_agents: usize,
    owner_machines: usize,
    renewal: Option<RenewalView>,
}

fn code(typed: &str) -> Result<String, DomainError> {
    normalize_user_code(typed).ok_or_else(|| EnrollmentError::CodeNotFound.into())
}

async fn renewal_of(
    state: &AppState,
    request: &MachineRequest,
) -> Result<Option<RenewalView>, DomainError> {
    if request.renews.is_none() {
        return Ok(None);
    }
    let machine = state.repo.machine(&request.machine_id).await?;
    Ok(machine.map(|machine| RenewalView {
        machine_id: machine.id,
        name: machine.name,
        approved_at: machine.approved_at,
        expires_at: machine.expires_at,
        last_registration_at: machine.last_registration_at,
        places_used: machine.places_used,
        max_agents: machine.max_agents,
        project_ids: machine.project_ids,
        projects_version: machine.projects_version,
    }))
}

/// `POST /machine-requests/lookup`.
pub async fn lookup_request(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> Result<Json<LookupView>, ApiError> {
    ensure_on(&state)?;
    let body: CodeBody = parsed(&body, "{user_code}")?;
    let request = state
        .repo
        .open_request_of_code(&code(&body.user_code)?, user.uid(), (state.clock)())
        .await?;
    let agents = state.repo.list_agents().await?;
    let machines = state.repo.list_machines().await?;
    Ok(Json(LookupView {
        renewal: renewal_of(&state, &request).await?,
        machine_name: request.machine_name,
        requested_at: request.created_at,
        expires_at: request.expires_at,
        owner_agents: agents
            .iter()
            .filter(|agent| {
                agent.status == AgentStatus::Active
                    && agent.created_by.as_deref() == Some(user.uid())
            })
            .count(),
        owner_machines: machines
            .iter()
            .filter(|machine| machine.revoked_at.is_none() && machine.owner_uid == user.uid())
            .count(),
    }))
}

#[derive(Deserialize)]
struct DecideBody {
    user_code: String,
    approve: bool,
    #[serde(default)]
    days: Option<u32>,
    #[serde(default)]
    max_agents: Option<u32>,
    #[serde(default)]
    project_ids: Vec<String>,
    #[serde(default)]
    projects_version: Option<u64>,
}

#[derive(Serialize)]
pub struct DecidedView {
    state: RequestState,
    machine_id: String,
}

/// `POST /machine-requests/decide`.
pub async fn decide_request(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> Result<Json<DecidedView>, ApiError> {
    ensure_on(&state)?;
    let body: DecideBody = parsed(&body, "{user_code, approve, ...}")?;
    let verdict = Verdict {
        approve: body.approve,
        uid: user.uid().to_owned(),
        name: user.display_name(),
        days: body.days,
        max_agents: body.max_agents,
        project_ids: body.project_ids,
        projects_version: body.projects_version,
    };
    let clock = Arc::clone(&state.clock);
    let decided = state
        .repo
        .decide_machine_request(&code(&body.user_code)?, &verdict, clock.as_ref())
        .await?;
    let request = decided.request;
    let now = (state.clock)();
    if decided.newly && verdict.approve {
        let (title, event_type) = if request.renews.is_some() {
            ("Machine renewed", "machine_renewed")
        } else {
            ("Machine connected", "machine_approved")
        };
        let event = PushEvent {
            title: title.to_owned(),
            body: request.machine_name.clone(),
            thread_id: None,
            task_id: None,
            project_id: None,
            event_type: event_type.to_owned(),
        };
        state
            .notify_best_effort(std::slice::from_ref(&verdict.uid), event)
            .await;
    }
    Ok(Json(DecidedView {
        state: request.state(now),
        machine_id: request.machine_id,
    }))
}

#[derive(Serialize)]
pub struct MachineList {
    machines: Vec<MachineView>,
    enrollment: &'static str,
    /// Always `on` until the setting of E3 exists.
    hand_made_agents: &'static str,
}

/// `GET /machines`.
pub async fn list_machines(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
) -> Result<Json<MachineList>, ApiError> {
    let mut machines = state.repo.list_machines().await?;
    machines.sort_by(|a, b| (b.approved_at, &a.id).cmp(&(a.approved_at, &b.id)));
    Ok(Json(MachineList {
        machines: machines.into_iter().map(MachineView::from).collect(),
        enrollment: match state.config.enrollment {
            Enrollment::On => "on",
            Enrollment::Paused => "paused",
            Enrollment::Off => "off",
        },
        hand_made_agents: "on",
    }))
}

#[derive(Deserialize)]
struct ChangeBody {
    #[serde(default)]
    project_ids: Vec<String>,
    projects_version: u64,
}

fn machine_not_found(id: &str) -> DomainError {
    DomainError::NotFound(format!("machine {id}"))
}

/// `PATCH /machines/{id}`: the projects of a machine, by its owner.
pub async fn change_machine(
    user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<MachineView>, ApiError> {
    let body: ChangeBody = parsed(&body, "{project_ids, projects_version}")?;
    let ids = machine_projects(&body.project_ids)?;
    if !can_be_document_id(&id) {
        return Err(machine_not_found(&id).into());
    }
    let machine = state
        .repo
        .change_machine_projects(
            &id,
            user.uid(),
            &ids,
            body.projects_version,
            (state.clock)(),
        )
        .await?;
    Ok(Json(machine.into()))
}

/// `GET /machines/{id}/events`.
pub async fn machine_events(
    _user: HumanUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Vec<AuditEvent>>, ApiError> {
    let known = can_be_document_id(&id) && state.repo.machine(&id).await?.is_some();
    if !known {
        return Err(machine_not_found(&id).into());
    }
    Ok(Json(state.repo.machine_events(&id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forwarded(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append("x-forwarded-for", value.parse().unwrap());
        }
        headers
    }

    /// Bytes that are not text count only in the entry that is read.
    #[test]
    fn an_entry_that_is_not_text_leaves_the_others_as_they_are() {
        let of = |values: &[&[u8]], position| {
            let mut headers = HeaderMap::new();
            for value in values {
                let value = axum::http::HeaderValue::from_bytes(value).unwrap();
                headers.append("x-forwarded-for", value);
            }
            source_of(&headers, position)
        };
        let real = Some("2.2.2.2".to_owned());
        assert_eq!(of(&[b"\xff, 2.2.2.2"], 1), real);
        assert_eq!(of(&[b"\xff", b"2.2.2.2"], 1), real);
        assert_eq!(of(&[b"a\xc3\xa9,b, 2.2.2.2"], 1), real);
        assert_eq!(of(&[b"1.1.1.1, \xff"], 1), None);
        assert_eq!(of(&[b"2.2.2.2, \xff"], 2), real);
    }

    #[test]
    fn the_source_is_the_entry_at_the_position_from_the_right() {
        let of = |values: &[&str], position| source_of(&forwarded(values), position);
        assert_eq!(of(&["1.1.1.1, 2.2.2.2"], 1).as_deref(), Some("2.2.2.2"));
        assert_eq!(of(&["1.1.1.1", "2.2.2.2"], 2).as_deref(), Some("1.1.1.1"));
        assert_eq!(of(&["2.2.2.2:443"], 1).as_deref(), Some("2.2.2.2"));
        assert_eq!(of(&["::ffff:2.2.2.2"], 1).as_deref(), Some("2.2.2.2"));
        assert_eq!(
            of(&["2001:db8::1"], 1).as_deref(),
            Some("2001:db8:0:0::/64")
        );
        for (values, position) in [(&["1.1.1.1"][..], 2), (&[][..], 1), (&["unknown"][..], 1)] {
            assert_eq!(of(values, position), None, "{values:?}");
        }
    }

    fn second(at: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + at, 0).unwrap()
    }

    fn refused(outcome: Result<(), DomainError>) -> bool {
        outcome.is_err_and(|error| error.error_code() == "RATE_LIMITED")
    }

    /// A full table refuses what it does not know, so that filling it takes no
    /// limit away.
    #[test]
    fn a_full_table_of_credentials_keeps_every_limit() {
        let memory = Memory::default();
        for n in 0..REMEMBERED {
            memory.ask_status(&n.to_string(), None, second(0)).unwrap();
        }
        assert!(refused(memory.ask_status("new", None, second(1))));
        assert!(refused(memory.ask_status("0", None, second(1))));
        assert!(memory.lock().answered.len() <= REMEMBERED);
        memory.ask_status("new", None, second(5)).unwrap();
        assert!(memory.lock().answered.len() < REMEMBERED);
    }

    #[test]
    fn a_full_table_of_sources_keeps_every_limit() {
        // 1_800_000_000 is the start of a minute.
        let memory = Memory::default();
        for n in 0..REMEMBERED {
            let at = if n < REMEMBERED / 2 { 0 } else { 10 };
            memory
                .ask_status(&n.to_string(), Some(&n.to_string()), second(at))
                .unwrap();
        }
        let ask = |hash, source, at| memory.ask_status(hash, Some(source), second(at));
        assert!(refused(ask("a", "new", 20)));
        ask("b", "0", 20).unwrap();
        assert!(memory.lock().sources.len() <= REMEMBERED);
        ask("c", "new", 60).unwrap();
    }
}
