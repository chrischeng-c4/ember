//! The API of machine requests and machines
//! (`docs/design/agent-enrollment.md`, sections 3, 5.4 and 13).
//!
//! Two endpoints need no sign-in, so nothing here echoes a body or puts a code,
//! a credential or a hash into an error or a log.

use std::collections::{HashMap, HashSet};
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
    NewMachineRequest, POLL_INTERVAL_SECS, RENEWALS_PER_MACHINE, REQUESTS_PER_SOURCE, RequestState,
    STATUS_PER_SOURCE_MINUTE, Verdict, check_credential, limit_window, machine_projects,
};
use ember_domain::{
    AgentProfile, ClientIpFromRight, DEFAULT_PROJECT_ID, DomainError, Enrollment, EnrollmentError,
    HandMadeAgents, ProjectSummary, RegisterRequest, can_be_document_id, clean_name, hash_api_key,
    machine_credential_id, normalize_user_code, show_user_code,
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

/// The most requests for a connection that one queue of an instance holds, with
/// the one that runs.
const QUEUE_LENGTH: u32 = 32;

/// The most registrations of one machine that an instance holds, with the one
/// that runs. A machine can have 100 places, so with more than 64 registrations
/// of one at once the rest get `429` first and are sent again.
const REGISTRATION_QUEUE: u32 = 64;

/// What this instance remembers of the public endpoints. It saves reads; the
/// limits themselves are counted in the store, but for those of the status and
/// of refused credentials.
///
/// It also makes the requests for a connection of this instance take turns, so
/// that their transactions do not abort each other until they give up: one new
/// request and one renewal run at a time. Only a renewal with a good credential
/// waits for one.
#[derive(Default)]
pub(crate) struct Memory {
    remembered: Mutex<Remembered>,
    new_requests: tokio::sync::Mutex<()>,
    renewals: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Remembered {
    /// Limits that the store said are full, until their window ends.
    full: HashMap<(Limit, String), DateTime<Utc>>,
    /// Credential hashes that got a status less than 5 seconds ago.
    answered: Table<()>,
    /// Status requests of a source in one minute.
    sources: Table<u32>,
    /// Credentials refused less than 5 seconds ago, for a renewal and for
    /// `GET /machine` apart.
    refused: Table<()>,
    /// Refused credentials of a source in one minute.
    refusals: Table<u32>,
    warned: Option<DateTime<Utc>>,
    /// New requests and renewals that run or wait.
    queued_new: u32,
    queued_renewals: u32,
    /// Requests that run or wait, by who asks: the source of a new request, the
    /// machine of a renewal. It has no more entries than the queues have places.
    in_flight: HashMap<String, u32>,
    /// Requests that this instance has stored in the present window, by who
    /// asked.
    stored: Table<u32>,
    /// Credential hashes of stored requests that were sent again less than 5
    /// seconds ago.
    repeated: Table<()>,
    /// Credential hashes of the requests that run or wait. It has no more
    /// entries than the queues have places.
    waiting: HashSet<String>,
    /// By machine id: the turn of its registrations, and how many run or wait.
    registrations: HashMap<String, (Arc<tokio::sync::Mutex<()>>, u32)>,
}

/// A place among the registrations of one machine.
struct Registering<'a> {
    memory: &'a Memory,
    machine_id: String,
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for Registering<'_> {
    fn drop(&mut self) {
        let mut memory = self.memory.lock();
        if let Some((_, count)) = memory.registrations.get_mut(&self.machine_id) {
            *count -= 1;
            if *count == 0 {
                memory.registrations.remove(&self.machine_id);
            }
        }
    }
}

/// A read that counts for its source until it turns out not to be refused.
/// Dropping it gives the count back.
struct Counted<'a> {
    memory: &'a Memory,
    /// Who it counts for, and the end of the minute it counts in.
    source: Option<(String, DateTime<Utc>)>,
}

impl Counted<'_> {
    /// The request was refused, or its answer is recorded elsewhere.
    fn keep(mut self) {
        self.source = None;
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        if let Some((source, minute)) = &self.source {
            self.memory.lock().release(source, *minute);
        }
    }
}

impl Remembered {
    /// Gives back a count of the minute that ends at `minute`. The count of a
    /// later minute is not its own.
    fn release(&mut self, source: &str, minute: DateTime<Utc>) {
        let entries = &mut self.refusals.entries;
        if let Some((until, count)) = entries.get_mut(source)
            && *until == minute
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                entries.remove(source);
            }
        }
    }
}

/// A place in a queue. Dropping it gives the place back.
struct Place<'a> {
    memory: &'a Memory,
    renewal: bool,
    asker: Option<String>,
    hash: Option<String>,
}

impl Place<'_> {
    /// A request is in a queue only once. Before the first one is stored there
    /// is nothing to answer the second one with.
    fn only(mut self, credential_hash: &str) -> Result<Self, DomainError> {
        if !self
            .memory
            .lock()
            .waiting
            .insert(credential_hash.to_owned())
        {
            return Err(limited(Limit::Status, poll_interval()));
        }
        self.hash = Some(credential_hash.to_owned());
        Ok(self)
    }

    /// Waits until the requests before this one in its queue are over.
    async fn turn(&self) -> tokio::sync::MutexGuard<'_, ()> {
        if self.renewal {
            self.memory.renewals.lock().await
        } else {
            self.memory.new_requests.lock().await
        }
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut memory = self.memory.lock();
        if self.renewal {
            memory.queued_renewals -= 1;
        } else {
            memory.queued_new -= 1;
        }
        if let Some(hash) = &self.hash {
            memory.waiting.remove(hash);
        }
        let Some(asker) = &self.asker else { return };
        if let Some(count) = memory.in_flight.get_mut(asker) {
            *count -= 1;
            if *count == 0 {
                memory.in_flight.remove(asker);
            }
        }
    }
}

/// Entries that end at a time. It never holds more than [`REMEMBERED`]. While
/// it is full of live entries it takes no new key, and the entries it has, and
/// so their limits, stay. What becomes of that request is up to the caller: a
/// status request and a new request for a connection are refused, a request
/// with a credential is read as one of an unknown source (section 3.3). Ended
/// entries are looked for at most once a second.
struct Table<V> {
    entries: HashMap<String, (DateTime<Utc>, V)>,
    swept: Option<DateTime<Utc>>,
}

impl<V> Default for Table<V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            swept: None,
        }
    }
}

impl<V: Default> Table<V> {
    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    /// The end of the entry of `key`, if it has not ended.
    fn until(&self, key: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let until = self.entries.get(key).map(|(until, _)| *until);
        until.filter(|until| now < *until)
    }

    /// The value of `key`, a new one that ends at `until` if it has none. None
    /// if there is no room for it.
    fn entry(&mut self, key: &str, now: DateTime<Utc>, until: DateTime<Utc>) -> Option<&mut V> {
        if !self.entries.contains_key(key) && self.entries.len() >= REMEMBERED {
            if self.swept.is_none_or(|at| now >= at + Duration::seconds(1)) {
                self.entries.retain(|_, (until, _)| now < *until);
                self.swept = Some(now);
            }
            if self.entries.len() >= REMEMBERED {
                return None;
            }
        }
        let entry = self
            .entries
            .entry(key.to_owned())
            .or_insert_with(|| (until, V::default()));
        if entry.0 <= now {
            *entry = (until, V::default());
        }
        Some(&mut entry.1)
    }
}

/// The end of the minute of `now`.
fn minute_end(now: DateTime<Utc>) -> DateTime<Utc> {
    now + Duration::seconds(60 - now.timestamp().rem_euclid(60))
}

/// Who a renewal of `machine_id` is from, for its places. No source address has
/// this form.
fn of_machine(machine_id: &str) -> String {
    format!("machine:{machine_id}")
}

fn poll_interval() -> Duration {
    Duration::seconds(i64::try_from(POLL_INTERVAL_SECS).unwrap_or(5))
}

/// Counts one more request of `source` in this minute, up to 120. False if the
/// table has no room for the source, which then is not counted.
fn count_source(
    sources: &mut Table<u32>,
    source: &str,
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let end = minute_end(now);
    match sources.entry(source, now, end) {
        Some(count) if *count < STATUS_PER_SOURCE_MINUTE => {
            *count += 1;
            Ok(true)
        }
        Some(_) => Err(limited(Limit::Status, end - now)),
        None => Ok(false),
    }
}

/// For a request that has to be counted: without room for its source it is
/// refused, so that filling the table takes no limit away.
fn count_or_refuse(
    sources: &mut Table<u32>,
    source: &str,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    if count_source(sources, source, now)? {
        Ok(())
    } else {
        Err(limited(Limit::Status, minute_end(now) - now))
    }
}

impl Memory {
    fn lock(&self) -> std::sync::MutexGuard<'_, Remembered> {
        self.remembered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Before a request for a connection goes on to the store. A source may
    /// have as many new requests here as it has left in its window, a machine as
    /// many renewals, and either one even then: the store answers a repeated
    /// request, and refuses a new one.
    fn enter(
        &self,
        renewal: bool,
        asker: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Place<'_>, DomainError> {
        let mut memory = self.lock();
        if let Some(asker) = asker {
            let (limit, scope) = if renewal {
                (RENEWALS_PER_MACHINE, Limit::Machine)
            } else {
                (REQUESTS_PER_SOURCE, Limit::Source)
            };
            let stored = memory
                .stored
                .until(asker, now)
                .and_then(|_| memory.stored.entries.get(asker))
                .map_or(0, |(_, count)| *count);
            let running = memory.in_flight.get(asker).copied().unwrap_or(0);
            if running >= limit.saturating_sub(stored).max(1) {
                return Err(limited(scope, poll_interval()));
            }
        }
        let queued = if renewal {
            &mut memory.queued_renewals
        } else {
            &mut memory.queued_new
        };
        if *queued >= QUEUE_LENGTH {
            return Err(limited(Limit::Hub, poll_interval()));
        }
        *queued += 1;
        if let Some(asker) = asker {
            *memory.in_flight.entry(asker.to_owned()).or_default() += 1;
        }
        Ok(Place {
            memory: self,
            renewal,
            asker: asker.map(str::to_owned),
            hash: None,
        })
    }

    /// Before a stored request is read for a repeat.
    fn check_repeated(&self, hash: &str, now: DateTime<Utc>) -> Result<(), DomainError> {
        match self.lock().repeated.until(hash, now) {
            Some(until) => Err(limited(Limit::Status, until - now)),
            None => Ok(()),
        }
    }

    /// One answer to a repeat for each credential in 5 seconds.
    fn count_repeated(&self, hash: &str, now: DateTime<Utc>) -> Result<(), DomainError> {
        let until = now + poll_interval();
        match self.lock().repeated.entry(hash, now, until) {
            Some(()) => Ok(()),
            None => Err(limited(Limit::Status, poll_interval())),
        }
    }

    /// Counts a request that was stored for `asker`.
    fn count_stored(&self, asker: &str, now: DateTime<Utc>) {
        let (_, left) = limit_window(now);
        let until = now + Duration::seconds(i64::try_from(left).unwrap_or(LIMIT_WINDOW_SECS));
        if let Some(count) = self.lock().stored.entry(asker, now, until) {
            *count += 1;
        }
    }

    fn check_full(&self, limit: Limit, key: &str, now: DateTime<Utc>) -> Result<(), DomainError> {
        let until = self.lock().full.get(&(limit, key.to_owned())).copied();
        match until {
            Some(until) if now < until => Err(limited(limit, until - now)),
            _ => Ok(()),
        }
    }

    /// Only saves reads: without room, the store goes on to refuse.
    fn remember_full(&self, limit: Limit, key: &str, now: DateTime<Utc>) {
        let (_, left) = limit_window(now);
        let until = now + Duration::seconds(i64::try_from(left).unwrap_or(LIMIT_WINDOW_SECS));
        let mut memory = self.lock();
        if memory.full.len() >= REMEMBERED {
            memory.full.retain(|_, until| now < *until);
        }
        if memory.full.len() < REMEMBERED {
            memory.full.insert((limit, key.to_owned()), until);
        }
    }

    /// One status for each credential in 5 seconds, and 120 in a minute for a
    /// known source (section 3.3). For each instance.
    fn ask_status(
        &self,
        credential_hash: &str,
        source: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let mut memory = self.lock();
        if let Some(until) = memory.answered.until(credential_hash, now) {
            return Err(limited(Limit::Status, until - now));
        }
        if let Some(source) = source {
            count_or_refuse(&mut memory.sources, source, now)?;
        }
        let until = now + poll_interval();
        match memory.answered.entry(credential_hash, now, until) {
            Some(()) => Ok(()),
            None => Err(limited(Limit::Status, poll_interval())),
        }
    }

    /// Before a credential is read on `GET /machine`, for a renewal or for a
    /// registration. The same two limits as the status, but only refused
    /// credentials count, so a client that is accepted has none. It takes a
    /// place of its source, which [`Self::answer_credential`] or dropping the
    /// guard gives back. Without room for the source it takes none, and the
    /// request goes on as one of an unknown source.
    fn admit_credential(
        &self,
        credential_hash: &str,
        source: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Counted<'_>, DomainError> {
        let mut memory = self.lock();
        if let Some(until) = memory.refused.until(credential_hash, now) {
            return Err(limited(Limit::Status, until - now));
        }
        let counted = match source {
            Some(source) => count_source(&mut memory.refusals, source, now)?.then_some(source),
            None => None,
        };
        Ok(self.counted(counted, now))
    }

    /// Keeps the count of a refused credential, and gives it back otherwise.
    fn answer_credential<T>(
        &self,
        credential_hash: &str,
        counted: Counted<'_>,
        outcome: &Result<T, DomainError>,
        now: DateTime<Utc>,
    ) {
        if let Err(refused) = outcome
            && refused.status_code() < 500
        {
            // Without room, the count of the source still holds.
            let until = now + poll_interval();
            self.lock().refused.entry(credential_hash, now, until);
            counted.keep();
        }
    }

    /// The guard of a count of `source`.
    fn counted(&self, source: Option<&str>, now: DateTime<Utc>) -> Counted<'_> {
        Counted {
            memory: self,
            source: source.map(|source| (source.to_owned(), minute_end(now))),
        }
    }

    /// Before a read for a request without a credential. It counts with the
    /// refused credentials of its source.
    fn admit_source(
        &self,
        source: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Counted<'_>, DomainError> {
        if let Some(source) = source {
            count_or_refuse(&mut self.lock().refusals, source, now)?;
        }
        Ok(self.counted(source, now))
    }

    /// Whether this credential was refused less than 5 seconds ago.
    fn check_refused(&self, key: &str, now: DateTime<Utc>) -> Result<(), DomainError> {
        match self.lock().refused.until(key, now) {
            Some(until) => Err(limited(Limit::Status, until - now)),
            None => Ok(()),
        }
    }

    /// A place in the queue of the registrations of a machine. Only a good
    /// credential of it gets here.
    fn registering(&self, machine_id: &str) -> Result<Registering<'_>, DomainError> {
        let mut memory = self.lock();
        let (turn, count) = memory
            .registrations
            .entry(machine_id.to_owned())
            .or_default();
        if *count >= REGISTRATION_QUEUE {
            return Err(limited(Limit::Machine, poll_interval()));
        }
        *count += 1;
        let turn = Arc::clone(turn);
        Ok(Registering {
            memory: self,
            machine_id: machine_id.to_owned(),
            turn,
        })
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

fn caller_source(state: &AppState, headers: &HeaderMap, now: DateTime<Utc>) -> Option<String> {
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
    state.rules.allowed.clone()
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

/// What needs no turn in a queue: a request that is stored already, and one
/// for a known machine id without a credential. The transaction checks both
/// again.
async fn before_the_queue(
    state: &AppState,
    new: &NewMachineRequest,
    now: DateTime<Utc>,
) -> Result<Option<MachineRequest>, DomainError> {
    let hash = &new.credential_hash;
    state.machines.check_repeated(hash, now)?;
    let stored = state.repo.machine_request(hash).await?;
    if let Some(stored) = stored.filter(|stored| !stored.deleted(now)) {
        state.machines.count_repeated(hash, now)?;
        return if new.repeats(&stored) {
            Ok(Some(stored))
        } else {
            Err(DomainError::Conflict(
                "another request has this credential".into(),
            ))
        };
    }
    if new.old_hash.is_none() && state.repo.machine(&new.machine_id).await?.is_some() {
        return Err(EnrollmentError::MachineExists.into());
    }
    Ok(None)
}

fn code_view(status: StatusCode, request: &MachineRequest) -> (StatusCode, Json<CodeView>) {
    let view = CodeView {
        user_code: show_user_code(&request.user_code),
        expires_at: request.expires_at,
        interval_secs: POLL_INTERVAL_SECS,
    };
    (status, Json(view))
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
        None => caller_source(&state, &headers, now),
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
    // Both limits are asked before anything is read.
    let renewal = match &old {
        Some(old) => {
            let caller = caller_source(&state, &headers, now);
            let key = format!("renew:{}", old.hash);
            let counted = state
                .machines
                .admit_credential(&key, caller.as_deref(), now)?;
            Some((key, counted))
        }
        None => None,
    };
    let unsigned = match &old {
        Some(_) => None,
        None => Some(state.machines.admit_source(source.as_deref(), now)?),
    };
    let found = before_the_queue(&state, &new, now).await;
    if let (Err(refused), Some(counted)) = (&found, unsigned)
        && refused.status_code() == 409
    {
        counted.keep();
    }
    if let Some(stored) = found? {
        return Ok(code_view(StatusCode::OK, &stored));
    }
    // A renewal waits for a turn only with a good credential. A refused one is
    // answered and counted here, a good one after the transaction.
    let renewal = match renewal {
        Some((key, counted)) => {
            let machine = state.repo.machine(&new.machine_id).await?;
            let checked = new.check_machine(machine.as_ref(), now, &allowlist(&state));
            let counted = if checked.is_err() {
                state
                    .machines
                    .answer_credential(&key, counted, &checked, now);
                None
            } else {
                Some(counted)
            };
            checked?;
            counted.map(|counted| (key, counted))
        }
        None => None,
    };
    let asker = match &old {
        Some(_) => Some(of_machine(&new.machine_id)),
        None => source.clone(),
    };
    let place = state
        .machines
        .enter(old.is_some(), asker.as_deref(), now)?
        .only(&new.credential_hash)?;
    let _turn = place.turn().await;
    // What was true before the wait may not be now.
    let now = (state.clock)();
    for &(limit, key) in &limits {
        state.machines.check_full(limit, key, now)?;
    }
    // A renewal with a credential that was just refused is not read again.
    if let Some((key, ..)) = &renewal {
        state.machines.check_refused(key, now)?;
    }
    let stored = state
        .repo
        .create_machine_request(&new, source.as_deref(), &allowlist(&state), now)
        .await;
    if let Some((key, counted)) = renewal {
        state
            .machines
            .answer_credential(&key, counted, &stored, now);
    }
    if let Err(DomainError::Enrollment(EnrollmentError::RateLimited { scope, .. })) = &stored {
        for &(limit, key) in limits.iter().filter(|(limit, _)| limit == scope) {
            state.machines.remember_full(limit, key, now);
        }
    }
    let (request, created) = stored?;
    if let (true, Some(asker)) = (created, &asker) {
        state.machines.count_stored(asker, now);
    }
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok(code_view(status, &request))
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
    let source = caller_source(&state, &headers, now);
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

/// The machine of `credential`, if that may have this `access`.
async fn read_machine(
    state: &AppState,
    credential: &Credential,
    access: Access,
    now: DateTime<Utc>,
) -> Result<Machine, DomainError> {
    let machine = state
        .repo
        .machine(&credential.machine_id)
        .await?
        .ok_or_else(unknown_credential)?;
    check_credential(&machine, &credential.hash, access, now, &allowlist(state))?;
    Ok(machine)
}

/// `GET /machine`: the own state of a machine, also an expired one.
pub async fn get_own_machine(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<OwnMachine>, ApiError> {
    let credential = credential(&headers)?;
    let now = (state.clock)();
    let source = caller_source(&state, &headers, now);
    let key = format!("read:{}", credential.hash);
    let counted = state
        .machines
        .admit_credential(&key, source.as_deref(), now)?;
    let read = read_machine(&state, &credential, Access::Read, now).await;
    state.machines.answer_credential(&key, counted, &read, now);
    let machine = read?;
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
    let owner_agents = state.repo.active_agents_of(user.uid()).await?;
    let machines = state.repo.list_machines().await?;
    Ok(Json(LookupView {
        renewal: renewal_of(&state, &request).await?,
        machine_name: request.machine_name,
        requested_at: request.created_at,
        expires_at: request.expires_at,
        owner_agents,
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
        // A renewal keeps the name of the machine, whatever the request says.
        let name = match request.renews {
            None => request.machine_name.clone(),
            Some(_) => state
                .repo
                .machine(&request.machine_id)
                .await
                .ok()
                .flatten()
                .map(|machine| machine.name)
                .unwrap_or_default(),
        };
        let event = PushEvent {
            title: title.to_owned(),
            body: name,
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
pub struct Places {
    used: u32,
    max: u32,
}

#[derive(Serialize)]
pub struct RegisteredView {
    agent: AgentProfile,
    key_version: u64,
    places: Places,
}

/// `POST /machine/agents`, with the machine credential: a new agent, a repeat,
/// or a new key for one (section 5).
pub async fn register_agent(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<RegisteredView>), ApiError> {
    let credential = credential(&headers)?;
    ensure_on(&state)?;
    let request: RegisterRequest = parsed(&body, "a registration")?;
    let request = request.checked()?;
    // The credential is checked before the request waits for anything, under
    // the limits of `GET /machine`. The transaction checks it again.
    let now = (state.clock)();
    let source = caller_source(&state, &headers, now);
    let key = format!("register:{}", credential.hash);
    let counted = state
        .machines
        .admit_credential(&key, source.as_deref(), now)?;
    let good = read_machine(&state, &credential, Access::Use, now).await;
    state.machines.answer_credential(&key, counted, &good, now);
    good?;
    let registering = state.machines.registering(&credential.machine_id)?;
    let _turn = registering.turn.lock().await;
    let clock = Arc::clone(&state.clock);
    let registered = state
        .repo
        .register_agent(
            &credential.machine_id,
            &credential.hash,
            &request,
            &allowlist(&state),
            &move || clock(),
        )
        .await?;
    let status = if registered.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(RegisteredView {
            agent: registered.agent,
            key_version: registered.key_version,
            places: Places {
                used: registered.places_used,
                max: registered.max_agents,
            },
        }),
    ))
}

#[derive(Serialize)]
pub struct MachineList {
    machines: Vec<MachineView>,
    enrollment: &'static str,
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
        hand_made_agents: match state.rules.hand_made {
            HandMadeAgents::On => "on",
            HandMadeAgents::Off => "off",
        },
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

    #[test]
    fn a_queue_takes_no_more_than_its_length() {
        let memory = Memory::default();
        let mut places: Vec<_> = (0..QUEUE_LENGTH)
            .map(|_| memory.enter(false, None, second(0)).unwrap())
            .collect();
        assert!(memory.enter(false, None, second(0)).is_err());
        assert!(memory.enter(false, Some("a"), second(0)).is_err());
        // The other queue has its own places.
        memory.enter(true, None, second(0)).unwrap();
        places.pop();
        memory.enter(false, None, second(0)).unwrap();
    }

    #[test]
    fn a_source_has_as_many_places_as_requests_left() {
        let memory = Memory::default();
        let enter = |at| memory.enter(false, Some("a"), second(at));
        memory.count_stored("a", second(0));
        memory.count_stored("a", second(0));
        let places: Vec<_> = (0..3).map(|_| enter(1).unwrap()).collect();
        assert!(enter(1).is_err());
        drop(places);
        assert!(memory.lock().in_flight.is_empty());
        for _ in 0..3 {
            memory.count_stored("a", second(2));
        }
        let repeated = enter(3).unwrap();
        assert!(enter(3).is_err());
        drop(repeated);
        // A new window.
        let places: Vec<_> = (0..5).map(|_| enter(LIMIT_WINDOW_SECS).unwrap()).collect();
        assert_eq!(places.len(), 5);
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

    /// A count belongs to the minute it was taken in, and is given back only
    /// to that minute.
    #[test]
    fn a_count_is_given_back_only_to_its_minute() {
        let memory = Memory::default();
        let at = |minute, second| {
            chrono::TimeZone::with_ymd_and_hms(&Utc, 2027, 1, 10, 12, minute, second).unwrap()
        };
        let count = || {
            let memory = memory.lock();
            memory.refusals.entries.get("a").map(|(_, count)| *count)
        };
        let admit = |hash, now| memory.admit_credential(hash, Some("a"), now).unwrap();

        let earlier = admit("one", at(0, 30));
        let refused = admit("two", at(1, 0));
        drop(earlier);
        assert_eq!(count(), Some(1), "that of the next minute stays");
        drop(refused);
        assert_eq!(count(), None, "in its minute it is given back");
    }
}

#[cfg(test)]
mod request_tests;
