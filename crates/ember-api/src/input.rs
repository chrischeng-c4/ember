//! The one step through which every agent route reads its input
//! (`docs/design/projects.md`, section 4.1, rule 4). An agent never names a
//! project other than its own.
//!
//! The query and the header are checked when the agent is authenticated, a JSON
//! body by [`Body`] and [`OptionalBody`]. An uploaded file is never parsed.

use std::fmt;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequest, Query, Request};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use ember_domain::{DomainError, same_project};
use serde::de::{DeserializeOwned, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use crate::error::ApiError;
use crate::state::AppState;

/// The project of the agent that sends the request.
#[derive(Debug, Clone)]
struct AgentProject(String);

/// `named` is what a request says; `own` the project of the agent.
fn check(named: Option<&str>, own: &str) -> Result<(), ApiError> {
    if named.is_some_and(|named| !named.is_empty() && same_project(named, own)) {
        Ok(())
    } else {
        Err(DomainError::InvalidInput("project_id is not the project of this agent".into()).into())
    }
}

/// Checks the query and the header, and keeps the project for the body.
pub(crate) fn check_agent_request(parts: &mut Parts, own: &str) -> Result<(), ApiError> {
    let Query(query) = Query::<Vec<(String, String)>>::try_from_uri(&parts.uri)
        .map_err(|_| DomainError::InvalidInput("the query cannot be read".into()))?;
    for (name, value) in &query {
        if name == "project_id" {
            check(Some(value), own)?;
        }
    }
    for value in parts.headers.get_all("x-ember-project") {
        check(value.to_str().ok(), own)?;
    }
    parts.extensions.insert(AgentProject(own.to_owned()));
    Ok(())
}

/// Every `project_id` at the top level of a JSON object, with `None` for a
/// value that is not text. Other values are skipped without being built, so
/// neither their depth nor a repeated key hides one.
struct TopLevel(Vec<Option<String>>);

impl<'de> Deserialize<'de> for TopLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(Self(Vec::new()))
    }
}

impl<'de> Visitor<'de> for TopLevel {
    type Value = Self;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self, A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == "project_id" {
                let value = map.next_value::<Box<RawValue>>()?;
                self.0.push(serde_json::from_str(value.get()).ok());
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(self)
    }
}

/// For an agent, looks at the top level of a JSON body before anything else
/// reads it.
async fn checked(request: Request, state: &Arc<AppState>) -> Result<Request, Response> {
    let Some(AgentProject(own)) = request.extensions().get().cloned() else {
        return Ok(request);
    };
    let (parts, body) = request.into_parts();
    let bytes = Bytes::from_request(Request::from_parts(parts.clone(), body), state)
        .await
        .map_err(IntoResponse::into_response)?;
    // A body that is not a JSON object is left to the reader behind this step.
    if let Ok(TopLevel(named)) = serde_json::from_slice(&bytes) {
        for named in named {
            check(named.as_deref(), &own).map_err(IntoResponse::into_response)?;
        }
    }
    Ok(Request::from_parts(parts, axum::body::Body::from(bytes)))
}

/// [`Json`] behind the check.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned> FromRequest<Arc<AppState>> for Body<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &Arc<AppState>) -> Result<Self, Response> {
        let request = checked(request, state).await?;
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(rejection.into_response()),
        }
    }
}

/// `Option<Json>` behind the check.
pub struct OptionalBody<T>(pub Option<T>);

impl<T: DeserializeOwned> FromRequest<Arc<AppState>> for OptionalBody<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &Arc<AppState>) -> Result<Self, Response> {
        let request = checked(request, state).await?;
        match Option::<Json<T>>::from_request(request, state).await {
            Ok(body) => Ok(Self(body.map(|Json(value)| value))),
            Err(rejection) => Err(rejection.into_response()),
        }
    }
}
