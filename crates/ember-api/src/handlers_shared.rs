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
    ArtifactMeta, DEFAULT_PROJECT_ID, DomainError, MemoryActor, MemoryEntry, MemoryQuery,
    MemoryScope, PutMemoryRequest,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::Caller;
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
    // `get` yields None when byte 6 is inside a multi-byte character, instead of panicking.
    // A match means the first six bytes are ASCII, so byte 6 is a character boundary.
    if let Some(prefix) = trimmed.get(..6)
        && prefix.eq_ignore_ascii_case("agent:")
    {
        let normalized = format!("agent:{}", &trimmed[6..]);
        return MemoryScope::from_scope_key(&normalized);
    }
    MemoryScope::from_scope_key(trimmed)
}

/// The identity the memory access rules see.
fn memory_actor(caller: &Caller) -> MemoryActor {
    match caller {
        Caller::Human(_) => MemoryActor::Human,
        Caller::Agent(agent) => MemoryActor::Agent(agent.id.clone()),
    }
}

pub async fn list_memories(
    caller: Caller,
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
    let entries = state
        .repo
        .query_memories(&memory_actor(&caller), &query)
        .await?;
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

    // A person's memory goes to General; an agent's own one, and what an agent
    // writes, to the project of that agent. A change keeps the stored project.
    let project_id = match (&caller, &req.scope) {
        (Caller::Agent(agent), _) => agent.project_id.clone(),
        (Caller::Human(_), MemoryScope::Agent(owner)) => match state.repo.get_agent(owner).await {
            Ok(agent) => agent.project_id,
            Err(DomainError::NotFound(_)) => DEFAULT_PROJECT_ID.to_owned(),
            Err(err) => return Err(err.into()),
        },
        (Caller::Human(_), MemoryScope::Shared) => DEFAULT_PROJECT_ID.to_owned(),
    };

    let now = Utc::now();
    let id = req
        .id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let entry = MemoryEntry {
        id,
        project_id,
        scope: req.scope,
        title: title.to_owned(),
        summary: summary.to_owned(),
        tags: req.tags,
        source_thread_id: req.source_thread_id,
        embedding: req.embedding,
        created_by: caller.id().to_owned(),
        created_at: now,
        updated_at: now,
    };

    let saved = state.repo.put_memory(&memory_actor(&caller), entry).await?;
    Ok((StatusCode::CREATED, Json(saved)))
}

pub async fn delete_memory(
    caller: Caller,
    State(state): State<Arc<AppState>>,
    Path(memory_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state
        .repo
        .delete_memory(&memory_actor(&caller), &memory_id)
        .await?;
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

    let project_id = match &caller {
        Caller::Agent(agent) => agent.project_id.as_str(),
        Caller::Human(_) => DEFAULT_PROJECT_ID,
    };
    let meta = state
        .artifacts
        .put(filename, content_type, &body, caller.id(), project_id)
        .await?;
    Ok((StatusCode::CREATED, Json(meta)))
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
    _caller: Caller,
    State(state): State<Arc<AppState>>,
    Path(artifact_id): Path<String>,
) -> Result<Response, ApiError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn is_invalid_input(raw: &str) -> bool {
        matches!(parse_scope_query(raw), Err(DomainError::InvalidInput(_)))
    }

    #[test]
    fn scope_query_accepts_valid_keys_with_case_and_padding() {
        assert_eq!(parse_scope_query("shared").unwrap(), MemoryScope::Shared);
        assert_eq!(
            parse_scope_query("  SHARED \t").unwrap(),
            MemoryScope::Shared
        );
        assert_eq!(
            parse_scope_query("agent:alpha").unwrap(),
            MemoryScope::Agent("alpha".into())
        );
        assert_eq!(
            parse_scope_query("Agent:alpha").unwrap(),
            MemoryScope::Agent("alpha".into())
        );
        assert_eq!(
            parse_scope_query(" AGENT:alpha ").unwrap(),
            MemoryScope::Agent("alpha".into())
        );
    }

    #[test]
    fn scope_query_accepts_non_ascii_and_long_agent_ids() {
        assert_eq!(
            parse_scope_query("agent:中文").unwrap(),
            MemoryScope::Agent("中文".into())
        );
        assert_eq!(
            parse_scope_query("AGENT:🙂").unwrap(),
            MemoryScope::Agent("🙂".into())
        );
        let long = "a".repeat(4096);
        assert_eq!(
            parse_scope_query(&format!("agent:{long}")).unwrap(),
            MemoryScope::Agent(long)
        );
    }

    #[test]
    fn scope_query_rejects_bad_keys_without_panicking() {
        // The sixth byte falls inside a multi-byte character: must not panic.
        assert!(is_invalid_input("abcd中x"));
        assert!(is_invalid_input("abcde中"));
        assert!(is_invalid_input("abcd🙂"));
        assert!(is_invalid_input("中文中文"));
        assert!(is_invalid_input("中"));
        assert!(is_invalid_input("agent"));
        assert!(is_invalid_input("agent:"));
        assert!(is_invalid_input("agent:  "));
        assert!(is_invalid_input("nobody"));
    }
}
