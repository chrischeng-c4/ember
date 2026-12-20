//! Filling `project_id` into the metadata of stored files. See
//! `docs/design/projects.md`, section 8.2.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;

use async_trait::async_trait;
use ember_domain::{DEFAULT_PROJECT_ID, DomainError};
use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::fs;

use super::{GcsArtifactStore, LocalArtifactStore, validate_artifact_id};

/// What is below `artifacts/`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FileList {
    /// Ids that have metadata.
    pub ids: Vec<String>,
    /// Content without metadata, from uploads that stopped in the middle.
    pub content_only: usize,
}

/// The state of one metadata object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    /// It names a project.
    Present,
    /// It names none, and nothing was asked to be written.
    Missing,
    /// The field was added now.
    Filled,
    /// It was deleted after it was listed.
    Deleted,
    /// It cannot be read or changed. The reason names no content.
    Unchangeable(String),
}

#[async_trait]
pub trait FileBackfill: Send + Sync {
    /// `local` or `gcs`, for the output.
    fn kind(&self) -> &'static str;

    async fn list_files(&self) -> Result<FileList, DomainError>;

    /// The state of the metadata of `id`. With `write`, adds `project_id` where
    /// it is missing, keeping all other fields.
    async fn fill_project(&self, id: &str, write: bool) -> Result<FileState, DomainError>;
}

/// How often a metadata object that changes under the command is read again.
const ATTEMPTS: u32 = 5;

enum Patch {
    Present,
    /// The metadata with `project_id`; every other value as it was written.
    Add(Vec<u8>),
    Broken,
}

fn add_project(bytes: &[u8]) -> Patch {
    let Ok(mut fields) = serde_json::from_slice::<BTreeMap<String, Box<RawValue>>>(bytes) else {
        return Patch::Broken;
    };
    if let Some(value) = fields.get("project_id") {
        match serde_json::from_str::<Option<String>>(value.get()) {
            Ok(Some(id)) if !id.is_empty() => return Patch::Present,
            Ok(_) => {}
            Err(_) => return Patch::Broken,
        }
    }
    let written = serde_json::value::to_raw_value(DEFAULT_PROJECT_ID).and_then(|id| {
        fields.insert("project_id".to_owned(), id);
        serde_json::to_vec(&fields)
    });
    written.map_or(Patch::Broken, Patch::Add)
}

fn broken() -> FileState {
    FileState::Unchangeable("not a JSON object with a text project_id".into())
}

fn io_error(what: &str, err: &std::io::Error) -> DomainError {
    DomainError::Internal(format!("{what}: {err}"))
}

#[async_trait]
impl FileBackfill for LocalArtifactStore {
    fn kind(&self) -> &'static str {
        "local"
    }

    async fn list_files(&self) -> Result<FileList, DomainError> {
        let mut entries = match fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(FileList::default()),
            Err(err) => return Err(io_error("list files", &err)),
        };
        let mut names = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| io_error("list files", &e))?
        {
            names.extend(entry.file_name().into_string().ok());
        }
        Ok(file_list(names.iter().map(String::as_str)))
    }

    async fn fill_project(&self, id: &str, write: bool) -> Result<FileState, DomainError> {
        validate_artifact_id(id)?;
        let path = self.meta_path(id);
        let bytes = match fs::read(&path).await {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(FileState::Deleted),
            Err(err) => return Ok(FileState::Unchangeable(format!("read: {}", err.kind()))),
        };
        let filled = match add_project(&bytes) {
            Patch::Present => return Ok(FileState::Present),
            Patch::Broken => return Ok(broken()),
            Patch::Add(_) if !write => return Ok(FileState::Missing),
            Patch::Add(filled) => filled,
        };

        Ok(self.replace_metadata(id, filled).await)
    }
}

impl LocalArtifactStore {
    /// Replaces the metadata of `id` through a new file and a rename. One that
    /// was deleted since it was read is not created again. The file system has
    /// no condition on a rename, so this is best effort.
    async fn replace_metadata(&self, id: &str, filled: Vec<u8>) -> FileState {
        let path = self.meta_path(id);
        let temporary = self.root.join(format!("{id}.json.tmp"));
        let replaced = async {
            fs::write(&temporary, filled).await?;
            if !fs::try_exists(&path).await? {
                return Ok(FileState::Deleted);
            }
            fs::rename(&temporary, &path).await?;
            Ok::<_, std::io::Error>(FileState::Filled)
        }
        .await;
        if !matches!(replaced, Ok(FileState::Filled)) {
            let _ = fs::remove_file(&temporary).await;
        }
        replaced.unwrap_or_else(|err| FileState::Unchangeable(format!("write: {}", err.kind())))
    }
}

/// The ids among the names directly below `artifacts/`. Other names are not
/// files of the hub, which could not serve them.
fn file_list<'a>(names: impl Iterator<Item = &'a str>) -> FileList {
    let mut metadata = BTreeSet::new();
    let mut content = BTreeSet::new();
    for name in names {
        let (ids, id) = if let Some(id) = name.strip_suffix(".json") {
            (&mut metadata, id)
        } else if let Some(id) = name.strip_suffix(".bin") {
            (&mut content, id)
        } else {
            continue;
        };
        if validate_artifact_id(id).is_ok() {
            ids.insert(id.to_owned());
        }
    }
    FileList {
        content_only: content.difference(&metadata).count(),
        ids: metadata.into_iter().collect(),
    }
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'-' | b'.' | b'_' | b'~' => char::from(b).to_string(),
            b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

#[derive(Deserialize)]
struct ObjectPage {
    #[serde(default)]
    items: Vec<ObjectName>,
    #[serde(default, rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct ObjectName {
    name: String,
}

#[derive(Deserialize)]
struct ObjectGeneration {
    generation: String,
}

/// The status and the body of an answer. A body of a failure is not read: it
/// can name the account that the command runs as.
async fn send(request: reqwest::RequestBuilder) -> Result<(u16, Vec<u8>), DomainError> {
    // The URL names the bucket.
    let failed =
        |e: reqwest::Error| DomainError::Internal(format!("gcs request: {}", e.without_url()));
    let response = request.send().await.map_err(failed)?;
    let status = response.status();
    if !status.is_success() {
        return Ok((status.as_u16(), Vec::new()));
    }
    let body = response.bytes().await.map_err(failed)?;
    Ok((status.as_u16(), body.to_vec()))
}

fn ok(status: u16) -> bool {
    (200..300).contains(&status)
}

#[async_trait]
impl FileBackfill for GcsArtifactStore {
    fn kind(&self) -> &'static str {
        "gcs"
    }

    async fn list_files(&self) -> Result<FileList, DomainError> {
        let mut names = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let token = self.access_token().await?;
            let mut url = format!(
                "{}/storage/v1/b/{}/o?prefix=artifacts%2F",
                self.api_base, self.bucket
            );
            if let Some(next) = &page_token {
                url = format!("{url}&pageToken={}", percent_encode(next));
            }
            let (status, body) = send(self.http.get(url).bearer_auth(token)).await?;
            if !ok(status) {
                return Err(DomainError::Internal(format!("gcs list: HTTP {status}")));
            }
            let page: ObjectPage = serde_json::from_slice(&body)
                .map_err(|e| DomainError::Internal(format!("gcs list: {e}")))?;
            names.extend(
                page.items
                    .into_iter()
                    .filter_map(|item| item.name.strip_prefix("artifacts/").map(str::to_owned)),
            );
            page_token = page.next_page_token;
            if page_token.is_none() {
                return Ok(file_list(names.iter().map(String::as_str)));
            }
        }
    }

    async fn fill_project(&self, id: &str, write: bool) -> Result<FileState, DomainError> {
        validate_artifact_id(id)?;
        let name = percent_encode(&Self::meta_object_name(id));
        let object = format!("{}/storage/v1/b/{}/o/{name}", self.api_base, self.bucket);
        let upload = format!(
            "{}/upload/storage/v1/b/{}/o?uploadType=media&name={name}",
            self.api_base, self.bucket
        );
        let failed =
            |what: &str, status: u16| Ok(FileState::Unchangeable(format!("{what}: HTTP {status}")));

        for _ in 0..ATTEMPTS {
            let token = self.access_token().await?;
            let (status, body) = send(self.http.get(&object).bearer_auth(&token)).await?;
            if status == 404 {
                return Ok(FileState::Deleted);
            }
            if !ok(status) {
                return failed("read", status);
            }
            let Ok(ObjectGeneration { generation }) = serde_json::from_slice(&body) else {
                return Ok(FileState::Unchangeable("read: no generation".into()));
            };
            let generation = percent_encode(&generation);

            let url = format!("{object}?alt=media&generation={generation}");
            let (status, bytes) = send(self.http.get(url).bearer_auth(&token)).await?;
            // Replaced or deleted since its generation was read.
            if status == 404 {
                continue;
            }
            if !ok(status) {
                return failed("read", status);
            }
            let filled = match add_project(&bytes) {
                Patch::Present => return Ok(FileState::Present),
                Patch::Broken => return Ok(broken()),
                Patch::Add(_) if !write => return Ok(FileState::Missing),
                Patch::Add(filled) => filled,
            };

            let request = self
                .http
                .post(format!("{upload}&ifGenerationMatch={generation}"))
                .bearer_auth(&token)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(filled);
            match send(request).await?.0 {
                status if ok(status) => return Ok(FileState::Filled),
                404 | 412 => {}
                status => return failed("write", status),
            }
        }
        Ok(FileState::Unchangeable(
            "it changed on every attempt".into(),
        ))
    }
}

#[cfg(test)]
#[path = "backfill_tests.rs"]
mod tests;
