//! Every kind of Firestore path stays in the configured database.
//! Run with the emulator: `cargo test -p ember-infra -- --ignored`.

use chrono::Utc;
use ember_domain::{DeviceRegistration, Message, Thread};
use ember_infra::{FirestoreRepository, Repository};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_named_database_is_the_only_one_used() {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let project_id = format!("demo-db-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let connect = |database: &'static str| {
        FirestoreRepository::connect(project_id.clone(), database, Some(&host))
    };
    let named = connect("named-db").await.expect("connect to named-db");
    let default = connect("(default)").await.expect("connect to (default)");

    let thread: Thread = serde_json::from_value(json!({
        "id": "t1", "title": "T", "status": "open", "created_by": "demo-user-a",
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("thread");
    named.create_thread(thread).await.expect("create thread");
    let message: Message = serde_json::from_value(json!({
        "id": "m1", "thread_id": "t1", "role": "human", "author_id": "demo-user-a",
        "author_name": "A", "content": "@bot hi", "mentions": ["bot"],
        "created_at": Utc::now(),
    }))
    .expect("message");
    named
        .append_message(message.clone(), &[])
        .await
        .expect("append");
    let device: DeviceRegistration = serde_json::from_value(json!({
        "id": "d1", "uid": "demo-user-a", "fcm_token": "token-1", "platform": "web_pwa",
        "last_seen_at": Utc::now(),
    }))
    .expect("device");
    named.upsert_device(device).await.expect("upsert device");

    // Subcollection parent paths.
    let uids = ["demo-user-a".to_owned()];
    assert_eq!(named.list_messages("t1", 10).await.unwrap().len(), 1);
    assert_eq!(named.list_devices_for_users(&uids).await.unwrap().len(), 1);
    assert!(default.list_threads().await.unwrap().is_empty());
    let devices = default.list_devices_for_users(&uids).await.unwrap();
    assert!(devices.is_empty());

    // Collection group query. The document is at the root of `messages`, which
    // the query reaches whether or not it also searches subcollections.
    named
        .db()
        .fluent()
        .insert()
        .into("messages")
        .document_id("root")
        .object(&message)
        .execute::<Message>()
        .await
        .expect("insert a root message");
    let mentions = named.list_recent_mentions("bot", None, 10).await.unwrap();
    assert_eq!(mentions.len(), 1);
    let mentions = default.list_recent_mentions("bot", None, 10).await.unwrap();
    assert!(mentions.is_empty());
}
