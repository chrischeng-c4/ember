//! The scenarios of `agent_key_tests` on Firestore, and writes that fall
//! between the reads and the write of another transaction. Needs the emulator:
//! `cargo test -p ember-infra --lib agent_key -- --ignored`.

use std::future::Future;
use std::time::Duration;

use chrono::Utc;
use ember_domain::{AgentKey, AgentProfile, AgentSecret, DomainError, KeyState};
use uuid::Uuid;

use super::super::{COL_AGENT_SECRETS, COL_AGENTS, FirestoreRepository, read_in, retry_contention};
use super::COL_AGENT_KEYS;
use crate::agent_key_tests::{Harness, hash, old_agent, scenarios, secret};
use crate::agent_keys::{active_key, key_version};
use crate::repo::Repository;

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
    loop {
        let done = match change {
            Change::Replace => repo.rotate_agent_key(&id, secret(&id, &new)).await,
            Change::Revoke => repo.revoke_agent(&id, Utc::now()).await,
        };
        match done {
            Err(DomainError::Busy(_)) => tokio::task::yield_now().await,
            done => {
                done.expect("change");
                return;
            }
        }
    }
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
        (running, None) => running.await.expect("join"),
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
                repo.try_rotate_agent_key_between(&id, &secret(&id, &new), between)
                    .await
            }
            Change::Revoke => {
                repo.try_revoke_agent_between(&id, Utc::now(), between)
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
