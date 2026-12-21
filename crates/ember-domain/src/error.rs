use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Domain-level error returned by validation, state-machine, and repository rules.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    #[error("not found: {0}")]
    NotFound(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    /// The signed-in human is not on the allowlist.
    #[error("forbidden: {0}")]
    NotAllowlisted(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("conflict: {0}")]
    Conflict(String),

    /// A person assigned an agent of another project.
    #[error("conflict: {0}")]
    AgentNotInProject(String),

    /// `project_id` cannot be changed.
    #[error("{0}")]
    ProjectFixed(String),

    #[error("{0}")]
    ProjectsDisabled(String),

    /// A person created something without a project while there are several.
    #[error("{0}")]
    ProjectNotChosen(String),

    #[error("{0}")]
    ProjectArchived(String),

    #[error("{0}")]
    ProjectCleanupPending(String),

    #[error("{0}")]
    ProjectIsDefault(String),

    #[error("{0}")]
    ProjectLimit(String),

    #[error("{0}")]
    BackfillRequired(String),

    /// The key hash belongs to another agent.
    #[error("conflict: {0}")]
    KeyInUse(String),

    #[error("max steps exceeded: current {current} reached max {max}")]
    MaxStepsExceeded { current: u32, max: u32 },

    #[error("payload too large: {0}")]
    PayloadTooLarge(String),

    /// The store gave up because of concurrent writes. The same request may
    /// succeed later.
    #[error("busy: {0}")]
    Busy(String),

    /// What enrollment refuses.
    #[error(transparent)]
    Enrollment(#[from] crate::enrollment::EnrollmentError),

    #[error("internal error: {0}")]
    Internal(String),
}

/// Wire format returned by HTTP API error responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub code: String,
    pub message: String,
}

impl DomainError {
    /// Maps the domain error to an HTTP status code.
    pub fn status_code(&self) -> u16 {
        match self {
            Self::NotFound(_) => 404,
            Self::Unauthorized(_) => 401,
            Self::Forbidden(_) | Self::NotAllowlisted(_) | Self::ProjectsDisabled(_) => 403,
            Self::InvalidInput(_) | Self::ProjectFixed(_) => 400,
            Self::Conflict(_)
            | Self::AgentNotInProject(_)
            | Self::KeyInUse(_)
            | Self::MaxStepsExceeded { .. }
            | Self::ProjectNotChosen(_)
            | Self::ProjectArchived(_)
            | Self::ProjectCleanupPending(_)
            | Self::ProjectIsDefault(_)
            | Self::ProjectLimit(_)
            | Self::BackfillRequired(_) => 409,
            Self::PayloadTooLarge(_) => 413,
            Self::Busy(_) => 503,
            Self::Enrollment(refused) => refused.status_code(),
            Self::Internal(_) => 500,
        }
    }

    /// Stable machine-readable error code.
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "NOT_FOUND",
            Self::Unauthorized(_) => "UNAUTHORIZED",
            Self::Forbidden(_) => "FORBIDDEN",
            Self::NotAllowlisted(_) => "NOT_ALLOWLISTED",
            Self::InvalidInput(_) => "INVALID_INPUT",
            Self::Conflict(_) => "CONFLICT",
            Self::AgentNotInProject(_) => "AGENT_NOT_IN_PROJECT",
            Self::ProjectFixed(_) => "PROJECT_FIXED",
            Self::ProjectsDisabled(_) => "PROJECTS_DISABLED",
            Self::ProjectNotChosen(_) => "PROJECT_NOT_CHOSEN",
            Self::ProjectArchived(_) => "PROJECT_ARCHIVED",
            Self::ProjectCleanupPending(_) => "PROJECT_CLEANUP_PENDING",
            Self::ProjectIsDefault(_) => "PROJECT_IS_DEFAULT",
            Self::ProjectLimit(_) => "PROJECT_LIMIT",
            Self::BackfillRequired(_) => "BACKFILL_REQUIRED",
            Self::KeyInUse(_) => "KEY_IN_USE",
            Self::MaxStepsExceeded { .. } => "MAX_STEPS_EXCEEDED",
            Self::PayloadTooLarge(_) => "PAYLOAD_TOO_LARGE",
            Self::Busy(_) => "BUSY",
            Self::Enrollment(refused) => refused.error_code(),
            Self::Internal(_) => "INTERNAL_ERROR",
        }
    }

    /// Converts this error into a serializable API error payload.
    pub fn to_api_body(&self) -> ApiErrorBody {
        ApiErrorBody {
            code: self.error_code().to_owned(),
            message: self.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_codes_and_error_bodies_match_variants() {
        let cases = [
            (DomainError::NotFound("thread".into()), 404, "NOT_FOUND"),
            (
                DomainError::Unauthorized("bad key".into()),
                401,
                "UNAUTHORIZED",
            ),
            (DomainError::Forbidden("not owner".into()), 403, "FORBIDDEN"),
            (
                DomainError::NotAllowlisted("uid".into()),
                403,
                "NOT_ALLOWLISTED",
            ),
            (
                DomainError::InvalidInput("empty".into()),
                400,
                "INVALID_INPUT",
            ),
            (DomainError::Conflict("leased".into()), 409, "CONFLICT"),
            (
                DomainError::MaxStepsExceeded {
                    current: 15,
                    max: 15,
                },
                409,
                "MAX_STEPS_EXCEEDED",
            ),
            (
                DomainError::PayloadTooLarge("too big".into()),
                413,
                "PAYLOAD_TOO_LARGE",
            ),
            (DomainError::Busy("contended".into()), 503, "BUSY"),
            (
                DomainError::Internal("db down".into()),
                500,
                "INTERNAL_ERROR",
            ),
        ];

        for (err, expected_status, expected_code) in cases {
            assert_eq!(err.status_code(), expected_status);
            assert_eq!(err.error_code(), expected_code);
            let body = err.to_api_body();
            assert_eq!(body.code, expected_code);
            assert!(!body.message.is_empty());
        }
    }
}
