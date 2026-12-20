//! What happens to a document between the read and the write of the backfill.
//! Needs the Firestore emulator: `cargo test -p ember-infra -- --ignored`.

use ember_domain::DomainError;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{FirestoreRepository, FirestoreWritePrecondition, written_unless_gone};
use crate::projects::{ContentKind, ProjectStore};

const COLLECTION: &str = "memories";

async fn connect() -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("EMBER_FIRESTORE_DATABASE").unwrap_or("(default)".into());
    let project = format!("demo-bw-{}", &Uuid::new_v4().simple().to_string()[..12]);
    FirestoreRepository::connect(project, &database, Some(&host))
        .await
        .expect("connect")
}

/// Stores `document` as the whole document `id`.
async fn store(repo: &FirestoreRepository, id: &str, document: Value) {
    repo.db
        .fluent()
        .update()
        .in_col(COLLECTION)
        .document_id(id)
        .object(&document)
        .execute::<Value>()
        .await
        .expect("store");
}

async fn stored(repo: &FirestoreRepository, id: &str) -> Option<Value> {
    repo.db
        .fluent()
        .select()
        .by_id_in(COLLECTION)
        .obj::<Value>()
        .one(id)
        .await
        .expect("read")
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_document_deleted_after_it_was_read_is_left_out() {
    let repo = connect().await;
    store(&repo, "gone", json!({"title": "t"})).await;
    store(&repo, "kept", json!({"title": "t"})).await;
    let read_at = repo
        .without_project_since(COLLECTION, "gone")
        .await
        .expect("read")
        .expect("without a project");
    repo.db
        .fluent()
        .delete()
        .from(COLLECTION)
        .document_id("gone")
        .precondition(FirestoreWritePrecondition::Exists(true))
        .execute()
        .await
        .expect("delete");

    // The store refuses the condition; it does not report a missing document.
    let refused = repo
        .write_default_project(COLLECTION, "gone", read_at)
        .await;
    assert!(
        matches!(refused, Err(DomainError::Conflict(_))),
        "{refused:?}"
    );
    // What the retry then does.
    let again = repo.set_default_project(COLLECTION, "gone").await;
    assert_eq!(again, Ok(false));
    assert_eq!(stored(&repo, "gone").await, None, "not created again");

    let ids = ["gone".to_owned(), "kept".to_owned()];
    let written = repo.add_default_project(ContentKind::Memory, &ids).await;
    assert_eq!(written, Ok(1), "the others are still written");
}

/// The write is refused as a conflict, which `add_default_project` retries with
/// a new read.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_document_changed_after_it_was_read_is_read_again() {
    let repo = connect().await;
    for (change, written) in [
        (json!({"title": "new"}), true),
        (json!({"title": "new", "project_id": "p-atlas"}), false),
    ] {
        store(&repo, "m", json!({"title": "old"})).await;
        let read_at = repo
            .without_project_since(COLLECTION, "m")
            .await
            .expect("read")
            .expect("without a project");
        store(&repo, "m", change.clone()).await;

        let refused = repo.write_default_project(COLLECTION, "m", read_at).await;
        assert!(
            matches!(refused, Err(DomainError::Conflict(_))),
            "{refused:?}"
        );

        let again = repo.set_default_project(COLLECTION, "m").await;
        assert_eq!(again, Ok(written));
        let now = stored(&repo, "m").await.expect("document");
        assert_eq!(now["title"], "new");
        assert_eq!(
            now["project_id"],
            if written { "default" } else { "p-atlas" }
        );
    }
}

/// The emulator never answers so; the store may.
#[test]
fn a_write_to_a_missing_document_is_left_out() {
    let gone = Err(DomainError::NotFound("gone".into()));
    assert_eq!(written_unless_gone(gone), Ok(false));
    assert_eq!(written_unless_gone(Ok(())), Ok(true));
    let other = DomainError::Internal("boom".into());
    assert_eq!(written_unless_gone(Err(other.clone())), Err(other));
}
