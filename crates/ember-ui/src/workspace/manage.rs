//! Manage projects (`docs/design/projects.md`, sections 5.5 and 5.7).

use ember_domain::Project;
use weave::View;

use super::state::WorkspaceState;
use crate::bridge::ApiError;

/// Shows Manage projects in place of the four screens.
pub(super) fn open_manage(_state: WorkspaceState) {}

/// Marks an unarchive as sent. Gives the session, or `None` if nothing is to be
/// sent.
pub(super) fn begin_unarchive(_state: WorkspaceState, _id: &str) -> Option<u64> {
    None
}

pub(super) fn apply_unarchived(
    _state: WorkspaceState,
    _id: &str,
    _session: u64,
    _reply: Result<Project, ApiError>,
) {
}

/// The number of tasks that an unfinished archive still has open.
pub(super) fn apply_open_left(
    _state: WorkspaceState,
    _session: u64,
    _id: &str,
    _reply: Result<usize, ApiError>,
) {
}

pub(super) fn render_manage(_state: WorkspaceState) -> View {
    View::Empty
}
