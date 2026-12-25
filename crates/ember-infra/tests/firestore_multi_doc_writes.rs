//! A write that changes more than one document keeps them in step (issue #72):
//! a message and the thread it updates, and an agent and its secret.
//! Writes of one thread at the same time do not undo each other (issue #76).
//! Each case runs on the in-memory repository and on both Firestore databases,
//! and every backend must give the same observations.
//! Run with the emulator: `cargo test -p ember-infra --test firestore_multi_doc_writes -- --ignored`.

#[path = "../src/test_wait.rs"]
mod test_wait;

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ember_domain::{
    AgentProfile, AgentSecret, AgentStatus, DomainError, Message, Thread, UpdateThreadRequest,
};
use ember_infra::{FirestoreRepository, InMemoryRepository, Repository};
use serde_json::{Value, json};
use test_wait::within;
use tokio::task::JoinSet;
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
        mentions_read_at: None,
        machine_id: None,
        created_by: None,
        key_version: None,
        registration: Default::default(),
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

// Writers of the same thread at the same time (issue #76).

const EPOCH: &str = "2026-01-01T00:00:00Z";
/// A uid with every character that a field path has to quote.
const ODD_UID: &str = "demo.user `c` \\d/*[0]";

fn minute(n: i64) -> DateTime<Utc> {
    at(EPOCH) + Duration::minutes(n)
}

fn timed(id: &str, content: &str, time: DateTime<Utc>) -> Message {
    let mut msg = message(id, "t1", content, EPOCH);
    msg.created_at = time;
    msg
}

fn rename(title: &str) -> UpdateThreadRequest {
    serde_json::from_value(json!({ "title": title })).expect("request")
}

/// Messages, reads and renames of one thread, all at once, spread over
/// `servers`. Returns the failures and what the thread looks like afterwards.
async fn busy_thread(servers: Vec<Arc<dyn Repository>>) -> (Vec<String>, Value) {
    const MESSAGES: usize = 24;
    const READERS: usize = 6;
    let repo = servers[0].clone();
    repo.create_thread(thread("t1")).await.expect("create");
    let readers: Vec<String> = (0..READERS).map(|n| format!("reader-{n}")).collect();
    repo.append_message(timed("m0", "first", minute(0)), &readers)
        .await
        .expect("append m0");

    let mut writes = JoinSet::new();
    for n in 0..MESSAGES {
        // Not in the order of their times.
        let order = (n * 7) % MESSAGES + 1;
        let server = servers[n % servers.len()].clone();
        writes.spawn(async move {
            let msg = timed(
                &format!("m{order}"),
                &format!("message {order}"),
                minute(order as i64),
            );
            server
                .append_message(msg, &[format!("unread-{order}")])
                .await
                .map(drop)
        });
    }
    for (n, reader) in readers.into_iter().enumerate() {
        let server = servers[n % servers.len()].clone();
        writes.spawn(async move { server.mark_thread_read("t1", &reader).await.map(drop) });
        let server = servers[(n + 1) % servers.len()].clone();
        writes.spawn(async move {
            server
                .update_thread("t1", rename("renamed"), at(EPOCH))
                .await
                .map(drop)
        });
    }
    let failures: Vec<String> = within("the writes of a thread", writes.join_all())
        .await
        .into_iter()
        .filter_map(|outcome| outcome.err().map(|err| err.to_string()))
        .collect();

    let mut view = thread_view(repo.as_ref(), "t1").await;
    view["title"] = json!(repo.get_thread("t1").await.expect("get").title);
    view["messages"] = json!(repo.list_messages("t1", 0).await.expect("list").len());
    (failures, view)
}

fn busy_thread_expected() -> Value {
    let mut unread = BTreeMap::new();
    for n in 1..=24 {
        unread.insert(format!("unread-{n}"), true);
    }
    for n in 0..6 {
        unread.insert(format!("reader-{n}"), false);
    }
    json!({
        "last_message_at": minute(24), "preview": "message 24",
        "updated_at": minute(24), "unread_by": unread,
        "title": "renamed", "messages": 25,
    })
}

/// Several servers, each with its own connection to the same database.
async fn servers(database: &str, count: usize) -> Vec<Arc<dyn Repository>> {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let project_id = format!("demo-mdw-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let mut servers: Vec<Arc<dyn Repository>> = Vec::new();
    for _ in 0..count {
        let repo = FirestoreRepository::connect(project_id.clone(), database, Some(&host))
            .await
            .expect("connect");
        servers.push(Arc::new(repo));
    }
    servers
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the Firestore emulator"]
async fn writes_at_the_same_time_all_reach_the_thread() {
    let expected = (Vec::<String>::new(), busy_thread_expected());
    for database in DATABASES {
        for count in [1, 3] {
            assert_eq!(
                busy_thread(servers(database, count).await).await,
                expected,
                "{database}, {count} servers"
            );
        }
    }
    assert_eq!(
        busy_thread(vec![Arc::new(InMemoryRepository::new())]).await,
        expected,
        "memory"
    );
}

/// An older message that is written later, and two messages of the same time:
/// the preview is the one of the message listed last.
async fn newest_message_wins(repo: &dyn Repository) -> Vec<Value> {
    let mut seen = Vec::new();
    repo.create_thread(thread("t1")).await.expect("create");
    for (id, time, unread) in [
        ("m-new", 9, "u-new"),
        ("m-old", 1, "u-old"),
        // The same time: the greater id is the newer one, in either order.
        ("tie-b", 10, "u-b"),
        ("tie-a", 10, "u-a"),
        ("tie-c", 10, "u-c"),
    ] {
        repo.append_message(timed(id, id, minute(time)), &[unread.to_owned()])
            .await
            .expect("append");
        seen.push(thread_view(repo, "t1").await);
    }
    let ids =
        |messages: Vec<Message>| json!(messages.into_iter().map(|m| m.id).collect::<Vec<_>>());
    seen.push(ids(repo.list_messages("t1", 0).await.expect("list")));
    seen.push(ids(repo.list_messages("t1", 2).await.expect("list two")));
    seen
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn the_preview_is_the_newest_message_in_any_order_of_writing() {
    let view = |time: i64, preview: &str, unread: &[&str]| {
        let unread: BTreeMap<&str, bool> = unread.iter().map(|uid| (*uid, true)).collect();
        json!({"last_message_at": minute(time), "preview": preview,
            "updated_at": minute(time), "unread_by": unread})
    };
    let expected = vec![
        view(9, "m-new", &["u-new"]),
        view(9, "m-new", &["u-new", "u-old"]),
        view(10, "tie-b", &["u-new", "u-old", "u-b"]),
        view(10, "tie-b", &["u-new", "u-old", "u-b", "u-a"]),
        view(10, "tie-c", &["u-new", "u-old", "u-b", "u-a", "u-c"]),
        json!(["m-old", "m-new", "tie-a", "tie-b", "tie-c"]),
        json!(["tie-b", "tie-c"]),
    ];
    for database in DATABASES {
        let repo = firestore(database).await;
        assert_eq!(newest_message_wins(&repo).await, expected, "{database}");
    }
    assert_eq!(
        newest_message_wins(&InMemoryRepository::new()).await,
        expected,
        "memory"
    );
}

/// A message, a read and a rename of a thread of another project, by a user
/// whose uid has characters that a field path quotes.
async fn writes_of_an_odd_uid(repo: &dyn Repository) -> Vec<Value> {
    let mut seen = Vec::new();
    let others = [ODD_UID.to_owned(), BOB.to_owned(), BOB.to_owned()];
    repo.append_message(timed("m1", "hi", minute(1)), &others)
        .await
        .expect("append");
    seen.push(thread_view(repo, "t1").await);
    let read = repo.mark_thread_read("t1", ODD_UID).await.expect("read");
    seen.push(json!(read.unread_by));
    let renamed = repo
        .update_thread("t1", rename("renamed"), minute(2))
        .await
        .expect("rename");
    seen.push(json!([
        renamed.title,
        renamed.project_id,
        renamed.updated_at
    ]));
    seen.push(thread_view(repo, "t1").await);
    seen.push(json!(repo.get_thread("t1").await.expect("get").project_id));
    seen
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_write_changes_only_its_own_fields() {
    let view = |updated: i64, odd: bool| {
        json!({"last_message_at": minute(1), "preview": "hi",
            "updated_at": minute(updated), "unread_by": {ODD_UID: odd, BOB: true}})
    };
    let expected = vec![
        view(1, true),
        json!({ODD_UID: false, BOB: true}),
        json!(["renamed", "p-atlas", minute(2)]),
        view(2, false),
        json!("p-atlas"),
    ];
    let mut in_project = thread("t1");
    in_project.project_id = "p-atlas".into();

    let memory = InMemoryRepository::new();
    memory
        .create_thread(in_project.clone())
        .await
        .expect("create");
    assert_eq!(writes_of_an_odd_uid(&memory).await, expected, "memory");

    for database in DATABASES {
        let repo = firestore(database).await;
        repo.create_thread(in_project.clone())
            .await
            .expect("create");
        // A field that this version of the server does not know.
        repo.db()
            .fluent()
            .update()
            .fields(["added_later"])
            .in_col("threads")
            .document_id("t1")
            .object(&json!({"added_later": "kept"}))
            .execute::<Value>()
            .await
            .expect("add a field");
        assert_eq!(writes_of_an_odd_uid(&repo).await, expected, "{database}");
        let stored: Value = repo
            .db()
            .fluent()
            .select()
            .by_id_in("threads")
            .obj::<Value>()
            .one("t1")
            .await
            .expect("read")
            .expect("thread document");
        assert_eq!(stored["added_later"], "kept", "{database}");
    }
}

/// A read or a rename of a thread that is gone does not bring it back.
async fn a_gone_thread_stays_gone(repo: &dyn Repository) -> Vec<Value> {
    let read = repo.mark_thread_read("gone", BOB).await;
    let renamed = repo.update_thread("gone", rename("back"), minute(1)).await;
    vec![
        json!(matches!(read, Err(DomainError::NotFound(_)))),
        json!(matches!(renamed, Err(DomainError::NotFound(_)))),
        json!(repo.list_threads().await.expect("list").len()),
    ]
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_read_or_a_rename_does_not_create_a_thread() {
    let expected = vec![json!(true), json!(true), json!(0)];
    assert_eq!(
        a_gone_thread_stays_gone(&InMemoryRepository::new()).await,
        expected,
        "memory"
    );
    for database in DATABASES {
        let repo = firestore(database).await;
        assert_eq!(
            a_gone_thread_stays_gone(&repo).await,
            expected,
            "{database}"
        );
    }
}

/// A thread from before projects gets the default project with any write.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_write_gives_an_old_thread_the_default_project() {
    let old = json!({"id": "t1", "title": "T", "status": "open", "created_by": ALICE,
        "created_at": EPOCH, "updated_at": EPOCH});
    for database in DATABASES {
        for write in ["message", "read", "rename"] {
            let repo = firestore(database).await;
            repo.db()
                .fluent()
                .insert()
                .into("threads")
                .document_id("t1")
                .object(&old)
                .execute::<Value>()
                .await
                .expect("insert");
            match write {
                "message" => drop(
                    repo.append_message(timed("m1", "hi", minute(1)), &[])
                        .await
                        .expect("append"),
                ),
                "read" => drop(repo.mark_thread_read("t1", BOB).await.expect("read")),
                _ => drop(
                    repo.update_thread("t1", rename("renamed"), minute(1))
                        .await
                        .expect("rename"),
                ),
            }
            let stored: Value = repo
                .db()
                .fluent()
                .select()
                .by_id_in("threads")
                .obj::<Value>()
                .one("t1")
                .await
                .expect("read")
                .expect("thread document");
            assert_eq!(stored["project_id"], "default", "{database}, {write}");
        }
    }
}
