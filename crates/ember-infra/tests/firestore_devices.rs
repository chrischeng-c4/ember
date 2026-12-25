//! A token has one owner in Firestore.
//! Run with the emulator: `cargo test -p ember-infra -- --ignored`.

#[path = "../src/test_wait.rs"]
mod test_wait;

use chrono::Utc;
use ember_domain::{DeviceRegistration, device_id_for_token};
use ember_infra::{FirestoreRepository, Repository};
use serde_json::json;
use test_wait::within;
use uuid::Uuid;

const DATABASES: [&str; 2] = ["(default)", "named-db"];

async fn connect(database: &str) -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let project_id = format!("demo-dev-{}", &Uuid::new_v4().simple().to_string()[..12]);
    FirestoreRepository::connect(project_id, database, Some(&host))
        .await
        .expect("connect")
}

fn device(uid: &str, id: &str) -> DeviceRegistration {
    serde_json::from_value(json!({
        "id": id, "uid": uid, "fcm_token": "shared", "platform": "web_pwa",
        "last_seen_at": Utc::now(),
    }))
    .expect("device")
}

/// The id that registrations of the `shared` token get.
fn hashed() -> String {
    device_id_for_token("shared")
}

/// The account that `device_tokens` names for the `shared` token.
async fn token_owner(repo: &FirestoreRepository) -> Option<String> {
    repo.db()
        .fluent()
        .select()
        .by_id_in("device_tokens")
        .obj::<serde_json::Value>()
        .one(&hashed())
        .await
        .expect("read owner")
        .map(|owner| owner["uid"].as_str().expect("uid").to_owned())
}

async fn insert_raw(repo: &FirestoreRepository, uid: &str, id: &str, doc: serde_json::Value) {
    let parent = repo.db().parent_path("users", uid).expect("parent");
    repo.db()
        .fluent()
        .insert()
        .into("devices")
        .document_id(id)
        .parent(&parent)
        .object(&doc)
        .execute::<serde_json::Value>()
        .await
        .expect("insert");
}

async fn records(repo: &FirestoreRepository) -> Vec<(String, String)> {
    let uids = ["demo-user-a".to_owned(), "demo-user-b".to_owned()];
    repo.list_devices_for_users(&uids)
        .await
        .expect("list")
        .into_iter()
        .map(|d| (d.uid, d.id))
        .collect()
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn registering_removes_older_records_of_the_token() {
    for database in DATABASES {
        let repo = connect(database).await;
        // A record from before ids came from the token.
        let legacy = serde_json::to_value(device("demo-user-a", "random-id")).expect("json");
        insert_raw(&repo, "demo-user-a", "random-id", legacy).await;
        for uid in ["demo-user-a", "demo-user-b"] {
            repo.upsert_device(device(uid, &hashed()))
                .await
                .expect("upsert");
            assert_eq!(
                records(&repo).await,
                [(uid.to_owned(), hashed())],
                "{database}"
            );
        }
    }
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn registrations_at_the_same_time_leave_one_record() {
    for database in DATABASES {
        let repo = connect(database).await;
        for _ in 0..5 {
            let both = async {
                tokio::join!(
                    repo.upsert_device(device("demo-user-a", &hashed())),
                    repo.upsert_device(device("demo-user-b", &hashed())),
                )
            };
            let (a, b) = within("two registrations", both).await;
            a.expect("a");
            b.expect("b");
            assert_eq!(records(&repo).await.len(), 1, "{database}");
        }
    }
}

/// The cleanup of old records needs a query that can fail, for example without
/// its index. A record that cannot be read makes it fail here.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_failed_cleanup_of_old_records_does_not_stop_registration() {
    for database in DATABASES {
        let repo = connect(database).await;
        insert_raw(
            &repo,
            "demo-user-c",
            "broken",
            json!({"fcm_token": "shared"}),
        )
        .await;
        repo.upsert_device(device("demo-user-a", &hashed()))
            .await
            .expect("upsert");
        assert_eq!(
            records(&repo).await,
            [("demo-user-a".to_owned(), hashed())],
            "{database}"
        );
    }
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn deleting_a_registration_forgets_the_owner_of_its_token() {
    for database in DATABASES {
        let repo = connect(database).await;
        repo.upsert_device(device("demo-user-a", &hashed()))
            .await
            .expect("upsert");
        repo.delete_device("demo-user-a", &hashed())
            .await
            .expect("delete");
        assert_eq!(token_owner(&repo).await, None, "{database}");
        assert!(records(&repo).await.is_empty(), "{database}");
    }
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_former_owner_cannot_delete_what_another_account_took_over() {
    for database in DATABASES {
        let repo = connect(database).await;
        for uid in ["demo-user-a", "demo-user-b"] {
            repo.upsert_device(device(uid, &hashed()))
                .await
                .expect("upsert");
        }
        repo.delete_device("demo-user-a", &hashed())
            .await
            .expect("delete");
        assert_eq!(
            token_owner(&repo).await.as_deref(),
            Some("demo-user-b"),
            "{database}"
        );
        assert_eq!(
            records(&repo).await,
            [("demo-user-b".to_owned(), hashed())],
            "{database}"
        );
    }
}
