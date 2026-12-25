//! The scenarios of `agent_key_tests` on Firestore, and writes that fall
//! between the reads and the write of another transaction. Needs the emulator:
//! `cargo test -p ember-infra --lib agent_key -- --ignored`.

use std::cell::RefCell;
use std::future::Future;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use chrono::Utc;
use ember_domain::{AgentKey, AgentProfile, AgentSecret, DomainError, KeyState};
use uuid::Uuid;

use super::super::{
    COL_AGENT_SECRETS, COL_AGENTS, FirestoreRepository, map_fs_err, read_in, retry_contention,
};
use super::COL_AGENT_KEYS;
use crate::agent_key_tests::{Harness, hash, old_agent, profile, scenarios, secret};
use crate::agent_keys::{active_key, key_version};
use crate::key_backfill::backfill_keys;
use crate::log_redact::RedactHashes;
use crate::repo::Repository;
use crate::test_wait::{while_busy, within};

#[async_trait::async_trait]
impl Harness for FirestoreRepository {
    async fn key_state(&self, key_hash: &str) -> Option<KeyState> {
        read_in::<AgentKey>(&self.db, COL_AGENT_KEYS, key_hash)
            .await
            .expect("key")
            .map(|key| key.state)
    }

    async fn secret_of(&self, agent_id: &str) -> Option<AgentSecret> {
        self.db
            .fluent()
            .select()
            .by_id_in(COL_AGENT_SECRETS)
            .obj()
            .one(agent_id)
            .await
            .expect("secret")
    }

    async fn older_release_writes(&self, agent: AgentProfile, secret: Option<AgentSecret>) {
        self.db
            .fluent()
            .update()
            .in_col(COL_AGENTS)
            .document_id(&agent.id)
            .object(&agent)
            .execute::<AgentProfile>()
            .await
            .expect("agent");
        if let Some(secret) = secret {
            self.db
                .fluent()
                .update()
                .in_col(COL_AGENT_SECRETS)
                .document_id(&agent.id)
                .object(&secret)
                .execute::<AgentSecret>()
                .await
                .expect("secret");
        }
    }

    async fn register(&self, agent: AgentProfile, key_hash: &str) {
        let key = active_key(&agent, key_version(&agent));
        self.older_release_writes(agent, None).await;
        self.db
            .fluent()
            .update()
            .in_col(COL_AGENT_KEYS)
            .document_id(key_hash)
            .object(&key)
            .execute::<AgentKey>()
            .await
            .expect("key");
    }

    async fn adopt(&self, agent_id: &str, key_hash: &str) -> Result<(), DomainError> {
        retry_contention(|| self.try_adopt_key(agent_id, key_hash, async {}))
            .await?
            .map(drop)
    }
}

async fn firestore() -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("E2E_DATABASE").unwrap_or("(default)".into());
    let project = format!("demo-ak-{}", &Uuid::new_v4().simple().to_string()[..12]);
    FirestoreRepository::connect(project, &database, Some(&host))
        .await
        .expect("connect")
}

scenarios!(firestore(), [ignore = "needs the Firestore emulator"]);

#[derive(Clone, Copy, Debug)]
enum Change {
    Replace,
    Revoke,
}

async fn change(repo: FirestoreRepository, id: String, new: String, change: Change) {
    let (repo, id, new) = (&repo, &id, &new);
    while_busy("a change of the key", || async move {
        match change {
            Change::Replace => repo.rotate_agent_key(id, secret(id, new)).await,
            Change::Revoke => repo.revoke_agent(id, Utc::now()).await,
        }
    })
    .await
    .expect("change");
}

/// Starts `other` and waits for it a while: it may wait for the locks of the
/// transaction that runs this.
async fn meanwhile<T: Send + 'static>(
    other: impl Future<Output = T> + Send + 'static,
) -> (tokio::task::JoinHandle<T>, Option<T>) {
    let mut running = tokio::spawn(other);
    match tokio::time::timeout(Duration::from_secs(2), &mut running).await {
        Ok(done) => (
            tokio::spawn(async { unreachable!() }),
            Some(done.expect("join")),
        ),
        Err(_) => (running, None),
    }
}

async fn finish<T>(started: (tokio::task::JoinHandle<T>, Option<T>)) -> T {
    match started {
        (_, Some(done)) => done,
        (running, None) => within("the other request", running).await.expect("join"),
    }
}

/// The old key is refused whatever the order was, and the new one works.
async fn only_the_new_key_is_left(repo: &FirestoreRepository, old: &str, new: &str, kind: Change) {
    assert!(repo.authenticate_agent_key(old).await.is_err(), "{kind:?}");
    let state = repo.key_state(old).await;
    match kind {
        Change::Replace => {
            assert_eq!(state, Some(KeyState::Replaced));
            repo.authenticate_agent_key(new).await.expect("new key");
        }
        Change::Revoke => assert_eq!(state, Some(KeyState::Revoked)),
    }
}

/// The replacement or revoke runs while the document is added.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_change_between_the_reads_and_the_write_of_the_first_request() {
    let repo = firestore().await;
    for kind in [Change::Replace, Change::Revoke] {
        let (id, old) = old_agent(&repo).await;
        let new = hash();
        let mut started = None;
        let between = async {
            let other = change(repo.clone(), id.clone(), new.clone(), kind);
            started = Some(meanwhile(other).await);
        };
        // What it answers is of the time before the change, so either is right.
        let _ = repo.try_adopt_key(&id, &old, between).await;
        finish(started.expect("between ran")).await;
        only_the_new_key_is_left(&repo, &old, &new, kind).await;
    }
}

/// The document is added while the key is replaced or revoked.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_first_request_between_the_reads_and_the_write_of_a_change() {
    let repo = firestore().await;
    for kind in [Change::Replace, Change::Revoke] {
        let (id, old) = old_agent(&repo).await;
        let new = hash();
        let mut started = None;
        let between = async {
            let (repo, old) = (repo.clone(), old.clone());
            started = Some(meanwhile(async move { repo.authenticate_agent_key(&old).await }).await);
        };
        let done = match kind {
            Change::Replace => {
                repo.try_rotate_agent_key_between(&id, "", &secret(&id, &new), between)
                    .await
            }
            Change::Revoke => {
                repo.try_revoke_agent_between(&id, "", Utc::now(), between)
                    .await
            }
        };
        let _ = finish(started.expect("between ran")).await;
        // A change that lost runs again, as `rotate_agent_key` does.
        match done {
            Ok(outcome) => {
                outcome.expect("change");
            }
            Err(DomainError::Conflict(_)) => {
                change(repo.clone(), id.clone(), new.clone(), kind).await;
            }
            Err(err) => panic!("{err:?}"),
        }
        only_the_new_key_is_left(&repo, &old, &new, kind).await;
    }
}

/// Both first requests read before either wrote.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_second_first_request_between_the_reads_and_the_write_of_the_first() {
    let repo = firestore().await;
    let (id, key) = old_agent(&repo).await;
    let mut started = None;
    let between = async {
        let (repo, key) = (repo.clone(), key.clone());
        started = Some(meanwhile(async move { repo.authenticate_agent_key(&key).await }).await);
    };
    let first = repo.try_adopt_key(&id, &key, between).await;
    assert_eq!(
        finish(started.expect("between ran"))
            .await
            .expect("second")
            .id,
        id
    );
    match first {
        Ok(outcome) => assert_eq!(outcome.expect("first").id, id),
        Err(DomainError::Conflict(_)) => {
            repo.authenticate_agent_key(&key).await.expect("again");
        }
        Err(err) => panic!("{err:?}"),
    }
}

// A transaction that fails must end: a dropped one keeps its locks.

/// A document that none of the types can be read from.
async fn spoil(repo: &FirestoreRepository, collection: &str, id: &str) {
    repo.db
        .fluent()
        .update()
        .in_col(collection)
        .document_id(id)
        .object(&serde_json::json!({ "broken": true }))
        .execute::<serde_json::Value>()
        .await
        .expect("spoil");
}

/// Fails unless the document of the agent can be written at once.
async fn assert_unlocked(repo: &FirestoreRepository, agent_id: &str) {
    assert_writable(repo, COL_AGENTS, agent_id).await;
}

async fn assert_writable(repo: &FirestoreRepository, collection: &str, id: &str) {
    let write = spoil(repo, collection, id);
    tokio::time::timeout(Duration::from_secs(5), write)
        .await
        .expect("still locked");
}

fn assert_failed<T: std::fmt::Debug>(outcome: Result<T, DomainError>) {
    assert!(
        matches!(outcome, Err(DomainError::Internal(_))),
        "{outcome:?}"
    );
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_creation_releases_its_locks() {
    let repo = firestore().await;
    let (id, key) = (Uuid::new_v4().to_string(), hash());
    spoil(&repo, COL_AGENT_KEYS, &key).await;
    let agent = profile(&id, "locked");
    assert_failed(repo.try_create_agent(&agent, &secret(&id, &key)).await);
    assert_unlocked(&repo, &id).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_replacement_releases_its_locks() {
    let repo = firestore().await;
    let (id, _) = old_agent(&repo).await;
    spoil(&repo, COL_AGENT_SECRETS, &id).await;
    let new = secret(&id, &hash());
    assert_failed(
        repo.try_rotate_agent_key_between(&id, "", &new, async {})
            .await,
    );
    assert_unlocked(&repo, &id).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_revoke_releases_its_locks() {
    let repo = firestore().await;
    let (id, _) = old_agent(&repo).await;
    spoil(&repo, COL_AGENT_SECRETS, &id).await;
    assert_failed(
        repo.try_revoke_agent_between(&id, "", Utc::now(), async {})
            .await,
    );
    assert_unlocked(&repo, &id).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_first_request_releases_its_locks() {
    let repo = firestore().await;
    let (id, key) = old_agent(&repo).await;
    spoil(&repo, COL_AGENT_KEYS, &key).await;
    assert_failed(repo.try_adopt_key(&id, &key, async {}).await);
    assert_unlocked(&repo, &id).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_end_of_a_stale_key_releases_its_locks() {
    let repo = firestore().await;
    let (id, key) = old_agent(&repo).await;
    repo.authenticate_agent_key(&key).await.expect("document");
    spoil(&repo, COL_AGENT_SECRETS, &id).await;
    assert_failed(repo.try_end_stale_key(&key).await);
    assert_unlocked(&repo, &id).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_backfill_step_releases_its_locks() {
    let repo = firestore().await;
    let (id, _) = old_agent(&repo).await;
    spoil(&repo, COL_AGENT_SECRETS, &id).await;
    assert_failed(repo.try_backfill_key(&id, false).await);
    assert_unlocked(&repo, &id).await;
}

/// The same key is asked for again and again, and others are not held up.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_broken_agent_does_not_hold_up_itself_or_others() {
    let repo = firestore().await;
    let (broken, broken_key) = old_agent(&repo).await;
    let (fine, fine_key) = old_agent(&repo).await;
    // Found by its secret, and then the record cannot be read.
    spoil(&repo, COL_AGENTS, &broken).await;
    let asked = async {
        for _ in 0..3 {
            assert_failed(repo.authenticate_agent_key(&broken_key).await);
            let agent = repo.authenticate_agent_key(&fine_key).await;
            assert_eq!(agent.expect("the other agent").id, fine);
        }
    };
    tokio::time::timeout(Duration::from_secs(10), asked)
        .await
        .expect("held up");
    assert_writable(&repo, COL_AGENT_SECRETS, &broken).await;
}

/// Thirty first requests of one agent, spread over `servers`. All succeed and
/// one document is left. How many transactions that takes depends on timing.
async fn thirty_at_once(servers: usize, rounds: usize) {
    let repo = firestore().await;
    for round in 0..rounds {
        let (id, key) = old_agent(&repo).await;
        // Each has its own turns, as servers do.
        let hubs: Vec<_> = (0..servers)
            .map(|_| FirestoreRepository::from_db(repo.db.clone()))
            .collect();
        let mut asked = tokio::task::JoinSet::new();
        for n in 0..30 {
            let (hub, key) = (hubs[n % servers].clone(), key.clone());
            asked.spawn(async move { hub.authenticate_agent_key(&key).await });
        }
        let outcomes = within("thirty first requests", asked.join_all()).await;
        for (n, outcome) in outcomes.into_iter().enumerate() {
            let agent = outcome.unwrap_or_else(|err| panic!("round {round}, {n}: {err}"));
            assert_eq!(agent.id, id);
        }
        let active = FirestoreRepository::active_keys(&repo.db, &id)
            .await
            .expect("keys");
        let hashes: Vec<_> = active.into_iter().map(|(hash, _)| hash).collect();
        assert_eq!(hashes, [key]);
    }
}

/// A second request that arrives while the first one adds the document waits
/// for its turn, reads again and starts no transaction.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_request_that_waited_for_its_turn_starts_no_transaction() {
    let repo = firestore().await;
    let (id, key) = old_agent(&repo).await;
    let request = |repo: &FirestoreRepository| {
        let (repo, key) = (repo.clone(), key.clone());
        tokio::spawn(async move { repo.authenticate_agent_key(&key).await })
    };
    let gate = repo.pause_next();
    let first = request(&repo);
    // It has the turn and its transaction, and has written nothing.
    within("the first request", gate.reached()).await;
    within("its turn", repo.queued.notified()).await;

    let (log, guard) = capture(false);
    let mut second = request(&repo);
    within(
        "the second request to wait for a turn",
        repo.queued.notified(),
    )
    .await;
    // It cannot go on while the first holds the turn, however long this is.
    // Without the turn it starts its own transaction within this time.
    let early = tokio::time::timeout(Duration::from_secs(2), &mut second).await;
    assert!(early.is_err(), "the second request did not wait");
    assert!(!log.text().contains("new transaction"), "a transaction");

    gate.resume();
    let first = within("the first request to end", first).await;
    let second = within("the second request to end", second).await;
    let first = first.expect("join").expect("first");
    let second = second.expect("join").expect("second");
    drop(guard);
    assert_eq!((first.id, second.id), (id.clone(), id));
    assert!(!log.text().contains("new transaction"), "a transaction");
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn thirty_first_requests_at_once_all_succeed() {
    thirty_at_once(1, 10).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn thirty_first_requests_to_three_servers_all_succeed() {
    thirty_at_once(3, 10).await;
}

// Key hashes are not for the log.

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("log")).into_owned()
    }
}

thread_local! {
    /// Where this thread logs to, and whether through the writer of the server.
    static CAPTURE: RefCell<Option<(Log, bool)>> = const { RefCell::new(None) };
}

struct ThisThread;

impl std::io::Write for ThisThread {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        CAPTURE.with_borrow(|capture| match capture {
            Some((log, true)) => RedactHashes(log.clone()).write(bytes),
            Some((log, false)) => log.clone().write(bytes),
            None => Ok(bytes.len()),
        })
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Capturing;

impl Drop for Capturing {
    fn drop(&mut self) {
        CAPTURE.set(None);
    }
}

/// What this thread logs, at every level, until the guard is dropped. One
/// subscriber for all tests: one per thread loses events of tests that run at
/// the same time.
fn capture(masked: bool) -> (Log, Capturing) {
    static SUBSCRIBER: Once = Once::new();
    SUBSCRIBER.call_once(|| {
        tracing_subscriber::fmt()
            .with_env_filter("trace")
            .with_ansi(false)
            .with_writer(|| ThisThread)
            .init();
    });
    let log = Log::default();
    CAPTURE.set(Some((log.clone(), masked)));
    (log, Capturing)
}

/// Makes the store report an unreadable document and one that exists.
async fn two_store_errors(repo: &FirestoreRepository, key: &str) {
    assert_failed(repo.authenticate_agent_key(key).await);
    let exists = repo
        .db
        .fluent()
        .insert()
        .into(COL_AGENT_KEYS)
        .document_id(key)
        .object(&serde_json::json!({}))
        .execute::<serde_json::Value>()
        .await
        .expect_err("it exists");
    assert!(matches!(map_fs_err(exists), DomainError::Conflict(_)));
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn no_log_names_a_key_hash() {
    let repo = firestore().await;
    let key = hash();
    spoil(&repo, COL_AGENT_KEYS, &key).await;
    // What this crate logs itself, with any writer, and everything with that of
    // the server.
    for masked in [false, true] {
        let (log, guard) = capture(masked);
        two_store_errors(&repo, &key).await;
        drop(guard);
        let text = log.text();
        let ours: Vec<&str> = text.lines().filter(|l| l.contains("store error")).collect();
        assert_eq!(ours.len(), 2, "{text}");
        let checked = if masked {
            text.clone()
        } else {
            ours.join("\n")
        };
        assert!(!checked.contains(&key), "{checked}");
    }
}

/// A key that was revoked before the upgrade is refused without locking
/// anything.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_key_revoked_before_the_upgrade_starts_no_transaction() {
    let repo = firestore().await;
    let (id, key) = old_agent(&repo).await;
    let mut agent = repo.get_agent(&id).await.expect("agent");
    agent.status = ember_domain::AgentStatus::Revoked;
    let mut stored = repo.secret_of(&id).await.expect("secret");
    stored.revoked_at = Some(Utc::now());
    repo.older_release_writes(agent, Some(stored)).await;

    let (log, guard) = capture(false);
    let outcome = repo.authenticate_agent_key(&key).await;
    drop(guard);
    assert_eq!(outcome, Err(crate::agent_keys::revoked_key()));
    assert!(!log.text().contains("new transaction"), "a transaction");

    // The line that the check looks for is logged when there is one.
    let (_, fresh) = old_agent(&repo).await;
    let (log, guard) = capture(false);
    repo.authenticate_agent_key(&fresh).await.expect("accepted");
    drop(guard);
    assert!(log.text().contains("new transaction"));
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn an_unreadable_agent_keeps_the_mark_off_and_stops_no_other() {
    let repo = firestore().await;
    let (_, broken) = old_agent(&repo).await;
    let others = [old_agent(&repo).await, old_agent(&repo).await];
    spoil(&repo, COL_AGENT_KEYS, &broken).await;
    repo.set_agent_keys_mark(Some(Utc::now()))
        .await
        .expect("mark");
    let report = backfill_keys(&repo, false, Utc::now()).await.expect("run");
    assert_eq!((report.created, report.failures), (2, 1));
    assert!(!report.success());
    assert!(!repo.agent_keys_complete().await.expect("mark"));
    for (_, key) in &others {
        assert_eq!(repo.key_state(key).await, Some(KeyState::Active));
    }
}
