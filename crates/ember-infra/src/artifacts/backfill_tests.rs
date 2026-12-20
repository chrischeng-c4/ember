//! Filling in the metadata of files: the local store, and GCS against a fake
//! endpoint on this machine.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use ember_domain::DomainError;
use serde_json::{Value, json};
use tokio::fs;
use uuid::Uuid;

use super::{FileBackfill, FileState};
use crate::artifacts::{ArtifactStore, CachedAccessToken, GcsArtifactStore, LocalArtifactStore};

/// Metadata from before projects, with a field that this version does not know.
const OLD: &str = r#"{"id":"old","filename":"f","content_type":"t","size_bytes":1,
    "created_by":"u","created_at":"2026-01-02T03:04:05Z",
    "later":{"big":123456789012345678901234567890,"precise":0.1000000000000000000001}}"#;

fn assert_filled(stored: &[u8]) {
    let text = std::str::from_utf8(stored).expect("text");
    let value: Value = serde_json::from_str(text).expect("json");
    assert_eq!(value["project_id"], "default");
    assert_eq!(value["id"], "old");
    assert_eq!(value["created_at"], "2026-01-02T03:04:05Z");
    // As they were written, not as this version would write them.
    assert!(text.contains("123456789012345678901234567890"), "{text}");
    assert!(text.contains("0.1000000000000000000001"), "{text}");
}

fn local() -> (LocalArtifactStore, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("ember-backfill-test-{}", Uuid::new_v4()));
    let store = LocalArtifactStore::new(&dir);
    std::fs::create_dir_all(&store.root).expect("dir");
    (store, dir)
}

#[tokio::test]
async fn local_metadata_gets_the_project_and_keeps_the_rest() {
    let (store, dir) = local();
    fs::write(store.meta_path("old"), OLD).await.expect("meta");
    fs::write(store.bin_path("old"), b"x").await.expect("bytes");
    fs::write(store.meta_path("broken"), b"{nope")
        .await
        .expect("meta");
    fs::write(store.bin_path("orphan"), b"y")
        .await
        .expect("bytes");
    let new = store
        .put("n", "t", b"n", "u", "p-atlas")
        .await
        .expect("put");

    let list = store.list_files().await.expect("list");
    let ids: BTreeSet<_> = list.ids.iter().map(String::as_str).collect();
    assert_eq!(ids, BTreeSet::from(["old", "broken", new.id.as_str()]));
    assert_eq!(list.content_only, 1);

    let dry = store.fill_project("old", false).await.expect("dry");
    assert_eq!(dry, FileState::Missing);
    assert_eq!(
        fs::read(store.meta_path("old")).await.expect("read"),
        OLD.as_bytes()
    );

    assert_eq!(
        store.fill_project("old", true).await.expect("fill"),
        FileState::Filled
    );
    assert_eq!(
        store.fill_project("old", true).await.expect("fill"),
        FileState::Present
    );
    assert_eq!(
        store.fill_project(&new.id, true).await.expect("fill"),
        FileState::Present
    );
    assert_filled(&fs::read(store.meta_path("old")).await.expect("read"));
    assert_eq!(store.get("old").await.expect("get").1, b"x");

    let state = store.fill_project("broken", true).await.expect("broken");
    assert!(matches!(state, FileState::Unchangeable(_)), "{state:?}");
    // No temporary file is left.
    assert_eq!(store.list_files().await.expect("list").ids.len(), 3);
    assert_eq!(std::fs::read_dir(&store.root).expect("dir").count(), 6);
    let _ = fs::remove_dir_all(&dir).await;
}

#[tokio::test]
async fn local_files_that_are_gone_stay_gone() {
    let (store, dir) = local();
    assert_eq!(
        store.fill_project("gone", true).await.expect("fill"),
        FileState::Deleted
    );
    assert!(!store.meta_path("gone").exists());

    // Metadata whose content is gone is filled, and its download is still 404.
    fs::write(store.meta_path("old"), OLD).await.expect("meta");
    assert_eq!(
        store.fill_project("old", true).await.expect("fill"),
        FileState::Filled
    );
    assert!(matches!(
        store.get("old").await,
        Err(DomainError::NotFound(_))
    ));
    let _ = fs::remove_dir_all(&dir).await;
}

/// Metadata whose `project_id` names nothing.
fn without_a_project(value: &str) -> String {
    OLD.replacen('{', &format!("{{\"project_id\":{value},"), 1)
}

const NOTHING: [&str; 2] = ["\"\"", "null"];

#[tokio::test]
async fn local_metadata_with_an_empty_or_null_project_is_filled() {
    let (store, dir) = local();
    for value in NOTHING {
        fs::write(store.meta_path("old"), without_a_project(value))
            .await
            .expect("meta");
        let dry = store.fill_project("old", false).await.expect("dry");
        assert_eq!(dry, FileState::Missing, "{value}");
        let filled = store.fill_project("old", true).await.expect("fill");
        assert_eq!(filled, FileState::Filled, "{value}");
        assert_filled(&fs::read(store.meta_path("old")).await.expect("read"));
    }
    let _ = fs::remove_dir_all(&dir).await;
}

#[tokio::test]
async fn gcs_metadata_with_an_empty_or_null_project_is_filled() {
    for value in NOTHING {
        let bucket = old_bucket();
        bucket
            .lock()
            .unwrap()
            .put(META, without_a_project(value).as_bytes());
        let store = gcs(Arc::clone(&bucket)).await;
        let dry = store.fill_project("old", false).await.expect("dry");
        assert_eq!(dry, FileState::Missing, "{value}");
        let filled = store.fill_project("old", true).await.expect("fill");
        assert_eq!(filled, FileState::Filled, "{value}");
        assert_filled(&bucket.lock().unwrap().objects[META].1);
    }
}

/// The file is deleted after it was read, before it is replaced.
#[tokio::test]
async fn local_metadata_deleted_before_the_write_is_not_created_again() {
    let (store, dir) = local();
    let state = store.replace_metadata("gone", b"{}".to_vec()).await;
    assert_eq!(state, FileState::Deleted);
    assert_eq!(std::fs::read_dir(&store.root).expect("dir").count(), 0);
    let _ = fs::remove_dir_all(&dir).await;
}

#[tokio::test]
async fn a_failed_gcs_request_does_not_name_the_bucket() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address");
    let mut store = gcs(Shared::default()).await;
    store.api_base = format!("http://{closed}");
    store.bucket = "private-bucket-name".into();

    let listed = store.list_files().await.expect_err("list");
    let filled = store.fill_project("old", true).await.expect_err("fill");
    for error in [listed, filled] {
        let text = error.to_string();
        assert!(!text.contains("private-bucket-name"), "{text}");
        assert!(!text.contains("http://"), "{text}");
    }
}

#[tokio::test]
async fn each_file_store_has_its_kind() {
    assert_eq!(LocalArtifactStore::new("x").kind(), "local");
    assert_eq!(GcsArtifactStore::new("x").kind(), "gcs");
}

#[tokio::test]
async fn a_local_store_without_files_is_empty() {
    let store = LocalArtifactStore::new(std::env::temp_dir().join(Uuid::new_v4().to_string()));
    assert_eq!(store.list_files().await.expect("list"), Default::default());
}

/// What happens to an object right after its bytes were read, once.
enum Then {
    Delete,
    Replace(Vec<u8>),
}

#[derive(Default)]
struct Bucket {
    objects: BTreeMap<String, (u64, Vec<u8>)>,
    last_generation: u64,
    then: BTreeMap<String, Then>,
    read_only: BTreeSet<String>,
    uploads: Vec<String>,
}

impl Bucket {
    fn put(&mut self, name: &str, bytes: &[u8]) {
        self.last_generation += 1;
        self.objects
            .insert(name.to_owned(), (self.last_generation, bytes.to_vec()));
    }
}

type Shared = Arc<Mutex<Bucket>>;

async fn serve(State(bucket): State<Shared>, method: Method, uri: Uri, body: Bytes) -> Response {
    let query: BTreeMap<String, String> = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.replace("%2F", "/")))
        .collect();
    let mut bucket = bucket.lock().unwrap();
    let path = uri.path();

    if method == Method::POST {
        let name = query["name"].clone();
        if bucket.read_only.contains(&name) {
            let body = "robot@example.com does not have storage.objects.create access";
            return (StatusCode::FORBIDDEN, body).into_response();
        }
        let live = bucket
            .objects
            .get(&name)
            .map_or(0, |(generation, _)| *generation);
        if query.get("ifGenerationMatch").map(String::as_str) != Some(live.to_string().as_str()) {
            return StatusCode::PRECONDITION_FAILED.into_response();
        }
        bucket.uploads.push(name.clone());
        bucket.put(&name, &body);
        return "{}".into_response();
    }

    if path == "/storage/v1/b/bucket/o" {
        // Two names on each page.
        let after = query.get("pageToken").cloned().unwrap_or_default();
        let names: Vec<_> = bucket
            .objects
            .keys()
            .filter(|name| name.starts_with(&query["prefix"]) && **name > after)
            .cloned()
            .collect();
        let page: Vec<_> = names.iter().take(2).cloned().collect();
        let mut answer = json!({
            "items": page.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
        });
        if names.len() > page.len() {
            answer["nextPageToken"] = json!(page.last());
        }
        return axum::Json(answer).into_response();
    }

    let name = path
        .strip_prefix("/storage/v1/b/bucket/o/")
        .expect("object path")
        .replace("%2F", "/");
    let Some((generation, bytes)) = bucket.objects.get(&name).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if query.get("alt").map(String::as_str) != Some("media") {
        return axum::Json(json!({"generation": generation.to_string()})).into_response();
    }
    if query
        .get("generation")
        .is_some_and(|wanted| *wanted != generation.to_string())
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    match bucket.then.remove(&name) {
        Some(Then::Delete) => {
            bucket.objects.remove(&name);
        }
        Some(Then::Replace(new)) => bucket.put(&name, &new),
        None => {}
    }
    bytes.into_response()
}

async fn gcs(bucket: Shared) -> GcsArtifactStore {
    let app = axum::Router::new().fallback(serve).with_state(bucket);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move { axum::serve(listener, app).await });
    let mut store = GcsArtifactStore::new("bucket");
    store.api_base = format!("http://{address}");
    *store.token_cache.write().await = Some(CachedAccessToken {
        token: "test".into(),
        expires_at: Instant::now() + Duration::from_secs(600),
    });
    store
}

fn old_bucket() -> Shared {
    let bucket = Shared::default();
    {
        let mut b = bucket.lock().unwrap();
        b.put("artifacts/old.json", OLD.as_bytes());
        b.put("artifacts/old.bin", b"x");
    }
    bucket
}

const META: &str = "artifacts/old.json";

#[tokio::test]
async fn gcs_lists_every_page() {
    let bucket = old_bucket();
    {
        let mut b = bucket.lock().unwrap();
        for name in ["a.json", "a.bin", "b.json", "orphan.bin"] {
            b.put(&format!("artifacts/{name}"), b"{}");
        }
        b.put("elsewhere/c.json", b"{}");
    }
    let list = gcs(bucket).await.list_files().await.expect("list");
    assert_eq!(list.ids, ["a", "b", "old"]);
    assert_eq!(list.content_only, 1);
}

#[tokio::test]
async fn gcs_metadata_gets_the_project_and_keeps_the_rest() {
    let bucket = old_bucket();
    let store = gcs(Arc::clone(&bucket)).await;

    assert_eq!(
        store.fill_project("old", false).await.expect("dry"),
        FileState::Missing
    );
    assert!(bucket.lock().unwrap().uploads.is_empty());
    assert_eq!(
        store.fill_project("old", true).await.expect("fill"),
        FileState::Filled
    );
    assert_eq!(
        store.fill_project("old", true).await.expect("fill"),
        FileState::Present
    );

    let b = bucket.lock().unwrap();
    assert_eq!(b.uploads, [META], "the content is never written");
    assert_filled(&b.objects[META].1);
    assert_eq!(b.objects["artifacts/old.bin"].1, b"x");
}

#[tokio::test]
async fn gcs_reads_again_when_the_generation_changed() {
    let bucket = old_bucket();
    let changed = OLD.replace(r#""filename":"f""#, r#""filename":"renamed""#);
    bucket
        .lock()
        .unwrap()
        .then
        .insert(META.into(), Then::Replace(changed.into_bytes()));
    let store = gcs(Arc::clone(&bucket)).await;

    assert_eq!(
        store.fill_project("old", true).await.expect("fill"),
        FileState::Filled
    );
    let b = bucket.lock().unwrap();
    let stored: Value = serde_json::from_slice(&b.objects[META].1).expect("json");
    assert_eq!(
        (&stored["filename"], &stored["project_id"]),
        (&json!("renamed"), &json!("default"))
    );
}

#[tokio::test]
async fn gcs_never_creates_deleted_metadata_again() {
    let bucket = old_bucket();
    // Deleted after it was read, before it is replaced.
    bucket
        .lock()
        .unwrap()
        .then
        .insert(META.into(), Then::Delete);
    let store = gcs(Arc::clone(&bucket)).await;
    assert_eq!(
        store.fill_project("old", true).await.expect("fill"),
        FileState::Deleted
    );
    // Deleted between the listing and the read.
    assert_eq!(
        store.fill_project("old", true).await.expect("fill"),
        FileState::Deleted
    );
    assert!(!bucket.lock().unwrap().objects.contains_key(META));
}

#[tokio::test]
async fn gcs_fills_metadata_whose_content_is_gone() {
    let bucket = old_bucket();
    bucket.lock().unwrap().objects.remove("artifacts/old.bin");
    let store = gcs(Arc::clone(&bucket)).await;
    assert_eq!(
        store.fill_project("old", true).await.expect("fill"),
        FileState::Filled
    );
    assert!(matches!(
        store.get("old").await,
        Err(DomainError::NotFound(_))
    ));
}

#[tokio::test]
async fn gcs_reports_a_file_that_cannot_be_written() {
    let bucket = old_bucket();
    bucket.lock().unwrap().read_only.insert(META.into());
    let store = gcs(Arc::clone(&bucket)).await;
    let state = store.fill_project("old", true).await.expect("fill");
    // The answer of the service names the account: it is not passed on.
    assert_eq!(state, FileState::Unchangeable("write: HTTP 403".into()));
}
