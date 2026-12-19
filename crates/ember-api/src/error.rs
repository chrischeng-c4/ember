use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ember_domain::DomainError;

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
        (status, Json(body)).into_response()
    }
}
