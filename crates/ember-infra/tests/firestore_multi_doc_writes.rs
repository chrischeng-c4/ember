//! A write that changes more than one document keeps them in step (issue #72):
//! a message and the thread it updates, and an agent and its secret.
//! Each case runs on the in-memory repository and on both Firestore databases,
//! and every backend must give the same observations.
//! Run with the emulator: `cargo test -p ember-infra --test firestore_multi_doc_writes -- --ignored`.

use chrono::{DateTime, Utc};
use ember_domain::{AgentProfile, AgentSecret, AgentStatus, DomainError, Message, Thread};
use ember_infra::{FirestoreRepository, InMemoryRepository, Repository};
use serde_json::{Value, json};
use uuid::Uuid;

const DATABASES: [&str; 2] = ["(default)", "named-db"];
const ALICE: &str = "demo-user-a";
const BOB: &str = "demo-user-b";

fn at(time: &str) -> DateTime<Utc> {
    time.parse().expect("time")
}

/// A repository of its own project, so that runs do not see each other's data.
async fn firestore(database: &str) -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let project_id = format!("demo-mdw-{}", &Uuid::new_v4().simple().to_string()[..12]);
    FirestoreRepository::connect(project_id, database, Some(&host))
        .await
        .expect("connect")
}

fn thread(id: &str) -> Thread {
    serde_json::from_value(json!({
        "id": id, "title": "T", "status": "open", "created_by": ALICE,
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    }))
    .expect("thread")
}

fn message(id: &str, thread_id: &str, content: &str, time: &str) -> Message {
    serde_json::from_value(json!({
        "id": id, "thread_id": thread_id, "role": "human", "author_id": ALICE,
        "author_name": "A", "content": content, "created_at": at(time),
    }))
    .expect("message")
}

/// The fields that a message and a read change on the thread.
async fn thread_view(repo: &dyn Repository, thread_id: &str) -> Value {
    let t = repo.get_thread(thread_id).await.expect("get thread");
    json!({
        "last_message_at": t.last_message_at,
        "preview": t.last_message_preview,
        "updated_at": t.updated_at,
        "unread_by": t.unread_by,
    })
}

/// Appends messages and marks the thread read, and returns what the thread
/// looked like after each step.
async fn thread_follows_its_messages(repo: &dyn Repository) -> Vec<Value> {
    let mut seen = Vec::new();
    repo.create_thread(thread("t1")).await.expect("create");
    seen.push(thread_view(repo, "t1").await);

    repo.append_message(
        message("m1", "t1", "hello", "2026-01-01T01:00:00Z"),
        &[BOB.to_owned()],
    )
    .await
    .expect("append m1");
    seen.push(thread_view(repo, "t1").await);

    // Longer than the preview budget: it is cut to 160 bytes with "...".
    repo.append_message(
        message("m2", "t1", &"a".repeat(200), "2026-01-01T02:00:00Z"),
        &[ALICE.to_owned(), BOB.to_owned()],
    )
    .await
    .expect("append m2");
    seen.push(thread_view(repo, "t1").await);

    // Multi-byte characters: the cut keeps whole characters only. No unread
    // users are named, so the flags stay as they were.
    repo.append_message(
        message("m3", "t1", &"你".repeat(60), "2026-01-01T03:00:00Z"),
        &[],
    )
    .await
    .expect("append m3");
    seen.push(thread_view(repo, "t1").await);

    repo.mark_thread_read("t1", BOB).await.expect("read by bob");
    seen.push(thread_view(repo, "t1").await);

    repo.mark_thread_read("t1", ALICE)
        .await
        .expect("read by alice");
    seen.push(thread_view(repo, "t1").await);

    let ids: Vec<String> = repo
        .list_messages("t1", 0)
        .await
        .expect("list")
        .into_iter()
        .map(|m| m.id)
        .collect();
    seen.push(json!(ids));
    seen
}

/// A message to a thread that does not exist is refused, and no message is kept.
async fn a_message_needs_its_thread(repo: &dyn Repository) -> Vec<Value> {
    let err = repo
        .append_message(message("m1", "missing", "hi", "2026-01-01T01:00:00Z"), &[])
        .await
        .expect_err("append to a missing thread");
    let listed = repo.list_messages("missing", 0).await;
    vec![
        json!(matches!(err, DomainError::NotFound(_))),
        json!(matches!(listed, Err(DomainError::NotFound(_)))),
    ]
}

/// A profile whose prefix is the one of its first key, as on creation.
fn profile(id: &str, slug: &str, key_prefix: &str, now: DateTime<Utc>) -> AgentProfile {
    AgentProfile {
        id: id.into(),
        project_id: "p-atlas".into(),
        name: id.into(),
        slug: slug.into(),
        description: String::new(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        key_prefix: key_prefix.into(),
        last_polled_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
    }
}

fn secret(agent_id: &str, key_hash: &str, key_prefix: &str, now: DateTime<Utc>) -> AgentSecret {
    AgentSecret {
        agent_id: agent_id.into(),
        key_hash: key_hash.into(),
        key_prefix: key_prefix.into(),
        created_at: now,
        revoked_at: None,
    }
}

/// What a key hash finds: the agent it names, with the profile and the secret.
async fn found(repo: &dyn Repository, key_hash: &str) -> Value {
    match repo
        .find_agent_by_key_hash(key_hash)
        .await
        .expect("find agent")
    {
        None => Value::Null,
        Some((profile, secret)) => json!({
            "agent": profile.id,
            "revoked": profile.status == AgentStatus::Revoked,
            "key_prefix": profile.key_prefix,
            "secret_agent": secret.agent_id,
            "secret_prefix": secret.key_prefix,
            "secret_revoked_at": secret.revoked_at,
        }),
    }
}

/// Creates, rotates and revokes an agent, and looks up its keys after each step.
async fn agent_keeps_its_secret(repo: &dyn Repository) -> Vec<Value> {
    let (t0, t1, t2, t3) = (
        at("2026-01-01T00:00:00Z"),
        at("2026-01-01T01:00:00Z"),
        at("2026-01-01T02:00:00Z"),
        at("2026-01-01T03:00:00Z"),
    );
    let mut seen = Vec::new();
    repo.create_agent(
        profile("bot", "bot", "emb_aaaa", t0),
        secret("bot", "hash-1", "emb_aaaa", t0),
    )
    .await
    .expect("create");
    seen.push(found(repo, "hash-1").await);
    seen.push(found(repo, "hash-2").await);

    let rotated = repo
        .rotate_agent_key("bot", secret("bot", "hash-2", "emb_bbbb", t1))
        .await
        .expect("rotate");
    seen.push(json!(rotated.key_prefix));
    seen.push(found(repo, "hash-1").await);
    seen.push(found(repo, "hash-2").await);

    // A slug that is taken: the refused agent must not leave its secret behind.
    let err = repo
        .create_agent(
            profile("bot2", "bot", "emb_cccc", t2),
            secret("bot2", "hash-3", "emb_cccc", t2),
        )
        .await
        .expect_err("duplicate slug");
    seen.push(json!(matches!(err, DomainError::Conflict(_))));
    seen.push(found(repo, "hash-3").await);

    repo.revoke_agent("bot", t3).await.expect("revoke");
    seen.push(found(repo, "hash-2").await);

    // A revoked agent cannot take a new key, and the new key finds nothing.
    let err = repo
        .rotate_agent_key("bot", secret("bot", "hash-4", "emb_dddd", t3))
        .await
        .expect_err("rotate after revoke");
    seen.push(json!(matches!(err, DomainError::Conflict(_))));
    seen.push(found(repo, "hash-4").await);
    seen
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_message_updates_its_thread_and_a_read_clears_only_its_flag() {
    let expected = vec![
        json!({"last_message_at": null, "preview": null,
            "updated_at": "2026-01-01T00:00:00Z", "unread_by": {}}),
        json!({"last_message_at": "2026-01-01T01:00:00Z", "preview": "hello",
            "updated_at": "2026-01-01T01:00:00Z", "unread_by": {BOB: true}}),
        json!({"last_message_at": "2026-01-01T02:00:00Z",
            "preview": format!("{}...", "a".repeat(157)),
            "updated_at": "2026-01-01T02:00:00Z",
            "unread_by": {ALICE: true, BOB: true}}),
        json!({"last_message_at": "2026-01-01T03:00:00Z",
            "preview": format!("{}...", "你".repeat(52)),
            "updated_at": "2026-01-01T03:00:00Z",
            "unread_by": {ALICE: true, BOB: true}}),
        json!({"last_message_at": "2026-01-01T03:00:00Z",
            "preview": format!("{}...", "你".repeat(52)),
            "updated_at": "2026-01-01T03:00:00Z",
            "unread_by": {ALICE: true, BOB: false}}),
        json!({"last_message_at": "2026-01-01T03:00:00Z",
            "preview": format!("{}...", "你".repeat(52)),
            "updated_at": "2026-01-01T03:00:00Z",
            "unread_by": {ALICE: false, BOB: false}}),
        json!(["m1", "m2", "m3"]),
    ];
    assert_eq!(
        thread_follows_its_messages(&InMemoryRepository::new()).await,
        expected,
        "memory"
    );
    for database in DATABASES {
        let repo = firestore(database).await;
        assert_eq!(
            thread_follows_its_messages(&repo).await,
            expected,
            "{database}"
        );
    }
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_message_to_a_missing_thread_is_refused_and_kept_nowhere() {
    let expected = vec![json!(true), json!(true)];
    assert_eq!(
        a_message_needs_its_thread(&InMemoryRepository::new()).await,
        expected,
        "memory"
    );
    for database in DATABASES {
        let repo = firestore(database).await;
        assert_eq!(
            a_message_needs_its_thread(&repo).await,
            expected,
            "{database}"
        );
    }
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn an_agent_and_its_secret_change_together() {
    let bound = |agent: &str, prefix: &str, revoked_at: Value| {
        json!({
            "agent": agent, "revoked": revoked_at != Value::Null,
            "key_prefix": prefix, "secret_agent": agent, "secret_prefix": prefix,
            "secret_revoked_at": revoked_at,
        })
    };
    let expected = vec![
        bound("bot", "emb_aaaa", Value::Null),
        Value::Null,
        json!("emb_bbbb"),
        Value::Null,
        bound("bot", "emb_bbbb", Value::Null),
        json!(true),
        Value::Null,
        bound("bot", "emb_bbbb", json!("2026-01-01T03:00:00Z")),
        json!(true),
        Value::Null,
    ];
    assert_eq!(
        agent_keeps_its_secret(&InMemoryRepository::new()).await,
        expected,
        "memory"
    );
    for database in DATABASES {
        let repo = firestore(database).await;
        assert_eq!(agent_keeps_its_secret(&repo).await, expected, "{database}");
    }
}

/// The profile document of an agent never holds its key hash, and the secret is
/// kept in its own collection.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn the_agent_profile_document_has_no_key_hash() {
    for database in DATABASES {
        let repo = firestore(database).await;
        let now = at("2026-01-01T00:00:00Z");
        repo.create_agent(
            profile("bot", "bot", "emb_aaaa", now),
            secret("bot", "hash-1", "emb_aaaa", now),
        )
        .await
        .expect("create");

        let stored: Value = repo
            .db()
            .fluent()
            .select()
            .by_id_in("agents")
            .obj::<Value>()
            .one("bot")
            .await
            .expect("read profile")
            .expect("profile document");
        assert!(stored.get("key_hash").is_none(), "{database}");

        let kept: Value = repo
            .db()
            .fluent()
            .select()
            .by_id_in("agent_secrets")
            .obj::<Value>()
            .one("bot")
            .await
            .expect("read secret")
            .expect("secret document");
        assert_eq!(kept["key_hash"], "hash-1", "{database}");
    }
}
