use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use ember_domain::{API_KEY_PREFIX, AgentProfile, DomainError};
use ember_infra::FirebaseAuthClaims;

use crate::error::ApiError;
use crate::state::AppState;

/// Authenticated human user extracted from `Authorization: Bearer <firebase_id_token>`.
#[derive(Debug, Clone)]
pub struct HumanUser(pub FirebaseAuthClaims);

impl HumanUser {
    pub fn uid(&self) -> &str {
        &self.0.uid
    }

    pub fn display_name(&self) -> String {
        if let Some(email) = self.0.email.as_deref()
            && !email.trim().is_empty()
        {
            return email.to_owned();
        }
        self.0.uid.clone()
    }
}

impl FromRequestParts<Arc<AppState>> for HumanUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let auth_header = extract_auth_header(&parts.headers);
        let claims = state.human_auth.verify_bearer(auth_header).await?;
        Ok(Self(claims))
    }
}

/// Authenticated agent extracted from `Authorization: Bearer emb_...`.
#[derive(Debug, Clone)]
pub struct AuthedAgent(pub AgentProfile);

impl FromRequestParts<Arc<AppState>> for AuthedAgent {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let auth_header = extract_auth_header(&parts.headers);
        let agent = state
            .agent_auth
            .verify_bearer(state.repo.as_ref(), auth_header)
            .await?;
        Ok(Self(agent))
    }
}

/// Dual-authenticated caller accepting either an agent API key (`emb_...`) or a human Firebase JWT.
#[derive(Debug, Clone)]
pub enum Caller {
    Human(FirebaseAuthClaims),
    Agent(AgentProfile),
}

impl Caller {
    /// Stable identifier for auditing (`uid` for humans, `agent.id` for agents).
    pub fn id(&self) -> &str {
        match self {
            Self::Human(claims) => &claims.uid,
            Self::Agent(agent) => &agent.id,
        }
    }
}

impl FromRequestParts<Arc<AppState>> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let auth_header = extract_auth_header(&parts.headers);
        verify_dual_bearer(state, auth_header).await
    }
}

/// Verifies either an agent API key (`Bearer emb_...`) or a human Firebase JWT.
pub async fn verify_dual_bearer(
    state: &AppState,
    auth_header: Option<&str>,
) -> Result<Caller, ApiError> {
    let raw = auth_header
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::Unauthorized("missing Authorization header".into()))?;

    let is_agent_key = raw.split_once(' ').is_some_and(|(scheme, tok)| {
        scheme.eq_ignore_ascii_case("bearer") && tok.trim().starts_with(API_KEY_PREFIX)
    });

    if is_agent_key {
        let agent = state
            .agent_auth
            .verify_bearer(state.repo.as_ref(), Some(raw))
            .await?;
        Ok(Caller::Agent(agent))
    } else {
        let claims = state.human_auth.verify_bearer(Some(raw)).await?;
        Ok(Caller::Human(claims))
    }
}

/// Verifies caller credentials for `GET /artifacts/{id}`, checking `Authorization` header first
/// and allowing an optional `?token=<bearer>` query parameter fallback for browser `<a href>` links.
pub async fn verify_artifact_caller(
    state: &AppState,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> Result<Caller, ApiError> {
    if let Some(auth_header) = extract_auth_header(headers) {
        return verify_dual_bearer(state, Some(auth_header)).await;
    }

    if let Some(tok) = query_token.map(str::trim).filter(|s| !s.is_empty()) {
        let bearer = if tok
            .split_once(' ')
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        {
            tok.to_owned()
        } else {
            format!("Bearer {tok}")
        };
        return verify_dual_bearer(state, Some(&bearer)).await;
    }

    Err(DomainError::Unauthorized("missing Authorization header".into()).into())
}

fn extract_auth_header(headers: &HeaderMap) -> Option<&str> {
    headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok())
}
