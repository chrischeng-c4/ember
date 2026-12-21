//! Projects: the switcher, what each screen shows of them, and links.
//! See `docs/design/projects.md`, section 5.

use ember_domain::{Project, Task, Thread};
use weave::View;

use super::state::WorkspaceState;
use crate::bridge::ApiError;

/// What the address of the page asks to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Link {
    Thread(String),
    Task(String),
    Project(String),
}

/// Number of a new load of the project list.
pub(super) fn begin_projects_load(_state: WorkspaceState) -> u64 {
    0
}

pub(super) fn apply_projects(
    _state: WorkspaceState,
    _seq: u64,
    _reply: Result<Vec<Project>, ApiError>,
) {
}

/// The choice this account made last, before the list is known.
pub(super) fn restore_choice(_state: WorkspaceState, _uid: &str) {}

/// The person chooses a project; `None` is All projects.
pub(super) fn choose(_state: WorkspaceState, _project: Option<String>) {}

/// The project that the screens show; `None` shows every project.
pub(super) fn chosen(_state: WorkspaceState) -> Option<String> {
    None
}

pub(super) fn open_link(_state: WorkspaceState, _link: Link) {}

/// The reply about a linked thread that is not in the list.
pub(super) fn apply_linked_thread(
    _state: WorkspaceState,
    _session: u64,
    _reply: Result<Thread, ApiError>,
) {
}

/// The reply about a linked task that is not in the list.
pub(super) fn apply_linked_task(
    _state: WorkspaceState,
    _session: u64,
    _reply: Result<Task, ApiError>,
) {
}

pub(super) fn render_switcher(_state: WorkspaceState) -> View {
    View::Empty
}
