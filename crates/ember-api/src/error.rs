use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use ember_domain::{DomainError, EnrollmentError};
use serde_json::json;

/// HTTP error wrapper converting [`DomainError`] into JSON responses.
#[derive(Debug)]
pub struct ApiError(pub DomainError);

impl From<DomainError> for ApiError {
    fn from(err: DomainError) -> Self {
        Self(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.0.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut body = self.0.to_api_body();
        if let DomainError::Internal(detail) = &self.0 {
            // Names files, buckets and store resources: for the operator only.
            tracing::error!(error = %detail, "internal error");
            body.message = "internal error".to_owned();
        }
        let mut body = json!(body);
        // What a client needs beyond the code and the message.
        let mut retry_after = None;
        if let DomainError::Enrollment(refused) = &self.0 {
            match refused {
                EnrollmentError::RateLimited {
                    retry_after: after, ..
                } => {
                    retry_after = Some(*after);
                }
                EnrollmentError::CredentialReplaced { renewed_at } => {
                    body["renewed_at"] = json!(renewed_at);
                }
                EnrollmentError::ProjectsChanged {
                    project_ids,
                    projects_version,
                } => {
                    body["project_ids"] = json!(project_ids);
                    body["projects_version"] = json!(projects_version);
                }
                EnrollmentError::RegistrationLimit { retry_after: after } => {
                    retry_after = Some(*after);
                }
                EnrollmentError::KeyMismatch { key_version } => {
                    body["key_version"] = json!(key_version);
                }
                EnrollmentError::AgentRevoked { revoked_by } => {
                    body["revoked_by"] = json!(revoked_by);
                }
                EnrollmentError::ProjectMismatch { project_id } => {
                    body["project_id"] = json!(project_id);
                }
                EnrollmentError::AgentLimit { used, max } => {
                    body["used"] = json!(used);
                    body["max"] = json!(max);
                }
                _ => {}
            }
        }
        let mut response = (status, Json(body)).into_response();
        if let Some(seconds) = retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, seconds.into());
        }
        response
    }
}
