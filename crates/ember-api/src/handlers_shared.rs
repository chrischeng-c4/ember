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
    ArtifactMeta, DomainError, MemoryActor, MemoryEntry, MemoryQuery, MemoryScope,
    PutMemoryRequest, can_be_document_id, is_registered_agent, same_project,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::Caller;
use crate::error::ApiError;
use crate::input::Body;
use crate::projects::{ProjectFilter, Shown};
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

/// The project of the write of a memory: that of a new entry, and for a change
/// the stored one. Refuses a change in an archived project.
async fn memory_project(
    state: &AppState,
    caller: &Caller,
    scope: &MemoryScope,
    named: Option<&str>,
    existing: Option<&MemoryEntry>,
) -> Result<String, DomainError> {
    let named = named.map(str::trim).filter(|id| !id.is_empty());
    if let Caller::Agent(agent) = caller {
        state.ensure_open(&agent.project_id).await?;
        return Ok(agent.project_id.clone());
    }
    if let Some(entry) = existing {
        if let Some(named) = named {
            state.named_project(named).await?;
        }
        state.ensure_open(&entry.project_id).await?;
        // Its own, so that it stays there also if it is deleted in between.
        return Ok(entry.project_id.clone());
    }
    // The own memory of an agent goes to the project of that agent.
    let owner = match scope {
        MemoryScope::Agent(owner) if can_be_document_id(owner) => {
            match state.repo.get_agent(owner).await {
                Ok(agent) => Some(agent.project_id),
                Err(DomainError::NotFound(_)) => None,
                Err(err) => return Err(err),
            }
        }
        _ => None,
    };
    let Some(owner) = owner else {
        return state.new_content_project(named).await;
    };
    if named.is_some_and(|named| !same_project(named, &owner)) {
        return Err(DomainError::InvalidInput(
            "the memory of an agent is in the project of that agent".into(),
        ));
    }
    state.ensure_open(&owner).await?;
    Ok(owner)
}

/// The identity the memory access rules see.
fn memory_actor(caller: &Caller) -> MemoryActor {
    match caller {
        Caller::Human(_) => MemoryActor::Human,
        Caller::Agent(agent) if is_registered_agent(agent) => MemoryActor::RegisteredAgent {
            id: agent.id.clone(),
            project_id: agent.project_id.clone(),
        },
        Caller::Agent(agent) => MemoryActor::Agent {
            id: agent.id.clone(),
            project_id: agent.project_id.clone(),
        },
    }
}

pub async fn list_memories(
    caller: Caller,
    State(state): State<Arc<AppState>>,
    Query(raw): Query<RawMemoryQuery>,
    Query(filter): Query<ProjectFilter>,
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
    let actor = memory_actor(&caller);
    let entries = match caller {
        // The store shows an agent its own project only.
        Caller::Agent(_) => state.repo.query_memories(&actor, &query).await?,
        Caller::Human(_) => {
            let shown = Shown::read(&state, &filter).await?;
            // The limit counts what is shown.
            let limit = query.limit.unwrap_or(usize::MAX);
            let every = MemoryQuery {
                limit: None,
                ..query
            };
            let mut entries = state.repo.query_memories(&actor, &every).await?;
            entries.retain(|entry| shown.has(&entry.project_id));
            entries.truncate(limit);
            entries
        }
    };
    Ok(Json(entries))
}

pub async fn put_memory(
    caller: Caller,
    State(state): State<Arc<AppState>>,
    Body(req): Body<PutMemoryRequest>,
) -> Result<(StatusCode, Json<MemoryEntry>), ApiError> {
    let title = req.title.trim();
    let summary = req.summary.trim();
    if title.is_empty() || summary.is_empty() {
        return Err(
            DomainError::InvalidInput("memory title and summary must not be empty".into()).into(),
        );
    }

    let actor = memory_actor(&caller);
    let named_id = req
        .id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let existing = match &named_id {
        Some(id) => state.repo.get_memory(id).await?,
        None => None,
    };
    // An agent changes only what it can see, and cannot choose the id of a new
    // entry. The memory is checked before what the request refers to.
    let agent_change = matches!(caller, Caller::Agent(_)) && named_id.is_some();
    if agent_change
        && !existing.as_ref().is_some_and(|entry| actor.can_view(entry))
        && let Some(id) = &named_id
    {
        return Err(DomainError::NotFound(format!("memory {id}")).into());
    }
    let project_id = memory_project(
        &state,
        &caller,
        &req.scope,
        req.project_id.as_deref(),
        existing.as_ref(),
    )
    .await?;
    if let Some(thread_id) = req
        .source_thread_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        // A change keeps the project of the stored entry.
        let own = existing
            .as_ref()
            .map_or(project_id.as_str(), |entry| entry.project_id.as_str());
        let fits = match state.repo.get_thread(thread_id).await {
            Ok(thread) => same_project(&thread.project_id, own),
            Err(DomainError::NotFound(_)) => false,
            Err(err) => return Err(err.into()),
        };
        if !fits {
            return Err(DomainError::InvalidInput(
                "source_thread_id is not a thread of the project of the memory".into(),
            )
            .into());
        }
    }

    let now = Utc::now();
    let id = named_id.unwrap_or_else(|| Uuid::new_v4().to_string());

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

    // A person who names a project: the transaction of the write checks that a
    // stored entry has it.
    let actor = match (&caller, req.project_id.filter(|id| !id.trim().is_empty())) {
        (Caller::Human(_), Some(named)) => MemoryActor::PersonInProject(named.trim().to_owned()),
        _ => actor,
    };
    let saved = if agent_change {
        state.repo.update_memory(&actor, entry).await?
    } else {
        state.repo.put_memory(&actor, entry).await?
    };
    Ok((StatusCode::CREATED, Json(saved)))
}

pub async fn delete_memory(
    caller: Caller,
    State(state): State<Arc<AppState>>,
    Path(memory_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let actor = memory_actor(&caller);
    // An agent reads only here; people may delete in an archived project.
    if let Caller::Agent(agent) = &caller {
        if !(state.repo.get_memory(&memory_id).await?).is_some_and(|e| actor.can_view(&e)) {
            return Err(DomainError::NotFound(format!("memory {memory_id}")).into());
        }
        state.ensure_open(&agent.project_id).await?;
    }
    state.repo.delete_memory(&actor, &memory_id).await?;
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
        Caller::Agent(agent) => {
            state.ensure_open(&agent.project_id).await?;
            agent.project_id.clone()
        }
        Caller::Human(_) => {
            let named = match headers.get("x-ember-project") {
                Some(value) => Some(value.to_str().map_err(|_| {
                    DomainError::InvalidInput("x-ember-project cannot be read".into())
                })?),
                None => None,
            };
            state.new_content_project(named).await?
        }
    };
    let meta = state
        .artifacts
        .put(filename, content_type, &body, caller.id(), &project_id)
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
    caller: Caller,
    State(state): State<Arc<AppState>>,
    Path(artifact_id): Path<String>,
) -> Result<Response, ApiError> {
    // The metadata first: the content of a foreign file is never read.
    if let Caller::Agent(agent) = &caller {
        // Says "not found" for a missing file as before.
        state.artifacts.meta(&artifact_id).await?;
        if state
            .file_for_agent(&artifact_id, agent, &Default::default())
            .await?
            .is_none()
        {
            return Err(DomainError::NotFound(format!("artifact {artifact_id}")).into());
        }
    }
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
