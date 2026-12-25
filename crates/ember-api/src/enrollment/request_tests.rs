//! Requests for a connection that are sent again (section 3.3). The order is
//! fixed by holding the turn of a queue, not by time.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ember_domain::enrollment::Verdict;
use ember_domain::{ClientIpFromRight, DEFAULT_PROJECT_ID, DomainError, Enrollment, hash_api_key};
use ember_infra::{
    AgentAuth, EmberInfra, EmberRuntimeConfig, EnrollmentStore, HumanAuth, InMemoryRepository,
    LocalArtifactStore, ProjectStore, RecordingNotifier,
};
use serde_json::json;
use uuid::Uuid;

use super::{
    CodeView, REMEMBERED, create_request, get_own_machine, minute_end, normalize_user_code,
    register_agent,
};
use crate::error::ApiError;
use crate::state::AppState;

struct Hub {
    state: Arc<AppState>,
    repo: InMemoryRepository,
    time: Arc<Mutex<DateTime<Utc>>>,
}

async fn hub(ip: ClientIpFromRight) -> Hub {
    let repo = InMemoryRepository::new();
    repo.ensure_default_project(Utc::now()).await.unwrap();
    repo.ensure_project_counter().await.unwrap();
    let data_dir = std::env::temp_dir().join(format!("ember-requests-{}", Uuid::new_v4()));
    let config = EmberRuntimeConfig {
        project_id: "demo-ember".into(),
        region: "asia-east1".into(),
        allowed_uids: vec!["demo-user-a".into()],
        artifact_bucket: None,
        local_data_dir: data_dir.clone(),
        config_path: None,
        app_check_project_number: None,
        app_check_site_key: None,
        firestore_emulator_host: None,
        firestore_database: "(default)".into(),
        firebase_auth_emulator_host: Some("127.0.0.1:9099".into()),
        port: 8080,
        firebase_api_key: String::new(),
        firebase_auth_domain: String::new(),
        firebase_storage_bucket: String::new(),
        firebase_messaging_sender_id: String::new(),
        firebase_app_id: String::new(),
        vapid_key: None,
        demo_users: Vec::new(),
        use_in_memory_repo: true,
        projects_enabled: true,
        enrollment: Enrollment::On,
        client_ip_from_right: Some(ip),
        hand_made_agents: None,
    };
    let client_config = config.client_config();
    let infra = EmberInfra {
        config,
        repo: Arc::new(repo.clone()),
        artifacts: Arc::new(LocalArtifactStore::new(&data_dir)),
        push: Arc::new(RecordingNotifier::new()),
        human_auth: HumanAuth::new("demo-ember", &["demo-user-a".to_owned()], true).expect("auth"),
        agent_auth: AgentAuth::new(),
        client_config,
    };
    let time = Arc::new(Mutex::new(
        Utc.with_ymd_and_hms(2027, 1, 10, 12, 0, 0).unwrap(),
    ));
    let clock = Arc::clone(&time);
    let state = AppState::from_infra(infra).with_clock(Arc::new(move || *clock.lock().unwrap()));
    Hub {
        state: Arc::new(state),
        repo,
        time,
    }
}

#[derive(Clone)]
struct Machine {
    id: String,
    secret: String,
}

impl Machine {
    fn new() -> Self {
        Self::of(Uuid::new_v4().simple().to_string())
    }

    /// A new credential of the machine `id`.
    fn of(id: String) -> Self {
        let tail = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        Self {
            secret: format!("emm_{id}_{tail}"),
            id,
        }
    }
}

type Answer = Result<(StatusCode, axum::Json<CodeView>), ApiError>;
type Sent = Pin<Box<dyn Future<Output = Answer> + Send>>;

impl Hub {
    fn send(&self, machine: &Machine, old: Option<&Machine>, forwarded: Option<&str>) -> Sent {
        let mut headers = HeaderMap::new();
        if let Some(old) = old {
            let value = format!("Bearer {}", old.secret);
            headers.insert("authorization", value.parse().unwrap());
        }
        if let Some(forwarded) = forwarded {
            headers.insert("x-forwarded-for", forwarded.parse().unwrap());
        }
        let body = json!({
            "machine_name": "Build Mini",
            "machine_id": machine.id,
            "credential_hash": hash_api_key(&machine.secret),
        });
        Box::pin(tokio::task::unconstrained(create_request(
            State(Arc::clone(&self.state)),
            headers,
            Bytes::from(body.to_string()),
        )))
    }

    fn pass(&self, time: Duration) {
        *self.time.lock().unwrap() += time;
    }

    async fn approve_renewal(&self, code: &str) {
        let verdict = Verdict {
            approve: true,
            uid: "demo-user-a".into(),
            name: "Alex".into(),
            days: None,
            max_agents: None,
            project_ids: vec![DEFAULT_PROJECT_ID.into()],
            projects_version: Some(1),
        };
        let now = *self.time.lock().unwrap();
        self.repo
            .decide_machine_request(code, &verdict, &move || now)
            .await
            .unwrap();
    }

    /// A machine that the owner approved.
    async fn connected(&self) -> Machine {
        let machine = Machine::new();
        let code = code_of(&self.send(&machine, None, None).await);
        let verdict = Verdict {
            approve: true,
            uid: "demo-user-a".into(),
            name: "Alex".into(),
            days: None,
            max_agents: None,
            project_ids: vec![DEFAULT_PROJECT_ID.into()],
            projects_version: None,
        };
        let now = *self.time.lock().unwrap();
        self.repo
            .decide_machine_request(&code, &verdict, &move || now)
            .await
            .unwrap();
        machine
    }
}

/// Runs `sent` as far as it goes without another one going on.
async fn now_or_never(sent: &mut Sent) -> Option<Answer> {
    tokio::select! {
        biased;
        answer = sent => Some(answer),
        () = std::future::ready(()) => None,
    }
}

#[track_caller]
fn status_of(answer: &Answer) -> u16 {
    match answer {
        Ok((status, _)) => status.as_u16(),
        Err(ApiError(refused)) => refused.status_code(),
    }
}

#[track_caller]
fn code_of(answer: &Answer) -> String {
    match answer {
        Ok((_, view)) => normalize_user_code(&view.user_code).unwrap(),
        Err(ApiError(refused)) => panic!("refused: {refused}"),
    }
}

fn error_code(answer: &Answer) -> String {
    match answer {
        Ok(_) => String::new(),
        Err(ApiError(refused)) => DomainError::error_code(refused).to_owned(),
    }
}

#[tokio::test]
async fn a_request_sent_again_is_answered_once_in_5_seconds() {
    let hub = hub(ClientIpFromRight::Off).await;
    let machine = Machine::new();
    let first = hub.send(&machine, None, None).await;
    assert_eq!(status_of(&first), 201);
    let again = hub.send(&machine, None, None).await;
    assert_eq!((status_of(&again), code_of(&again)), (200, code_of(&first)));
    hub.pass(Duration::seconds(4));
    let soon = hub.send(&machine, None, None).await;
    assert_eq!(
        (status_of(&soon), error_code(&soon).as_str()),
        (429, "RATE_LIMITED")
    );
    hub.pass(Duration::seconds(1));
    assert_eq!(status_of(&hub.send(&machine, None, None).await), 200);
}

/// Many times the length of a queue, while another request runs: none of them
/// waits, and a new request of somebody else still gets its turn.
#[tokio::test]
async fn requests_sent_again_leave_the_queue_to_new_ones() {
    let hub = hub(ClientIpFromRight::Off).await;
    let machine = Machine::new();
    let first = hub.send(&machine, None, None).await;
    assert_eq!(status_of(&first), 201);
    let running = hub.state.machines.new_requests.lock().await;
    let mut waiting = Vec::new();
    for n in 0..40 {
        let mut sent = hub.send(&machine, None, None);
        match now_or_never(&mut sent).await {
            Some(answer) if n == 0 => assert_eq!(code_of(&answer), code_of(&first)),
            Some(answer) => assert_eq!(status_of(&answer), 429),
            None => waiting.push(sent),
        }
    }
    let other = Machine::new();
    let mut new = hub.send(&other, None, None);
    let early = now_or_never(&mut new).await;
    assert!(early.is_none(), "a new request has to get a turn");
    assert!(
        waiting.is_empty(),
        "{} requests sent again wait",
        waiting.len()
    );
    drop(running);
    assert_eq!(status_of(&new.await), 201);
}

#[tokio::test]
async fn renewals_sent_again_leave_their_queue_to_others() {
    let hub = hub(ClientIpFromRight::Off).await;
    let old = hub.connected().await;
    let new = Machine::of(old.id.clone());
    assert_eq!(status_of(&hub.send(&new, Some(&old), None).await), 201);
    let running = hub.state.machines.renewals.lock().await;
    let mut sent = hub.send(&new, Some(&old), None);
    let answer = now_or_never(&mut sent).await.expect("no turn for it");
    assert_eq!(status_of(&answer), 200);
    drop(running);
}

/// Before the first one is stored there is nothing to read.
#[tokio::test]
async fn the_same_request_waits_in_a_queue_only_once() {
    let hub = hub(ClientIpFromRight::Off).await;
    let machine = Machine::new();
    let running = hub.state.machines.new_requests.lock().await;
    let mut first = hub.send(&machine, None, None);
    assert!(now_or_never(&mut first).await.is_none());
    let mut second = hub.send(&machine, None, None);
    let answer = now_or_never(&mut second).await.expect("it waits too");
    assert_eq!(status_of(&answer), 429);
    drop(running);
    assert_eq!(status_of(&first.await), 201);
    // Its place is free again.
    assert_eq!(status_of(&hub.send(&machine, None, None).await), 200);
}

#[tokio::test]
async fn a_known_machine_without_a_credential_takes_no_turn() {
    let hub = hub(ClientIpFromRight::Off).await;
    let known = hub.connected().await;
    let running = hub.state.machines.new_requests.lock().await;
    let mut sent = hub.send(&Machine::of(known.id.clone()), None, None);
    let answer = now_or_never(&mut sent).await.expect("no turn for it");
    assert_eq!(
        (status_of(&answer), error_code(&answer).as_str()),
        (409, "MACHINE_EXISTS")
    );
    // The request that was approved is still answered with its code.
    let mut again = hub.send(&known, None, None);
    let answer = now_or_never(&mut again).await.expect("no turn for it");
    assert_eq!(status_of(&answer), 200);
    drop(running);
}

#[tokio::test]
async fn a_created_request_counts_for_its_source_and_one_sent_again_does_not() {
    let hub = hub(ClientIpFromRight::Position(1)).await;
    let count = || {
        let memory = hub.state.machines.lock();
        memory
            .stored
            .entries
            .get("203.0.113.7")
            .map(|(_, count)| *count)
    };
    let from = Some("203.0.113.7");
    let machine = Machine::new();
    assert_eq!(status_of(&hub.send(&machine, None, from).await), 201);
    assert_eq!(count(), Some(1));
    assert_eq!(status_of(&hub.send(&machine, None, from).await), 200);
    assert_eq!(count(), Some(1));
    assert_eq!(status_of(&hub.send(&Machine::new(), None, from).await), 201);
    assert_eq!(count(), Some(2));
}

/// Section 3.3: a source that had its refusals gets no more reads.
#[tokio::test]
async fn refused_requests_count_for_their_source_before_the_read() {
    let hub = hub(ClientIpFromRight::Position(1)).await;
    let known = hub.connected().await;
    let bad = Some("203.0.113.9");
    for _ in 0..120 {
        let sent = hub.send(&Machine::of(known.id.clone()), None, bad).await;
        assert_eq!(status_of(&sent), 409);
    }
    let sent = hub.send(&Machine::of(known.id.clone()), None, bad).await;
    assert_eq!(status_of(&sent), 429);
    assert_eq!(status_of(&hub.send(&Machine::new(), None, bad).await), 429);

    // A renewal from there does not get to its queue, and one of the machine
    // from its own address does.
    let running = hub.state.machines.renewals.lock().await;
    let new = Machine::of(known.id.clone());
    let mut fake = hub.send(&new, Some(&Machine::of(known.id.clone())), bad);
    let answer = now_or_never(&mut fake).await.expect("no turn for it");
    assert_eq!(status_of(&answer), 429);
    let mut good = hub.send(&new, Some(&known), Some("203.0.113.10"));
    assert!(now_or_never(&mut good).await.is_none());
    drop(running);
    assert_eq!(status_of(&good.await), 201);
}

impl Hub {
    /// A new credential of `old` asked for with it.
    fn renew(&self, old: &Machine) -> Sent {
        self.send(&Machine::of(old.id.clone()), Some(old), None)
    }

    fn refusals_of(&self, source: &str) -> u32 {
        let memory = self.state.machines.lock();
        memory
            .refusals
            .entries
            .get(source)
            .map_or(0, |(_, count)| *count)
    }
}

/// Section 3.3: only a good credential waits for the turn of the renewals.
#[tokio::test]
async fn only_a_good_credential_waits_for_the_turn_of_the_renewals() {
    let hub = hub(ClientIpFromRight::Off).await;
    let known = hub.connected().await;
    let good = hub.connected().await;
    let running = hub.state.machines.renewals.lock().await;
    let mut waiting = Vec::new();
    let mut answers = Vec::new();
    for n in 0..40 {
        // Half for a machine that there is, half for one that there is not.
        let id = if n % 2 == 0 {
            known.id.clone()
        } else {
            Machine::new().id
        };
        let mut sent = hub.renew(&Machine::of(id));
        match now_or_never(&mut sent).await {
            Some(answer) => answers.push((n % 2, status_of(&answer), error_code(&answer))),
            None => waiting.push(sent),
        }
    }
    let mut sent = hub.renew(&good);
    let early = now_or_never(&mut sent).await;
    assert!(early.is_none(), "a good renewal has to get a place");
    assert!(waiting.is_empty(), "{} wrong ones wait", waiting.len());
    for (kind, status, code) in answers {
        let expected = if kind == 0 {
            (409, "MACHINE_EXISTS")
        } else {
            (401, "UNAUTHORIZED")
        };
        assert_eq!((status, code.as_str()), expected);
    }
    drop(running);
    assert_eq!(status_of(&sent.await), 201);
}

/// Section 3.3: as for the places of a source.
#[tokio::test]
async fn a_machine_has_the_renewal_places_that_it_has_renewals_left() {
    for stored in [0, 3, 5] {
        let hub = hub(ClientIpFromRight::Off).await;
        let busy = hub.connected().await;
        let other = hub.connected().await;
        for _ in 0..stored {
            assert_eq!(status_of(&hub.renew(&busy).await), 201);
        }
        let running = hub.state.machines.renewals.lock().await;
        let mut waiting = Vec::new();
        for _ in 0..40 {
            let mut sent = hub.renew(&busy);
            match now_or_never(&mut sent).await {
                Some(answer) => assert_eq!(
                    (status_of(&answer), error_code(&answer).as_str()),
                    (429, "RATE_LIMITED")
                ),
                None => waiting.push(sent),
            }
        }
        assert_eq!(waiting.len(), (5 - stored).max(1), "after {stored}");
        let mut sent = hub.renew(&other);
        assert!(now_or_never(&mut sent).await.is_none(), "after {stored}");
        // Those that wait would get the turn first, and here nothing runs them on.
        drop(waiting);
        drop(running);
        assert_eq!(status_of(&sent.await), 201);
        assert!(hub.state.machines.lock().in_flight.is_empty());
    }
}

/// The transaction checks the credential again.
#[tokio::test]
async fn a_credential_taken_away_during_the_wait_is_refused() {
    let hub = hub(ClientIpFromRight::Position(1)).await;
    let from = Some("203.0.113.20");

    let revoked = hub.connected().await;
    let running = hub.state.machines.renewals.lock().await;
    let mut sent = hub.send(&Machine::of(revoked.id.clone()), Some(&revoked), from);
    assert!(now_or_never(&mut sent).await.is_none());
    hub.repo.alter_machine(&revoked.id, true, 0).await;
    drop(running);
    let answer = sent.await;
    assert_eq!(error_code(&answer), "MACHINE_REVOKED");
    // Refused once, counted once.
    assert_eq!(hub.refusals_of("203.0.113.20"), 1);

    // Another renewal is approved while this one waits.
    let replaced = hub.connected().await;
    let next = Machine::of(replaced.id.clone());
    let code = code_of(&hub.send(&next, Some(&replaced), None).await);
    let running = hub.state.machines.renewals.lock().await;
    let mut sent = hub.renew(&replaced);
    assert!(now_or_never(&mut sent).await.is_none());
    hub.approve_renewal(&code).await;
    drop(running);
    assert_eq!(error_code(&sent.await), "CREDENTIAL_REPLACED");
}

/// The limits of refused credentials count each renewal once, and one that is
/// given up not at all.
#[tokio::test]
async fn a_renewal_counts_at_most_once_for_its_source() {
    let hub = hub(ClientIpFromRight::Position(1)).await;
    let known = hub.connected().await;
    let from = Some("203.0.113.21");
    let count = || hub.refusals_of("203.0.113.21");
    let wrong = Machine::of(known.id.clone());
    let new = Machine::of(known.id.clone());

    let running = hub.state.machines.renewals.lock().await;
    let mut sent = hub.send(&new, Some(&wrong), from);
    let answer = now_or_never(&mut sent).await.expect("no turn for it");
    assert_eq!((status_of(&answer), count()), (409, 1));
    let again = hub.send(&new, Some(&wrong), from).await;
    assert_eq!((status_of(&again), count()), (429, 1));

    let mut given_up = hub.send(&new, Some(&known), from);
    assert!(now_or_never(&mut given_up).await.is_none());
    assert_eq!(count(), 2);
    drop(given_up);
    assert_eq!(count(), 1);

    drop(running);
    assert_eq!(status_of(&hub.send(&new, Some(&known), from).await), 201);
    assert_eq!(count(), 1);
}

type Outcome = Pin<Box<dyn Future<Output = (u16, String)> + Send>>;

fn outcome_of<T: 'static>(
    sent: impl Future<Output = Result<T, ApiError>> + Send + 'static,
    status: impl FnOnce(T) -> u16 + Send + 'static,
) -> Outcome {
    Box::pin(tokio::task::unconstrained(async move {
        match sent.await {
            Ok(answer) => (status(answer), String::new()),
            Err(ApiError(refused)) => (
                refused.status_code(),
                DomainError::error_code(&refused).to_owned(),
            ),
        }
    }))
}

fn headers_of(machine: &Machine, forwarded: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let value = format!("Bearer {}", machine.secret);
    headers.insert("authorization", value.parse().unwrap());
    if let Some(forwarded) = forwarded {
        headers.insert("x-forwarded-for", forwarded.parse().unwrap());
    }
    headers
}

impl Hub {
    fn register(&self, machine: &Machine, forwarded: Option<&str>) -> Outcome {
        let body = json!({
            "installation_id": Uuid::new_v4().to_string(),
            "name": "Coder",
            "key_prefix": "emb_0123abcd",
            "key_hash": hash_api_key(&Uuid::new_v4().to_string()),
            "accepts_tasks": true,
            "replace_key_version": null,
            "project_id": DEFAULT_PROJECT_ID,
        });
        let sent = register_agent(
            State(Arc::clone(&self.state)),
            headers_of(machine, forwarded),
            Bytes::from(body.to_string()),
        );
        outcome_of(sent, |(status, _)| status.as_u16())
    }

    /// `GET /machine`.
    fn read(&self, machine: &Machine, forwarded: Option<&str>) -> Outcome {
        let sent = get_own_machine(
            State(Arc::clone(&self.state)),
            headers_of(machine, forwarded),
        );
        outcome_of(sent, |_| 200)
    }

    fn count_refusals(&self, source: &str, count: u32) {
        let now = *self.time.lock().unwrap();
        let mut memory = self.state.machines.lock();
        *memory
            .refusals
            .entry(source, now, minute_end(now))
            .expect("room") = count;
    }

    /// Fills the table of refused credentials of the sources.
    fn fill_sources(&self) {
        let used = self.state.machines.lock().refusals.len();
        for n in used..REMEMBERED {
            self.count_refusals(&format!("filled-{n}"), 1);
        }
    }
}

/// Section 3.3: without room for one more source, a request with a credential
/// is treated as one of an unknown source.
#[tokio::test]
async fn a_full_table_of_sources_refuses_no_good_credential() {
    let hub = hub(ClientIpFromRight::Position(1)).await;
    let known = hub.connected().await;
    let full = Some("203.0.113.31");
    hub.count_refusals("203.0.113.31", 120);
    hub.fill_sources();
    let new = Some("203.0.113.30");
    let next = Machine::of(known.id.clone());

    assert_eq!(status_of(&hub.send(&next, Some(&known), new).await), 201);
    assert_eq!(hub.read(&known, new).await.0, 200);
    assert_eq!(hub.register(&known, new).await.0, 201);

    // A wrong credential gets the refusal of its own.
    let wrong = || Machine::of(known.id.clone());
    let sent = hub.send(&next, Some(&wrong()), new).await;
    assert_eq!(status_of(&sent), 409);
    assert_eq!(hub.read(&wrong(), new).await.0, 401);
    assert_eq!(hub.register(&wrong(), new).await.0, 401);

    // A new request for a connection needs a place in the table.
    let sent = hub.send(&Machine::new(), None, new).await;
    assert_eq!(status_of(&sent), 429);

    // A source that the table has keeps its limit.
    let another = Machine::of(known.id.clone());
    let sent = hub.send(&another, Some(&known), full).await;
    assert_eq!(status_of(&sent), 429);
    assert_eq!(hub.read(&known, full).await.0, 429);
    assert_eq!(hub.register(&known, full).await.0, 429);

    assert_eq!(hub.state.machines.lock().refusals.len(), REMEMBERED);
    assert_eq!(hub.refusals_of("203.0.113.31"), 120);
    assert_eq!(hub.refusals_of("203.0.113.30"), 0);
}

#[tokio::test]
async fn a_request_without_a_place_in_the_table_gives_none_back() {
    let hub = hub(ClientIpFromRight::Position(1)).await;
    let known = hub.connected().await;
    hub.fill_sources();
    let from = "203.0.113.32";
    let running = hub.state.machines.renewals.lock().await;
    let mut sent = hub.send(&Machine::of(known.id.clone()), Some(&known), Some(from));
    assert!(now_or_never(&mut sent).await.is_none());
    // There is room again, and others of this source are counted.
    {
        let mut memory = hub.state.machines.lock();
        let other = memory.refusals.entries.keys().next().unwrap().clone();
        memory.refusals.entries.remove(&other);
    }
    hub.count_refusals(from, 5);
    drop(running);
    assert_eq!(status_of(&sent.await), 201);
    assert_eq!(hub.refusals_of(from), 5);
}

#[tokio::test]
async fn a_read_that_is_given_up_gives_its_count_back() {
    let hub = hub(ClientIpFromRight::Position(1)).await;
    let now = *hub.time.lock().unwrap();
    let counted = hub
        .state
        .machines
        .admit_credential("some", Some("a"), now)
        .unwrap();
    assert_eq!(hub.refusals_of("a"), 1);
    drop(counted);
    assert_eq!(hub.refusals_of("a"), 0);
}

/// The transaction checks the credential of a registration again.
#[tokio::test]
async fn a_credential_taken_away_while_a_registration_waits_is_refused() {
    let hub = hub(ClientIpFromRight::Off).await;

    let revoked = hub.connected().await;
    let other = hub.connected().await;
    let place = hub.state.machines.registering(&revoked.id).unwrap();
    let running = place.turn.lock().await;
    let mut sent = hub.register(&revoked, None);
    assert_eq!(poll_once(&mut sent).await, None);
    // Another machine does not wait.
    assert_eq!(hub.register(&other, None).await.0, 201);
    hub.repo.alter_machine(&revoked.id, true, 0).await;
    drop(running);
    assert_eq!(sent.await.1, "MACHINE_REVOKED");

    let replaced = hub.connected().await;
    let next = Machine::of(replaced.id.clone());
    let code = code_of(&hub.send(&next, Some(&replaced), None).await);
    let place = hub.state.machines.registering(&replaced.id).unwrap();
    let running = place.turn.lock().await;
    let mut sent = hub.register(&replaced, None);
    assert_eq!(poll_once(&mut sent).await, None);
    hub.approve_renewal(&code).await;
    drop(running);
    assert_eq!(sent.await.1, "CREDENTIAL_REPLACED");
}

async fn poll_once(sent: &mut Outcome) -> Option<(u16, String)> {
    tokio::select! {
        biased;
        answer = sent => Some(answer),
        () = std::future::ready(()) => None,
    }
}

/// Section 3.3: an accepted registration leaves no count of its source, and a
/// refused one leaves one.
#[tokio::test]
async fn a_registration_counts_for_its_source_only_if_refused() {
    let hub = hub(ClientIpFromRight::Position(1)).await;
    let known = hub.connected().await;
    let from = Some("203.0.113.50");
    let count = || hub.refusals_of("203.0.113.50");
    assert_eq!(hub.register(&known, from).await.0, 201);
    assert_eq!(count(), 0, "given back");

    let wrong = Machine::of(known.id.clone());
    assert_eq!(hub.register(&wrong, from).await.0, 401);
    assert_eq!(count(), 1);
    // The same one is not read again for 5 seconds, and not counted again.
    hub.pass(Duration::seconds(4));
    assert_eq!(hub.register(&wrong, from).await.0, 429);
    assert_eq!(count(), 1);
    assert_eq!(hub.register(&known, from).await.0, 201);
    assert_eq!(count(), 1, "only its own count is given back");
}
