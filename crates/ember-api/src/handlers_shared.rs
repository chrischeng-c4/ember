use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header::{
    CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use ember_domain::{
    ArtifactMeta, DomainError, MemoryEntry, MemoryQuery, MemoryScope, PutMemoryRequest,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::{Caller, verify_artifact_caller};
use crate::error::ApiError;
use crate::state::AppState;

const DEFAULT_ARTIFACT_FILENAME: &str = "artifact.bin";
const DEFAULT_ARTIFACT_CONTENT_TYPE: &str = "application/octet-stream";

// -----------------------------------------------------------------------------
// Memories
// -----------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct RawMemoryQuery {
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

fn parse_scope_query(raw: &str) -> Result<MemoryScope, DomainError> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("shared") {
        return Ok(MemoryScope::Shared);
    }
    if trimmed.len() >= 6 && trimmed[..6].eq_ignore_ascii_case("agent:") {
        let normalized = format!("agent:{}", &trimmed[6..]);
        return MemoryScope::from_scope_key(&normalized);
    }
    MemoryScope::from_scope_key(trimmed)
}

pub async fn list_memories(
    _caller: Caller,
    State(state): State<Arc<AppState>>,
    Query(raw): Query<RawMemoryQuery>,
) -> Result<Json<Vec<MemoryEntry>>, ApiError> {
    let scope = match raw
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => Some(parse_scope_query(s)?),
        None => None,
    };

    let query = MemoryQuery {
        scope,
        q: raw.q,
        tag: raw.tag,
        limit: raw.limit,
    };
    let entries = state.repo.query_memories(&query).await?;
    Ok(Json(entries))
}

pub async fn put_memory(
    caller: Caller,
    State(state): State<Arc<AppState>>,
    Json(req): Json<PutMemoryRequest>,
) -> Result<(StatusCode, Json<MemoryEntry>), ApiError> {
    let title = req.title.trim();
    let summary = req.summary.trim();
    if title.is_empty() || summary.is_empty() {
        return Err(
            DomainError::InvalidInput("memory title and summary must not be empty".into()).into(),
        );
    }

    let now = Utc::now();
    let id = req
        .id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let (created_by, created_at) = match state.repo.get_memory(&id).await {
        Ok(existing) => (existing.created_by, existing.created_at),
        Err(_) => (caller.id().to_owned(), now),
    };

    let entry = MemoryEntry {
        id,
        scope: req.scope,
        title: title.to_owned(),
        summary: summary.to_owned(),
        tags: req.tags,
        source_thread_id: req.source_thread_id,
        embedding: req.embedding,
        created_by,
        created_at,
        updated_at: now,
    };

    let saved = state.repo.put_memory(entry).await?;
    Ok((StatusCode::CREATED, Json(saved)))
}

pub async fn delete_memory(
    _caller: Caller,
    State(state): State<Arc<AppState>>,
    Path(memory_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.repo.delete_memory(&memory_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// -----------------------------------------------------------------------------
// Artifacts
// -----------------------------------------------------------------------------

pub async fn upload_artifact(
    caller: Caller,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<ArtifactMeta>), ApiError> {
    // Clients send non-ASCII names as raw UTF-8, which `HeaderValue::to_str` rejects.
    let filename = headers
        .get("x-filename")
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ARTIFACT_FILENAME);

    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ARTIFACT_CONTENT_TYPE);

    let meta = state
        .artifacts
        .put(filename, content_type, &body, caller.id())
        .await?;
    Ok((StatusCode::CREATED, Json(meta)))
}

#[derive(Debug, Default, Deserialize)]
pub struct ArtifactDownloadQuery {
    #[serde(default)]
    pub token: Option<String>,
}

/// `Content-Disposition` with an ASCII `filename` and the exact name as RFC 5987 `filename*`.
fn attachment_disposition(filename: &str) -> String {
    let mut name: String = filename.chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() {
        name = DEFAULT_ARTIFACT_FILENAME.to_owned();
    }
    let ascii: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' => '_',
            ' '..='~' => c,
            _ => '_',
        })
        .collect();
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

pub async fn download_artifact(
    State(state): State<Arc<AppState>>,
    Path(artifact_id): Path<String>,
    Query(query): Query<ArtifactDownloadQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let _caller = verify_artifact_caller(&state, &headers, query.token.as_deref()).await?;
    let (meta, bytes) = state.artifacts.get(&artifact_id).await?;

    // The uploader controls the stored type and name. Never let a browser render the bytes
    // on this origin: always a generic type, saved as a file, in a sandbox.
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static(DEFAULT_ARTIFACT_CONTENT_TYPE),
    );
    resp_headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp_headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    // Always valid: `attachment_disposition` emits printable ASCII only.
    if let Ok(disposition) = HeaderValue::from_str(&attachment_disposition(&meta.filename)) {
        resp_headers.insert(CONTENT_DISPOSITION, disposition);
    }

    Ok((StatusCode::OK, resp_headers, bytes).into_response())
}
