//! The collection group queries reach subcollections (issue #25).
//! Run with the emulator: `cargo test -p ember-infra -- --ignored`.

use chrono::{DateTime, Utc};
use ember_domain::{DeviceRegistration, Message, Thread};
use ember_infra::{FirestoreRepository, InMemoryRepository, Repository};
use serde_json::json;
use uuid::Uuid;

const DATABASES: [&str; 2] = ["(default)", "named-db"];

/// A repository of its own project, so that runs do not see each other's data.
async fn connect(database: &str) -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let project_id = format!("demo-cg-{}", &Uuid::new_v4().simple().to_string()[..12]);
    FirestoreRepository::connect(project_id, database, Some(&host))
        .await
        .expect("connect")
}

fn at(time: &str) -> DateTime<Utc> {
    time.parse().expect("time")
}

fn message(id: &str, thread_id: &str, mention: &str, time: &str) -> Message {
    serde_json::from_value(json!({
        "id": id, "thread_id": thread_id, "role": "human", "author_id": "demo-user-a",
        "author_name": "A", "content": "hi", "mentions": [mention], "created_at": at(time),
    }))
    .expect("message")
}

async fn seed(repo: &dyn Repository, messages: &[Message]) {
    for thread_id in ["t1", "t2"] {
        let thread: Thread = serde_json::from_value(json!({
            "id": thread_id, "title": "T", "status": "open", "created_by": "demo-user-a",
            "created_at": Utc::now(), "updated_at": Utc::now(),
        }))
        .expect("thread");
        repo.create_thread(thread).await.expect("create thread");
    }
    for message in messages {
        repo.append_message(message.clone(), &[])
            .await
            .expect("append");
    }
}

async fn mentioned(repo: &dyn Repository, since: Option<&str>, limit: usize) -> Vec<String> {
    repo.list_recent_mentions("Bot", since.map(at), limit)
        .await
        .expect("mentions")
        .into_iter()
        .map(|m| m.id)
        .collect()
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn mentions_come_from_every_thread_newest_first() {
    for database in DATABASES {
        let repo = connect(database).await;
        let mut offloaded = message("large", "t2", "bot", "2026-01-01T00:00:03Z");
        offloaded.content_offloaded = true;
        seed(
            &repo,
            &[
                message("old", "t1", "bot", "2026-01-01T00:00:01Z"),
                message("other", "t1", "someone", "2026-01-01T00:00:02Z"),
                offloaded,
                message("new", "t1", "bot", "2026-01-01T00:00:04Z"),
            ],
        )
        .await;
        let all = ["new", "large", "old"];
        assert_eq!(mentioned(&repo, None, 0).await, all, "{database}");
        assert_eq!(mentioned(&repo, None, 2).await, all[..2], "{database}");
    }
}

/// Times are stored as strings with a varying number of decimals, so their text
/// order is not their time order within one second.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn since_compares_times_and_not_their_text() {
    for database in DATABASES {
        let repo = connect(database).await;
        seed(
            &repo,
            &[
                message("whole", "t1", "bot", "2026-01-01T00:00:05Z"),
                message("half", "t2", "bot", "2026-01-01T00:00:05.500Z"),
                message("next", "t1", "bot", "2026-01-01T00:00:06Z"),
            ],
        )
        .await;
        for (since, expected) in [
            (
                "2026-01-01T00:00:04.999999Z",
                &["next", "half", "whole"][..],
            ),
            ("2026-01-01T00:00:05Z", &["next", "half"]),
            ("2026-01-01T00:00:05.250Z", &["next", "half"]),
            ("2026-01-01T00:00:05.500Z", &["next"]),
            ("2026-01-01T00:00:06Z", &[]),
        ] {
            let mut found = mentioned(&repo, Some(since), 0).await;
            // Newest first, also within one second.
            assert_eq!(found, expected, "{database}: since {since}");
            found = mentioned(&repo, Some(since), 50).await;
            assert_eq!(found, expected, "{database}: since {since}, limit 50");
        }
    }
}

/// A document that cannot be read as a message fails any query that reads it.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn old_messages_outside_since_and_limit_are_not_read() {
    for database in DATABASES {
        let repo = connect(database).await;
        seed(
            &repo,
            &[message("new", "t1", "bot", "2026-01-01T00:00:00Z")],
        )
        .await;
        let parent = repo.db().parent_path("threads", "t1").expect("parent");
        repo.db()
            .fluent()
            .insert()
            .into("messages")
            .document_id("unreadable")
            .parent(&parent)
            .object(&json!({"mentions": ["bot"], "created_at": "2000-01-01T00:00:00Z"}))
            .execute::<serde_json::Value>()
            .await
            .expect("insert");
        assert_eq!(mentioned(&repo, None, 1).await, ["new"], "{database}");
        let since = Some("2025-01-01T00:00:00Z");
        assert_eq!(mentioned(&repo, since, 0).await, ["new"], "{database}");
        // A failed read is an error, never an empty list.
        repo.list_recent_mentions("bot", None, 0)
            .await
            .expect_err("unreadable document");
    }
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn both_repositories_return_the_same_mentions() {
    let messages = [
        message("a", "t1", "bot", "2026-01-01T00:00:01Z"),
        message("b", "t2", "bot", "2026-01-01T00:00:02.000001Z"),
        message("c", "t1", "other", "2026-01-01T00:00:03Z"),
        message("d", "t2", "bot", "2026-01-01T00:00:04Z"),
    ];
    let memory = InMemoryRepository::new();
    seed(&memory, &messages).await;
    for database in DATABASES {
        let repo = connect(database).await;
        seed(&repo, &messages).await;
        for since in [None, Some("2026-01-01T00:00:01Z")] {
            for limit in [0, 1, 10] {
                assert_eq!(
                    mentioned(&repo, since, limit).await,
                    mentioned(&memory, since, limit).await,
                    "{database}: since {since:?}, limit {limit}"
                );
            }
        }
    }
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn deleting_a_token_removes_it_from_every_user_and_nothing_else() {
    for database in DATABASES {
        let repo = connect(database).await;
        for (uid, id, token) in [
            ("demo-user-a", "d1", "stale"),
            ("demo-user-a", "d2", "fresh"),
            ("demo-user-b", "d1", "stale"),
            ("demo-user-b", "d3", "fresh-b"),
        ] {
            let device: DeviceRegistration = serde_json::from_value(json!({
                "id": id, "uid": uid, "fcm_token": token, "platform": "web_pwa",
                "last_seen_at": Utc::now(),
            }))
            .expect("device");
            repo.upsert_device(device).await.expect("upsert");
        }
        repo.delete_device_by_token("stale").await.expect("delete");
        let uids = ["demo-user-a".to_owned(), "demo-user-b".to_owned()];
        let mut left: Vec<String> = repo
            .list_devices_for_users(&uids)
            .await
            .expect("list")
            .into_iter()
            .map(|d| d.fcm_token)
            .collect();
        left.sort();
        assert_eq!(left, ["fresh", "fresh-b"], "{database}");
    }
}
