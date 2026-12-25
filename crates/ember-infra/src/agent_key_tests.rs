//! One key, one agent (`docs/design/agent-enrollment.md`, section 5.2). Each
//! scenario runs on the in-memory repository here and on Firestore in
//! `firestore_repo/agent_keys/tests.rs`.

use chrono::{DateTime, Duration, Utc};
use ember_domain::{AgentProfile, AgentSecret, AgentStatus, DomainError, KeyState, hash_api_key};
use uuid::Uuid;

use crate::key_backfill::backfill_keys;
use crate::repo::{KeyAdoption, Repository};
use crate::test_wait::within;

#[async_trait::async_trait]
pub(crate) trait Harness: Repository {
    async fn key_state(&self, key_hash: &str) -> Option<KeyState>;
    async fn secret_of(&self, agent_id: &str) -> Option<AgentSecret>;
    /// Writes as the release before the key documents: the record and, if
    /// given, `agent_secrets`.
    async fn older_release_writes(&self, agent: AgentProfile, secret: Option<AgentSecret>);
    /// Stores a registered agent with its key document.
    async fn register(&self, agent: AgentProfile, key_hash: &str);
    /// The second half of the first request of an existing agent: what runs
    /// after its hash was found in `agent_secrets`.
    async fn adopt(&self, agent_id: &str, key_hash: &str) -> Result<(), DomainError>;
}

pub(crate) fn hash() -> String {
    hash_api_key(&Uuid::new_v4().to_string())
}

pub(crate) fn profile(id: &str, slug: &str) -> AgentProfile {
    serde_json::from_value(serde_json::json!({
        "id": id, "name": slug, "slug": slug, "status": "active", "key_prefix": "emb_0000",
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("agent")
}

pub(crate) fn secret(agent_id: &str, key_hash: &str) -> AgentSecret {
    AgentSecret {
        agent_id: agent_id.into(),
        key_hash: key_hash.into(),
        key_prefix: "emb_0000".into(),
        created_at: Utc::now(),
        revoked_at: None,
    }
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

/// An agent of the release before: no key document, no slug document.
pub(crate) async fn old_agent(repo: &dyn Harness) -> (String, String) {
    let (id, key) = (new_id(), hash());
    repo.older_release_writes(
        profile(&id, &format!("old-{}", &id[..8])),
        Some(secret(&id, &key)),
    )
    .await;
    (id, key)
}

async fn new_agent(repo: &dyn Harness) -> (String, String) {
    let (id, key) = (new_id(), hash());
    repo.create_agent(
        profile(&id, &format!("new-{}", &id[..8])),
        secret(&id, &key),
    )
    .await
    .expect("create");
    (id, key)
}

async fn older_rotates(repo: &dyn Harness, agent_id: &str) -> String {
    let key = hash();
    let agent = repo.get_agent(agent_id).await.expect("agent");
    repo.older_release_writes(agent, Some(secret(agent_id, &key)))
        .await;
    key
}

async fn older_revokes(repo: &dyn Harness, agent_id: &str) {
    let mut agent = repo.get_agent(agent_id).await.expect("agent");
    agent.status = AgentStatus::Revoked;
    agent.revoked_at = Some(Utc::now());
    let mut stored = repo.secret_of(agent_id).await.expect("secret");
    stored.revoked_at = Some(Utc::now());
    repo.older_release_writes(agent, Some(stored)).await;
}

async fn works(repo: &dyn Harness, key: &str, agent_id: &str) {
    let agent = repo.authenticate_agent_key(key).await.expect("accepted");
    assert_eq!(agent.id, agent_id);
}

async fn refused(repo: &dyn Harness, key: &str) {
    let outcome = repo.authenticate_agent_key(key).await;
    assert!(
        matches!(outcome, Err(DomainError::Unauthorized(_))),
        "{outcome:?}"
    );
    let text = format!("{outcome:?}");
    assert!(!text.contains(key), "the error names the hash");
}

async fn rotate(repo: &dyn Harness, agent_id: &str) -> String {
    let key = hash();
    repo.rotate_agent_key(agent_id, secret(agent_id, &key))
        .await
        .expect("rotate");
    key
}

pub(crate) async fn an_existing_agent_gets_its_document_at_the_first_request(repo: &dyn Harness) {
    let (id, key) = old_agent(repo).await;
    assert_eq!(repo.key_state(&key).await, None);
    works(repo, &key, &id).await;
    assert_eq!(repo.key_state(&key).await, Some(KeyState::Active));
    works(repo, &key, &id).await;
    refused(repo, &hash()).await;
}

pub(crate) async fn two_first_requests_at_once_both_succeed(repo: &dyn Harness) {
    for _ in 0..5 {
        let (id, key) = old_agent(repo).await;
        let both = async {
            tokio::join!(
                repo.authenticate_agent_key(&key),
                repo.authenticate_agent_key(&key)
            )
        };
        let (one, two) = within("two first requests", both).await;
        assert_eq!(one.expect("first").id, id);
        assert_eq!(two.expect("second").id, id);
    }
}

pub(crate) async fn a_replaced_key_never_works_again(repo: &dyn Harness) {
    for used_before in [false, true] {
        let (id, old) = old_agent(repo).await;
        if used_before {
            works(repo, &old, &id).await;
        }
        let new = rotate(repo, &id).await;
        assert_eq!(repo.key_state(&old).await, Some(KeyState::Replaced));
        assert_eq!(repo.key_state(&new).await, Some(KeyState::Active));
        refused(repo, &old).await;
        works(repo, &new, &id).await;
        let newest = rotate(repo, &id).await;
        refused(repo, &old).await;
        refused(repo, &new).await;
        works(repo, &newest, &id).await;
    }
}

pub(crate) async fn a_revoked_key_never_works_again(repo: &dyn Harness) {
    for used_before in [false, true] {
        let (id, key) = old_agent(repo).await;
        if used_before {
            works(repo, &key, &id).await;
        }
        repo.revoke_agent(&id, Utc::now()).await.expect("revoke");
        assert_eq!(repo.key_state(&key).await, Some(KeyState::Revoked));
        refused(repo, &key).await;
    }
}

/// Found in `agent_secrets`, then replaced or revoked, then added.
pub(crate) async fn a_key_that_changed_after_it_was_found_is_not_added(repo: &dyn Harness) {
    let (id, old) = old_agent(repo).await;
    rotate(repo, &id).await;
    assert!(repo.adopt(&id, &old).await.is_err());
    refused(repo, &old).await;

    let (id, key) = old_agent(repo).await;
    repo.revoke_agent(&id, Utc::now()).await.expect("revoke");
    assert!(repo.adopt(&id, &key).await.is_err());
    refused(repo, &key).await;

    // The same when the older release changed it, which leaves no document.
    let (id, old) = old_agent(repo).await;
    older_rotates(repo, &id).await;
    assert!(repo.adopt(&id, &old).await.is_err());
    assert_ne!(repo.key_state(&old).await, Some(KeyState::Active));

    let (id, key) = old_agent(repo).await;
    older_revokes(repo, &id).await;
    assert!(repo.adopt(&id, &key).await.is_err());
    assert_ne!(repo.key_state(&key).await, Some(KeyState::Active));
}

pub(crate) async fn after_a_rollback_the_old_key_is_refused(repo: &dyn Harness) {
    // With and without a document of the first key.
    for used_before in [false, true] {
        let (id, first) = old_agent(repo).await;
        if used_before {
            works(repo, &first, &id).await;
        }
        let second = older_rotates(repo, &id).await;
        refused(repo, &first).await;
        if used_before {
            assert_eq!(repo.key_state(&first).await, Some(KeyState::Replaced));
        }
        works(repo, &second, &id).await;
        let third = rotate(repo, &id).await;
        refused(repo, &first).await;
        refused(repo, &second).await;
        works(repo, &third, &id).await;

        let (id, key) = old_agent(repo).await;
        if used_before {
            works(repo, &key, &id).await;
        }
        older_revokes(repo, &id).await;
        refused(repo, &key).await;
        if used_before {
            assert_eq!(repo.key_state(&key).await, Some(KeyState::Revoked));
        }
    }
}

pub(crate) async fn one_slug_and_one_key_go_to_one_agent(repo: &dyn Harness) {
    for round in 0..5 {
        let slug = format!("twin-{round}");
        let (a, b) = (new_id(), new_id());
        let both = async {
            tokio::join!(
                repo.create_agent(profile(&a, &slug), secret(&a, &hash())),
                repo.create_agent(profile(&b, &slug), secret(&b, &hash()))
            )
        };
        let (one, two) = within("two agents with one slug", both).await;
        assert!(one.is_ok() != two.is_ok(), "{one:?} {two:?}");
        for outcome in [one, two] {
            if let Err(err) = outcome {
                assert!(matches!(err, DomainError::Conflict(_)), "{err:?}");
            }
        }

        let key = hash();
        let (a, b) = (new_id(), new_id());
        let both = async {
            tokio::join!(
                repo.create_agent(profile(&a, &format!("ka-{round}")), secret(&a, &key)),
                repo.create_agent(profile(&b, &format!("kb-{round}")), secret(&b, &key))
            )
        };
        let (one, two) = within("two agents with one key", both).await;
        assert!(one.is_ok() != two.is_ok(), "{one:?} {two:?}");
        for outcome in [one, two] {
            if let Err(err) = outcome {
                assert!(matches!(err, DomainError::KeyInUse(_)), "{err:?}");
            }
        }
    }
}

pub(crate) async fn a_key_of_another_agent_cannot_be_taken(repo: &dyn Harness) {
    // An existing agent without a document holds it.
    let (holder, key) = old_agent(repo).await;
    let id = new_id();
    let outcome = repo
        .create_agent(profile(&id, "taker"), secret(&id, &key))
        .await;
    assert!(
        matches!(outcome, Err(DomainError::KeyInUse(_))),
        "{outcome:?}"
    );
    assert!(repo.get_agent(&id).await.is_err());

    let (other, own) = new_agent(repo).await;
    let outcome = repo.rotate_agent_key(&other, secret(&other, &key)).await;
    assert!(
        matches!(outcome, Err(DomainError::KeyInUse(_))),
        "{outcome:?}"
    );
    works(repo, &key, &holder).await;
    works(repo, &own, &other).await;

    // Also a replaced one, and the slug of a revoked agent stays taken.
    let slug = repo.get_agent(&holder).await.expect("agent").slug;
    rotate(repo, &holder).await;
    let id = new_id();
    let outcome = repo
        .create_agent(profile(&id, "again"), secret(&id, &key))
        .await;
    assert!(
        matches!(outcome, Err(DomainError::KeyInUse(_))),
        "{outcome:?}"
    );
    repo.revoke_agent(&holder, Utc::now())
        .await
        .expect("revoke");
    let outcome = repo
        .create_agent(profile(&id, &slug), secret(&id, &hash()))
        .await;
    assert!(
        matches!(outcome, Err(DomainError::Conflict(_))),
        "{outcome:?}"
    );
}

/// A revoke that is sent again keeps the time of the first one.
pub(crate) async fn a_second_revoke_keeps_the_secret(repo: &dyn Harness) {
    let (id, _) = new_agent(repo).await;
    let at = DateTime::from_timestamp(1_800_000_000, 0).expect("time");
    repo.revoke_agent(&id, at).await.expect("revoke");
    let first = repo.secret_of(&id).await.expect("secret");
    let agent = repo.get_agent(&id).await.expect("agent");
    repo.revoke_agent(&id, at + Duration::hours(1))
        .await
        .expect("again");
    let second = repo.secret_of(&id).await.expect("secret");
    assert_eq!(second.revoked_at, first.revoked_at);
    assert_eq!(repo.get_agent(&id).await.expect("agent"), agent);
}

/// Only the present key makes a replacement a repeat.
pub(crate) async fn an_earlier_key_of_the_agent_is_not_taken_again(repo: &dyn Harness) {
    let (id, first) = old_agent(repo).await;
    let second = rotate(repo, &id).await;
    let repeated = repo
        .rotate_agent_key(&id, secret(&id, &second))
        .await
        .expect("the same replacement again");
    assert_eq!(repeated.key_version, Some(2));
    let back = repo.rotate_agent_key(&id, secret(&id, &first)).await;
    assert!(matches!(back, Err(DomainError::KeyInUse(_))), "{back:?}");
    refused(repo, &first).await;
    works(repo, &second, &id).await;

    // An older release replaced the key, so its document still says `active`.
    let (id, first) = old_agent(repo).await;
    works(repo, &first, &id).await;
    let second = older_rotates(repo, &id).await;
    let back = repo.rotate_agent_key(&id, secret(&id, &first)).await;
    assert!(matches!(back, Err(DomainError::KeyInUse(_))), "{back:?}");
    refused(repo, &first).await;
    works(repo, &second, &id).await;

    // The same for a registered agent, by the version.
    let id = Uuid::new_v4().simple().to_string();
    let (earlier, present) = (hash(), hash());
    let mut agent = profile(&id, "coder-2222");
    agent.machine_id = Some("machine".into());
    agent.key_version = Some(1);
    repo.register(agent.clone(), &earlier).await;
    agent.key_version = Some(2);
    repo.register(agent, &present).await;
    let back = repo.rotate_agent_key(&id, secret(&id, &earlier)).await;
    assert!(matches!(back, Err(DomainError::KeyInUse(_))), "{back:?}");
    let same = repo
        .rotate_agent_key(&id, secret(&id, &present))
        .await
        .expect("the same replacement again");
    assert_eq!(same.key_version, Some(2));
}

pub(crate) async fn the_creator_stays(repo: &dyn Harness) {
    let (id, key) = (new_id(), hash());
    let mut agent = profile(&id, "owned");
    agent.created_by = Some("person".into());
    repo.create_agent(agent, secret(&id, &key))
        .await
        .expect("create");
    works(repo, &key, &id).await;
    let rotated = repo
        .rotate_agent_key(&id, secret(&id, &hash()))
        .await
        .expect("rotate");
    assert_eq!(rotated.created_by.as_deref(), Some("person"));
    let revoked = repo.revoke_agent(&id, Utc::now()).await.expect("revoke");
    assert_eq!(revoked.created_by.as_deref(), Some("person"));
}

/// A registered agent has no `agent_secrets`, and its keys are only documents.
pub(crate) async fn replacing_and_revoking_a_registered_agent_writes_no_secret(repo: &dyn Harness) {
    let id = Uuid::new_v4().simple().to_string();
    let first = hash();
    let mut agent = profile(&id, "coder-7b21");
    agent.machine_id = Some("machine".into());
    agent.key_version = Some(1);
    repo.register(agent, &first).await;
    works(repo, &first, &id).await;

    let second = hash();
    let rotated = repo
        .rotate_agent_key(&id, secret(&id, &second))
        .await
        .expect("rotate");
    assert_eq!(rotated.key_version, Some(2));
    assert_eq!(repo.secret_of(&id).await, None);
    refused(repo, &first).await;
    works(repo, &second, &id).await;

    // An older server makes `agent_secrets` for it: that key is never looked up.
    let stray = hash();
    let agent = repo.get_agent(&id).await.expect("agent");
    repo.older_release_writes(agent, Some(secret(&id, &stray)))
        .await;
    refused(repo, &stray).await;
    works(repo, &second, &id).await;
    assert_eq!(repo.key_state(&stray).await, None);

    repo.revoke_agent(&id, Utc::now()).await.expect("revoke");
    assert_eq!(repo.key_state(&second).await, Some(KeyState::Revoked));
    refused(repo, &second).await;
    // The planted secret is left as it was.
    let left = repo.secret_of(&id).await.expect("planted");
    assert_eq!((left.key_hash, left.revoked_at), (stray, None));
}

pub(crate) async fn the_backfill_sets_the_mark_only_when_nothing_is_left(repo: &dyn Harness) {
    let now = Utc::now();
    let agents = [
        old_agent(repo).await,
        old_agent(repo).await,
        old_agent(repo).await,
    ];
    let (gone, gone_key) = old_agent(repo).await;
    older_revokes(repo, &gone).await;
    // Broken records must not stop the others.
    let bare = new_id();
    repo.older_release_writes(profile(&bare, "bare"), None)
        .await;
    let registered = Uuid::new_v4().simple().to_string();
    let mut agent = profile(&registered, "reg-1111");
    agent.machine_id = Some("machine".into());
    agent.key_version = Some(1);
    repo.register(agent, &hash()).await;
    repo.set_agent_keys_mark(Some(now - Duration::days(1)))
        .await
        .expect("mark");

    let dry = backfill_keys(repo, true, now).await.expect("dry run");
    assert_eq!((dry.created, dry.without_key, dry.missing), (3, 1, 0));
    assert!(dry.success());
    assert!(repo.agent_keys_complete().await.expect("mark"));
    assert_eq!(repo.key_state(&agents[0].1).await, None);

    // As after a run that stopped: one is done already.
    repo.adopt_agent_key(&agents[0].0, false)
        .await
        .expect("adopt");
    let done = backfill_keys(repo, false, now).await.expect("run");
    assert_eq!((done.created, done.without_key, done.missing), (2, 1, 0));
    assert!(done.success());
    assert!(repo.agent_keys_complete().await.expect("mark"));
    for (_, key) in &agents {
        assert_eq!(repo.key_state(key).await, Some(KeyState::Active));
    }
    assert_eq!(repo.key_state(&gone_key).await, None);
    let again = backfill_keys(repo, false, now).await.expect("again");
    assert_eq!((again.created, again.success()), (0, true));
    let text = format!("{}{}", done.render(), again.render());
    for (_, key) in &agents {
        assert!(!text.contains(key.as_str()), "a hash in the output");
    }

    // The older release replaced a key.
    let new = older_rotates(repo, &agents[1].0).await;
    let after = backfill_keys(repo, false, now).await.expect("after");
    assert_eq!((after.created, after.success()), (1, true));
    assert_eq!(repo.key_state(&new).await, Some(KeyState::Active));
    refused(repo, &agents[1].1).await;

    // A present key whose document cannot become active: the old value back.
    let agent = repo.get_agent(&agents[1].0).await.expect("agent");
    repo.older_release_writes(agent, Some(secret(&agents[1].0, &agents[1].1)))
        .await;
    let stuck = backfill_keys(repo, false, now).await.expect("stuck");
    assert_eq!((stuck.missing, stuck.success()), (1, false));
    assert!(!repo.agent_keys_complete().await.expect("mark"));
    assert_eq!(
        repo.adopt_agent_key(&agents[1].0, false)
            .await
            .expect("one"),
        KeyAdoption::Missing
    );
}

/// The scenarios, one test each, on the repository that `$make` builds.
/// `[$attr]` goes on every test.
macro_rules! scenarios {
    ($make:expr, $attr:tt) => {
        scenarios!(@all $make, $attr;
            an_existing_agent_gets_its_document_at_the_first_request
            two_first_requests_at_once_both_succeed
            a_replaced_key_never_works_again
            a_revoked_key_never_works_again
            a_second_revoke_keeps_the_secret
            a_key_that_changed_after_it_was_found_is_not_added
            after_a_rollback_the_old_key_is_refused
            one_slug_and_one_key_go_to_one_agent
            a_key_of_another_agent_cannot_be_taken
            an_earlier_key_of_the_agent_is_not_taken_again
            the_creator_stays
            replacing_and_revoking_a_registered_agent_writes_no_secret
            the_backfill_sets_the_mark_only_when_nothing_is_left);
    };
    (@all $make:expr, $attr:tt; $($name:ident)*) => {
        $( scenarios!(@one $make, $attr, $name); )*
    };
    (@one $make:expr, [$($attr:tt)*], $name:ident) => {
        #[tokio::test]
        #[cfg_attr(test, $($attr)*)]
        async fn $name() {
            let repo = $make.await;
            crate::agent_key_tests::$name(&repo).await;
        }
    };
}
pub(crate) use scenarios;

mod in_memory {
    use crate::memory_repo::InMemoryRepository;

    async fn memory() -> InMemoryRepository {
        InMemoryRepository::new()
    }

    scenarios!(memory(), [allow(unused)]);
}
