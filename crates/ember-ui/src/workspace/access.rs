//! Whether the signed-in account may use the workspace, and the screens that say it may not.

use weave::View;

use super::state::WorkspaceState;
use crate::bridge::ApiError;

/// Takes the reply of `GET /api/v1/me` that was asked for in `session`.
pub(super) fn apply_access(_state: WorkspaceState, _session: u64, _reply: Result<(), ApiError>) {}

/// Starts a check: marks it as on its way and returns the session that asks.
pub(super) fn begin_check(_state: WorkspaceState) -> u64 {
    0
}

/// The card shown in place of the workspace.
pub(super) fn render_access(_state: WorkspaceState) -> View {
    View::Empty
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
