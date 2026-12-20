use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use ember_domain::{ArtifactMeta, DomainError};
use serde::Deserialize;
use tokio::fs;
use tokio::sync::RwLock;
use uuid::Uuid;

const GCS_API_BASE: &str = "https://storage.googleapis.com";
const METADATA_TOKEN_URL: &str =
    "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token";

/// Storage abstraction for binary and offloaded text artifacts.
#[async_trait]
pub trait ArtifactStore: Send + Sync {
    async fn put(
        &self,
        filename: &str,
        content_type: &str,
        bytes: &[u8],
        created_by: &str,
        project_id: &str,
    ) -> Result<ArtifactMeta, DomainError>;

    async fn get(&self, artifact_id: &str) -> Result<(ArtifactMeta, Vec<u8>), DomainError>;

    /// The stored metadata, without reading the bytes.
    async fn meta(&self, artifact_id: &str) -> Result<ArtifactMeta, DomainError>;

    async fn signed_download_url(&self, artifact_id: &str) -> Result<Option<String>, DomainError>;
}

mod backfill;

pub use backfill::{FileBackfill, FileList, FileState};

fn validate_artifact_id(artifact_id: &str) -> Result<(), DomainError> {
    if artifact_id.is_empty()
        || !artifact_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(DomainError::InvalidInput(format!(
            "invalid artifact id: {artifact_id}"
        )));
    }
    Ok(())
}

/// Filesystem-backed [`ArtifactStore`] storing `<id>.bin` and `<id>.json` under `<data_dir>/artifacts`.
#[derive(Clone, Debug)]
pub struct LocalArtifactStore {
    root: PathBuf,
}

impl LocalArtifactStore {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self {
            root: data_dir.as_ref().join("artifacts"),
        }
    }

    fn bin_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.bin"))
    }

    fn meta_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.json"))
    }
}

#[async_trait]
impl ArtifactStore for LocalArtifactStore {
    async fn put(
        &self,
        filename: &str,
        content_type: &str,
        bytes: &[u8],
        created_by: &str,
        project_id: &str,
    ) -> Result<ArtifactMeta, DomainError> {
        fs::create_dir_all(&self.root)
            .await
            .map_err(|e| DomainError::Internal(format!("create artifact dir: {e}")))?;

        let id = Uuid::new_v4().to_string();
        let meta = ArtifactMeta {
            id: id.clone(),
            project_id: project_id.to_owned(),
            filename: filename.to_owned(),
            content_type: content_type.to_owned(),
            size_bytes: bytes.len() as u64,
            gcs_uri: None,
            created_by: created_by.to_owned(),
            created_at: Utc::now(),
        };

        let meta_bytes = serde_json::to_vec_pretty(&meta)
            .map_err(|e| DomainError::Internal(format!("serialize artifact meta: {e}")))?;

        fs::write(self.bin_path(&id), bytes)
            .await
            .map_err(|e| DomainError::Internal(format!("write artifact bytes: {e}")))?;
        fs::write(self.meta_path(&id), meta_bytes)
            .await
            .map_err(|e| DomainError::Internal(format!("write artifact meta: {e}")))?;

        Ok(meta)
    }

    async fn meta(&self, artifact_id: &str) -> Result<ArtifactMeta, DomainError> {
        validate_artifact_id(artifact_id)?;
        let meta_bytes =
            fs::read(self.meta_path(artifact_id))
                .await
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => {
                        DomainError::NotFound(format!("artifact {artifact_id}"))
                    }
                    _ => DomainError::Internal(format!("read artifact meta: {e}")),
                })?;
        serde_json::from_slice(&meta_bytes)
            .map_err(|e| DomainError::Internal(format!("parse artifact meta: {e}")))
    }

    async fn get(&self, artifact_id: &str) -> Result<(ArtifactMeta, Vec<u8>), DomainError> {
        let meta = self.meta(artifact_id).await?;
        let bytes = fs::read(self.bin_path(artifact_id))
            .await
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    DomainError::NotFound(format!("artifact {artifact_id}"))
                }
                _ => DomainError::Internal(format!("read artifact bytes: {e}")),
            })?;
        Ok((meta, bytes))
    }

    async fn signed_download_url(&self, artifact_id: &str) -> Result<Option<String>, DomainError> {
        validate_artifact_id(artifact_id)?;
        if !self.meta_path(artifact_id).exists() {
            return Err(DomainError::NotFound(format!("artifact {artifact_id}")));
        }
        Ok(None)
    }
}

#[derive(Clone)]
struct CachedAccessToken {
    token: String,
    expires_at: Instant,
}

#[derive(Deserialize)]
struct MetadataTokenResponse {
    access_token: String,
    expires_in: u64,
}

/// Google Cloud Storage JSON API v1 [`ArtifactStore`] using GCP Metadata Server OAuth2 tokens.
#[derive(Clone)]
pub struct GcsArtifactStore {
    bucket: String,
    /// Another one only in tests.
    api_base: String,
    http: reqwest::Client,
    token_cache: Arc<RwLock<Option<CachedAccessToken>>>,
}

impl GcsArtifactStore {
    pub fn new(bucket: impl Into<String>) -> Self {
        Self {
            bucket: bucket.into(),
            api_base: GCS_API_BASE.to_owned(),
            http: reqwest::Client::new(),
            token_cache: Arc::new(RwLock::new(None)),
        }
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    fn bin_object_name(id: &str) -> String {
        format!("artifacts/{id}.bin")
    }

    fn meta_object_name(id: &str) -> String {
        format!("artifacts/{id}.json")
    }

    async fn access_token(&self) -> Result<String, DomainError> {
        if let Ok(explicit) = std::env::var("EMBER_GCS_ACCESS_TOKEN")
            && !explicit.trim().is_empty()
        {
            return Ok(explicit);
        }

        {
            let guard = self.token_cache.read().await;
            if let Some(cached) = guard.as_ref()
                && cached.expires_at > Instant::now() + Duration::from_secs(30)
            {
                return Ok(cached.token.clone());
            }
        }

        let resp = self
            .http
            .get(METADATA_TOKEN_URL)
            .header("Metadata-Flavor", "Google")
            .send()
            .await
            .map_err(|e| DomainError::Internal(format!("gcs metadata token request: {e}")))?;

        if !resp.status().is_success() {
            return Err(DomainError::Internal(format!(
                "gcs metadata token HTTP {}",
                resp.status()
            )));
        }

        let body: MetadataTokenResponse = resp
            .json()
            .await
            .map_err(|e| DomainError::Internal(format!("gcs metadata token parse: {e}")))?;

        let cached = CachedAccessToken {
            token: body.access_token.clone(),
            expires_at: Instant::now() + Duration::from_secs(body.expires_in),
        };
        *self.token_cache.write().await = Some(cached);
        Ok(body.access_token)
    }

    async fn upload_object(
        &self,
        token: &str,
        object_name: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<(), DomainError> {
        let encoded_name = percent_encode_object(object_name);
        let url = format!(
            "{}/upload/storage/v1/b/{}/o?uploadType=media&name={encoded_name}",
            self.api_base, self.bucket
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(bytes)
            .send()
            .await
            .map_err(|e| DomainError::Internal(format!("gcs upload {object_name}: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(DomainError::Internal(format!(
                "gcs upload {object_name} failed ({status}): {text}"
            )));
        }
        Ok(())
    }

    async fn download_object(
        &self,
        token: &str,
        object_name: &str,
        artifact_id: &str,
    ) -> Result<Vec<u8>, DomainError> {
        let encoded_name = percent_encode_object(object_name);
        let url = format!(
            "{}/storage/v1/b/{}/o/{encoded_name}?alt=media",
            self.api_base, self.bucket
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| DomainError::Internal(format!("gcs download {object_name}: {e}")))?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(DomainError::NotFound(format!("artifact {artifact_id}")));
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(DomainError::Internal(format!(
                "gcs download {object_name} failed ({status}): {text}"
            )));
        }

        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| DomainError::Internal(format!("gcs read bytes: {e}")))
    }
}

fn percent_encode_object(object: &str) -> String {
    object.replace('/', "%2F")
}

#[async_trait]
impl ArtifactStore for GcsArtifactStore {
    async fn put(
        &self,
        filename: &str,
        content_type: &str,
        bytes: &[u8],
        created_by: &str,
        project_id: &str,
    ) -> Result<ArtifactMeta, DomainError> {
        let token = self.access_token().await?;
        let id = Uuid::new_v4().to_string();
        let bin_name = Self::bin_object_name(&id);
        let meta_name = Self::meta_object_name(&id);

        let meta = ArtifactMeta {
            id: id.clone(),
            project_id: project_id.to_owned(),
            filename: filename.to_owned(),
            content_type: content_type.to_owned(),
            size_bytes: bytes.len() as u64,
            gcs_uri: Some(format!("gs://{}/{bin_name}", self.bucket)),
            created_by: created_by.to_owned(),
            created_at: Utc::now(),
        };

        let meta_bytes = serde_json::to_vec(&meta)
            .map_err(|e| DomainError::Internal(format!("serialize artifact meta: {e}")))?;

        self.upload_object(&token, &bin_name, content_type, bytes.to_vec())
            .await?;
        self.upload_object(&token, &meta_name, "application/json", meta_bytes)
            .await?;

        Ok(meta)
    }

    async fn meta(&self, artifact_id: &str) -> Result<ArtifactMeta, DomainError> {
        validate_artifact_id(artifact_id)?;
        let token = self.access_token().await?;
        let meta_bytes = self
            .download_object(&token, &Self::meta_object_name(artifact_id), artifact_id)
            .await?;
        serde_json::from_slice(&meta_bytes)
            .map_err(|e| DomainError::Internal(format!("parse gcs artifact meta: {e}")))
    }

    async fn get(&self, artifact_id: &str) -> Result<(ArtifactMeta, Vec<u8>), DomainError> {
        let meta = self.meta(artifact_id).await?;
        let token = self.access_token().await?;
        let bytes = self
            .download_object(&token, &Self::bin_object_name(artifact_id), artifact_id)
            .await?;
        Ok((meta, bytes))
    }

    async fn signed_download_url(&self, artifact_id: &str) -> Result<Option<String>, DomainError> {
        validate_artifact_id(artifact_id)?;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_artifact_store_roundtrip_and_traversal_guard() {
        let dir = std::env::temp_dir().join(format!("ember-artifacts-test-{}", Uuid::new_v4()));
        let store = LocalArtifactStore::new(&dir);

        let meta = store
            .put(
                "report.txt",
                "text/plain",
                b"hello ember",
                "uid-1",
                "p-atlas",
            )
            .await
            .expect("put artifact");
        assert_eq!(meta.project_id, "p-atlas");
        let stored = fs::read(store.meta_path(&meta.id))
            .await
            .expect("meta file");
        let stored: serde_json::Value = serde_json::from_slice(&stored).expect("json");
        assert_eq!(stored["project_id"], "p-atlas");
        assert_eq!(meta.filename, "report.txt");
        assert_eq!(meta.size_bytes, 11);
        assert!(meta.gcs_uri.is_none());

        let (loaded_meta, bytes) = store.get(&meta.id).await.expect("get artifact");
        assert_eq!(loaded_meta, meta);
        assert_eq!(bytes, b"hello ember");
        assert_eq!(store.signed_download_url(&meta.id).await.unwrap(), None);

        // Path traversal must be rejected.
        assert!(matches!(
            store.get("../secret").await,
            Err(DomainError::InvalidInput(_))
        ));
        assert!(matches!(
            store.get("missing-id").await,
            Err(DomainError::NotFound(_))
        ));

        let _ = fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn local_metadata_without_a_project_reads_as_default() {
        let dir = std::env::temp_dir().join(format!("ember-artifacts-test-{}", Uuid::new_v4()));
        let store = LocalArtifactStore::new(&dir);
        fs::create_dir_all(&store.root).await.expect("dir");
        let old = r#"{"id":"old","filename":"f","content_type":"t","size_bytes":1,
            "created_by":"u","created_at":"2026-01-02T03:04:05Z"}"#;
        fs::write(store.meta_path("old"), old).await.expect("write");

        assert_eq!(store.meta("old").await.expect("meta").project_id, "default");
        let _ = fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn gcs_metadata_names_the_project() {
        let uploads = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = Arc::clone(&uploads);
        let app = axum::Router::new().fallback(move |body: String| {
            let seen = Arc::clone(&seen);
            async move {
                seen.lock().unwrap().push(body);
                "{}"
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move { axum::serve(listener, app).await });

        let mut store = GcsArtifactStore::new("bucket");
        store.api_base = format!("http://{address}");
        *store.token_cache.write().await = Some(CachedAccessToken {
            token: "test".into(),
            expires_at: Instant::now() + Duration::from_secs(600),
        });
        let meta = store
            .put("f.txt", "text/plain", b"bytes", "uid-1", "p-atlas")
            .await
            .expect("put");
        server.abort();

        assert_eq!(meta.project_id, "p-atlas");
        let uploads = uploads.lock().unwrap();
        let stored: serde_json::Value = serde_json::from_str(&uploads[1]).expect("metadata");
        assert_eq!(stored["project_id"], "p-atlas");
    }
}
