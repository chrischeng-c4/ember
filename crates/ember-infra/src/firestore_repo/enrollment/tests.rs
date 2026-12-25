//! Enrollment on the Firestore emulator: the shared scenarios, and the orders
//! that need a transaction to be held. `cargo test -p ember-infra --lib
//! enrollment -- --ignored`.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{COL_CODES, COL_EVENTS, COL_REQUESTS};
use crate::enrollment::EnrollmentStore;
use crate::enrollment_tests::{
    self as scenarios, ATLAS, BEACON, approval, ask, code_of, connected, decide, hand_made,
    machine_id, register_on, registration, request, seed, start,
};
use crate::firestore_repo::FirestoreRepository;
use crate::projects::ProjectAdmin;
use crate::repo::Repository;

/// A database of its own for each test.
async fn repo() -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("E2E_DATABASE").unwrap_or("(default)".into());
    let project = format!("demo-en-{}", &Uuid::new_v4().simple().to_string()[..12]);
    FirestoreRepository::connect(project, &database, Some(&host))
        .await
        .expect("connect")
}

macro_rules! scenarios {
    ($($name:ident),*) => {$(
        #[tokio::test]
        #[ignore = "needs the Firestore emulator"]
        async fn $name() {
            scenarios::$name(&repo().await).await;
        }
    )*};
}

scenarios!(
    a_second_revoke_changes_nothing,
    a_registration_passes_the_name_of_a_hand_made_agent,
    a_machine_is_stored_renewed_and_changed,
    a_new_project_joins_its_machines,
    renewals_count_for_their_machine,
    an_approval_at_the_expiry_is_refused,
    an_archived_project_is_not_added,
    a_replaced_credential_writes_nothing,
    a_request_is_not_approved_for_an_archived_project,
    an_old_code_does_not_find_a_later_request,
    a_registered_agent_is_stored_and_revoked,
    a_registered_agent_works_only_for_its_owner,
    the_store_refuses_what_an_agent_may_not_have,
    the_counts_of_a_day_are_stored,
    a_replacement_by_the_owner_is_in_the_log
);

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn each_limit_counts_for_both_servers() {
    let one = repo().await;
    // Another server: its own turns, the same database.
    let two = FirestoreRepository::from_db(one.db().clone());
    scenarios::each_limit_counts_for_both_servers(&one, &two).await;
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn of_two_decisions_at_once_one_wins() {
    scenarios::of_two_decisions_at_once_one_wins(Arc::new(repo().await)).await;
}

/// Runs `first` until it is held after its reads, then `second`, which must
/// not finish before `first` goes on. Gives both outcomes.
async fn while_held<A: Send + 'static, B: Send + 'static>(
    repo: &FirestoreRepository,
    first: impl Future<Output = A> + Send + 'static,
    second: impl Future<Output = B> + Send + 'static,
) -> (A, B) {
    let gate = repo.pause_next();
    let first = tokio::spawn(first);
    tokio::time::timeout(Duration::from_secs(20), gate.reached())
        .await
        .expect("the transaction does not get to its pause");
    let mut second = tokio::spawn(second);
    let early = tokio::time::timeout(Duration::from_secs(2), &mut second).await;
    assert!(early.is_err(), "the second passed between read and write");
    gate.resume();
    (first.await.expect("join"), second.await.expect("join"))
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_second_decision_waits_for_the_first() {
    let repo = repo().await;
    seed(&repo).await;
    let new = request(&machine_id(), None);
    let code = ask(&repo, &new, None).await.expect("request");
    let decision = |repo: FirestoreRepository, code: String, project: &'static str| async move {
        loop {
            match decide(&repo, &code, &approval(&[project], None), start()).await {
                Err(ember_domain::DomainError::Busy(_)) => tokio::task::yield_now().await,
                done => return done,
            }
        }
    };
    let (first, second) = while_held(
        &repo,
        decision(repo.clone(), code.clone(), ATLAS),
        decision(repo.clone(), code.clone(), BEACON),
    )
    .await;
    assert!(first.expect("first"));
    assert_eq!(code_of(second), "CODE_USED");
    let machine = repo.machine(&new.machine_id).await.expect("read");
    assert_eq!(machine.expect("machine").project_ids, [ATLAS]);
}

/// The time moves while the decision is held after its reads.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn an_approval_that_reads_before_the_expiry_and_ends_after_it_is_refused() {
    let repo = repo().await;
    seed(&repo).await;
    let new = request(&machine_id(), None);
    let code = ask(&repo, &new, None).await.expect("request");
    let clock = Arc::new(std::sync::Mutex::new(start()));
    let gate = repo.pause_next();
    let held = {
        let (repo, clock, code) = (repo.clone(), Arc::clone(&clock), code.clone());
        tokio::spawn(async move {
            let time = move || -> DateTime<Utc> { *clock.lock().expect("clock") };
            repo.decide_machine_request(&code, &approval(&[ATLAS], None), &time)
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(20), gate.reached())
        .await
        .expect("no pause");
    *clock.lock().expect("clock") = start() + chrono::Duration::minutes(10);
    gate.resume();
    assert_eq!(code_of(held.await.expect("join")), "CODE_EXPIRED");
    assert!(repo.machine(&new.machine_id).await.expect("read").is_none());
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn an_archive_waits_for_a_change_of_the_projects_and_the_other_way() {
    let repo = repo().await;
    seed(&repo).await;
    let (id, _) = connected(&repo, &[ATLAS]).await;
    let change = |repo: FirestoreRepository, id: String| async move {
        let ids = [ATLAS.to_owned(), BEACON.to_owned()];
        repo.change_machine_projects(&id, "alex", &ids, 1, start())
            .await
    };
    let archive = |repo: FirestoreRepository| async move {
        loop {
            match repo.archive_project(BEACON, None, "alex", start()).await {
                Err(ember_domain::DomainError::Busy(_)) => tokio::task::yield_now().await,
                done => return done,
            }
        }
    };
    let (changed, archived) = while_held(
        &repo,
        change(repo.clone(), id.clone()),
        archive(repo.clone()),
    )
    .await;
    assert_eq!(changed.expect("change").projects_version, 2);
    archived.expect("archive");
    // The other order is `an_archived_project_is_not_added`.
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_renewal_waits_for_a_change_of_the_projects_and_sees_it() {
    let repo = repo().await;
    seed(&repo).await;
    let (id, old) = connected(&repo, &[ATLAS]).await;
    let new = request(&id, Some(&old));
    let code = ask(&repo, &new, None).await.expect("renewal");
    let change = {
        let (repo, id) = (repo.clone(), id.clone());
        async move {
            repo.change_machine_projects(&id, "alex", &[BEACON.into()], 1, start())
                .await
        }
    };
    let renew = {
        let (repo, code) = (repo.clone(), code.clone());
        async move {
            loop {
                match decide(&repo, &code, &approval(&[ATLAS], Some(1)), start()).await {
                    Err(ember_domain::DomainError::Busy(_)) => tokio::task::yield_now().await,
                    done => return done,
                }
            }
        }
    };
    let (changed, renewed) = while_held(&repo, change, renew).await;
    changed.expect("change");
    // The renewal reads the list as it is by then. Its own equals the version
    // it was made from no more.
    assert_eq!(code_of(renewed), "PROJECTS_CHANGED");
    let machine = repo.machine(&id).await.expect("read").expect("machine");
    assert_eq!(machine.credential_hash, old);
}

/// TTL policies delete by `delete_at`, which must be a timestamp.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn what_is_deleted_by_ttl_has_a_timestamp() {
    let repo = repo().await;
    seed(&repo).await;
    connected(&repo, &[ATLAS]).await;
    for collection in [COL_REQUESTS, COL_CODES, COL_EVENTS, super::COL_LIMITS] {
        let documents = repo
            .db()
            .fluent()
            .select()
            .from(collection)
            .query()
            .await
            .expect("query");
        assert!(!documents.is_empty(), "{collection}");
        for document in documents {
            let value = document.fields.get("delete_at").expect("delete_at");
            assert!(
                format!("{value:?}").contains("TimestampValue"),
                "{collection}: {value:?}"
            );
        }
    }
}

/// A later version adds fields to a machine; a change keeps them.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_change_keeps_fields_that_this_version_does_not_know() {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Later {
        later: String,
    }
    let repo = repo().await;
    seed(&repo).await;
    let (id, _) = connected(&repo, &[ATLAS]).await;
    repo.db()
        .fluent()
        .update()
        .fields(["later"])
        .in_col(super::COL_MACHINES)
        .document_id(&id)
        .object(&Later {
            later: "kept".into(),
        })
        .execute::<Later>()
        .await
        .expect("write");
    repo.change_machine_projects(&id, "alex", &[BEACON.into()], 1, start())
        .await
        .expect("change");
    let stored: Later = crate::firestore_repo::read_in(repo.db(), super::COL_MACHINES, &id)
        .await
        .expect("read")
        .expect("machine");
    assert_eq!(stored.later, "kept");
}

/// Writes a document as something else left it.
async fn put<T: serde::Serialize + serde::de::DeserializeOwned + Send + Sync>(
    repo: &FirestoreRepository,
    collection: &str,
    id: &str,
    document: &T,
) {
    repo.db()
        .fluent()
        .update()
        .in_col(collection)
        .document_id(id)
        .object(document)
        .execute::<T>()
        .await
        .expect("write");
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_revoked_machine_writes_nothing() {
    let repo = repo().await;
    seed(&repo).await;
    let machine = connected(&repo, &[ATLAS]).await;
    let mut stored = repo
        .machine(&machine.0)
        .await
        .expect("read")
        .expect("machine");
    stored.revoked_at = Some(start());
    put(&repo, super::COL_MACHINES, &machine.0, &stored).await;
    scenarios::a_revoked_machine_writes_nothing(&repo, &machine).await;
}

#[test]
fn only_the_id_of_a_machine_is_logged() {
    let name = "projects/p/databases/d/documents/c/abc";
    assert_eq!(super::loggable_id(super::COL_MACHINES, name), Some("abc"));
    assert_eq!(super::loggable_id(super::COL_REQUESTS, name), None);
    assert_eq!(super::loggable_id(super::COL_CODES, name), None);
}

/// One document that cannot be read does not hide the others.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_broken_document_is_passed_over() {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct LaterEvent {
        id: String,
        machine_id: String,
        #[serde(with = "firestore::serialize_as_timestamp")]
        at: DateTime<Utc>,
        action: String,
        actor: serde_json::Value,
        credential_prefix: String,
    }
    let repo = repo().await;
    seed(&repo).await;
    let (id, _) = connected(&repo, &[ATLAS]).await;
    let broken = serde_json::json!({"id": "broken"});
    put(&repo, super::COL_MACHINES, "broken", &broken).await;
    put(&repo, "agents", "broken", &broken).await;
    for (name, action, kind) in [
        ("later-action", "machine_later", "user"),
        ("later-actor", "machine_approved", "later"),
    ] {
        let event = LaterEvent {
            id: name.into(),
            machine_id: id.clone(),
            at: start(),
            action: action.into(),
            actor: serde_json::json!({"kind": kind, "id": "x"}),
            credential_prefix: "emm_00000000".into(),
        };
        put(&repo, COL_EVENTS, name, &event).await;
    }
    let machines = repo.list_machines().await.expect("machines");
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0].id, id);
    assert_eq!(repo.active_agents_of("alex").await.expect("agents"), 0);
    let events = repo.machine_events(&id).await.expect("events");
    assert_eq!(events.len(), 1, "{events:?}");
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn registrations_at_once_keep_the_limit() {
    let one = repo().await;
    let two = FirestoreRepository::from_db(one.db().clone());
    scenarios::registrations_at_once_keep_the_limit(Arc::new(one), Arc::new(two)).await;
}

/// A revoke writes the places of the machine that a registration has read.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_revoke_waits_for_a_registration_and_both_are_counted() {
    let repo = repo().await;
    seed(&repo).await;
    let machine = connected(&repo, &[ATLAS]).await;
    let first = register_on(&repo, &machine, &registration(ATLAS))
        .await
        .expect("register");
    let second = {
        let (repo, machine) = (repo.clone(), machine.clone());
        async move { register_on(&repo, &machine, &registration(ATLAS)).await }
    };
    let revoke = {
        let (repo, id) = (repo.clone(), first.agent.id.clone());
        async move {
            loop {
                match repo.revoke_agent_as(&id, "alex", start()).await {
                    Err(ember_domain::DomainError::Busy(_)) => tokio::task::yield_now().await,
                    done => return done,
                }
            }
        }
    };
    let (second, revoke) = while_held(&repo, second, revoke).await;
    second.expect("register");
    revoke.expect("revoke");
    let stored = repo.machine(&machine.0).await.expect("read");
    assert_eq!(stored.expect("machine").places_used, 1);
}

/// An archive waits for a registration that read the project as active.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn an_archive_waits_for_a_registration() {
    let repo = repo().await;
    seed(&repo).await;
    let machine = connected(&repo, &[ATLAS]).await;
    let made = {
        let (repo, machine) = (repo.clone(), machine.clone());
        async move { register_on(&repo, &machine, &registration(ATLAS)).await }
    };
    let archive = {
        let repo = repo.clone();
        async move {
            loop {
                match repo.archive_project(ATLAS, None, "alex", start()).await {
                    Err(ember_domain::DomainError::Busy(_)) => tokio::task::yield_now().await,
                    done => return done,
                }
            }
        }
    };
    let (made, archive) = while_held(&repo, made, archive).await;
    made.expect("register");
    archive.expect("archive");
    let refused = register_on(&repo, &machine, &registration(ATLAS)).await;
    assert_eq!(code_of(refused), "PROJECT_ARCHIVED");
}

/// Section 5.2: the secrets of hand-made agents are never written for a
/// registered one, whose keys an older server must not find.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn replacing_and_revoking_a_registered_agent_writes_no_secrets() {
    let repo = repo().await;
    seed(&repo).await;
    let machine = connected(&repo, &[ATLAS]).await;
    let made = register_on(&repo, &machine, &registration(ATLAS))
        .await
        .expect("register");
    let secrets = async || {
        repo.db()
            .fluent()
            .select()
            .by_id_in("agent_secrets")
            .one(&made.agent.id)
            .await
            .expect("read")
            .is_some()
    };
    assert!(!secrets().await, "after registration");
    let new = ember_domain::AgentSecret {
        agent_id: made.agent.id.clone(),
        key_hash: ember_domain::hash_api_key("by the owner"),
        key_prefix: "emb_0123abcd".into(),
        created_at: start(),
        revoked_at: None,
    };
    repo.rotate_agent_key(&made.agent.id, new)
        .await
        .expect("replace");
    assert!(!secrets().await, "after a replacement");
    repo.revoke_agent_as(&made.agent.id, "bea", start())
        .await
        .expect("revoke");
    assert!(!secrets().await, "after a revoke");
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_registration_reserves_its_slug() {
    let repo = repo().await;
    seed(&repo).await;
    let machine = connected(&repo, &[ATLAS]).await;
    let made = register_on(&repo, &machine, &registration(ATLAS))
        .await
        .expect("register");
    let holder = repo
        .db()
        .fluent()
        .select()
        .by_id_in("agent_slugs")
        .one(&made.agent.slug)
        .await
        .expect("read");
    assert!(holder.is_some());
}

/// The query of the agents would hide a slug document that is not written, so
/// the document itself is read.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_hand_made_agent_reserves_its_slug() {
    #[derive(serde::Deserialize)]
    struct Holder {
        agent_id: String,
    }
    let repo = repo().await;
    seed(&repo).await;
    let (agent, _) = hand_made(&repo, "reviewer").await;
    let holder: Option<Holder> =
        crate::firestore_repo::read_in(repo.db(), "agent_slugs", "reviewer")
            .await
            .expect("read");
    assert_eq!(holder.expect("reserved").agent_id, agent.id);
}

/// A hash that only `agent_secrets` has, as before E1.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_key_that_only_the_secrets_have_is_in_use() {
    let repo = repo().await;
    seed(&repo).await;
    let machine = connected(&repo, &[ATLAS]).await;
    let (_, hash) = hand_made(&repo, "reviewer").await;
    repo.db()
        .fluent()
        .delete()
        .from("agent_keys")
        .document_id(&hash)
        .execute()
        .await
        .expect("delete");
    let mut theirs = registration(ATLAS);
    theirs.key_hash = hash;
    let refused = register_on(&repo, &machine, &theirs).await;
    assert_eq!(code_of(refused), "KEY_IN_USE");
}

/// One stored task that cannot be read takes nothing from an agent.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_broken_task_does_not_hide_the_tasks_of_an_agent() {
    let repo = repo().await;
    for (id, agent) in [("broken-mine", "bot"), ("broken-theirs", "other")] {
        put(
            &repo,
            "tasks",
            id,
            &serde_json::json!({"assigned_agent_id": agent, "title": 7}),
        )
        .await;
    }
    let good: ember_domain::Task = serde_json::from_value(serde_json::json!({
        "id": "good", "project_id": ATLAS, "thread_id": "th", "title": "t",
        "status": "queued", "max_steps": 5, "assigned_agent_id": "bot",
        "created_by": "alex", "created_at": start(), "updated_at": start(),
    }))
    .expect("task");
    put(&repo, "tasks", "good", &good).await;
    let tasks = repo.tasks_of_agent("bot").await.expect("read");
    assert_eq!(tasks, [good]);
}
