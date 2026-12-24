//! The dialogs that create, rename and archive a project
//! (`docs/design/projects.md`, sections 5.5 to 5.7 and 9).

use ember_domain::Project;
use serde::Deserialize;
use serde_json::Value;
use weave::View;

use super::state::WorkspaceState;
use crate::bridge::ApiError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DialogKind {
    New,
    Rename(String),
    Archive(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProjectDialog {
    pub(super) kind: DialogKind,
    pub(super) serial: u64,
    /// Gets the focus back when the dialog closes.
    pub(super) opener: String,
    /// The id of the new project, so that a repeat creates no second one.
    pub(super) new_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Phase {
    /// The form, or the confirmation. Nothing is on its way.
    #[default]
    Ready,
    Sending,
    /// `remaining` is `None` before the first answer.
    Archiving {
        cancelled: usize,
        remaining: Option<usize>,
    },
    /// The project is archived, and tasks are still open.
    Stopped {
        cancelled: usize,
        remaining: usize,
    },
    /// The answer got lost, and the project could not be read.
    Unknown,
}

/// A machine that can get the new project.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(super) struct MachineChoice {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) owner_uid: String,
    pub(super) places_used: u32,
    pub(super) max_agents: u32,
    #[serde(default)]
    pub(super) revoked_at: Option<String>,
}

/// The answer of `POST /projects/{id}/archive`.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct ArchiveReply {
    #[serde(flatten)]
    pub(super) project: Project,
    pub(super) cancelled_tasks: usize,
    pub(super) remaining_tasks: usize,
}

/// Whose reply it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Ticket {
    pub(super) session: u64,
    pub(super) serial: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Request {
    pub(super) ticket: Ticket,
    pub(super) method: &'static str,
    pub(super) path: String,
    pub(super) body: Option<Value>,
}

/// What follows an answer of the archive.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Next {
    Nothing,
    Send(Request),
    /// Read the project `id` and its tasks before saying what happened.
    Reread(Ticket, String),
}

pub(super) fn open_new(_state: WorkspaceState, _opener: &str) {}

pub(super) fn open_rename(_state: WorkspaceState, _id: &str, _opener: &str) {}

pub(super) fn open_archive(_state: WorkspaceState, _id: &str, _opener: &str) {}

pub(super) fn continue_archive(
    _state: WorkspaceState,
    _id: &str,
    _opener: &str,
) -> Option<Request> {
    None
}

pub(super) fn close_dialog(_state: WorkspaceState) {}

/// The element was closed. `true` if it has to be opened again.
pub(super) fn dialog_closed(_state: WorkspaceState, _serial: u64) -> bool {
    false
}

pub(super) fn set_name(_state: WorkspaceState, _name: &str) {}

pub(super) fn pick_machine(_state: WorkspaceState, _id: &str, _picked: bool) {}

pub(super) fn apply_machines(
    _state: WorkspaceState,
    _ticket: Ticket,
    _reply: Result<Vec<MachineChoice>, ApiError>,
) {
}

/// What the dialog sends now, if anything.
pub(super) fn begin_submit(_state: WorkspaceState) -> Option<Request> {
    None
}

pub(super) fn apply_created(
    _state: WorkspaceState,
    _ticket: Ticket,
    _reply: Result<Project, ApiError>,
) {
}

pub(super) fn apply_renamed(
    _state: WorkspaceState,
    _ticket: Ticket,
    _reply: Result<Project, ApiError>,
) {
}

pub(super) fn apply_archived(
    _state: WorkspaceState,
    _ticket: Ticket,
    _reply: Result<ArchiveReply, ApiError>,
) -> Next {
    Next::Nothing
}

/// The project and the number of its open tasks, read after a lost answer.
pub(super) fn apply_reread(
    _state: WorkspaceState,
    _ticket: Ticket,
    _reply: Result<(Project, usize), ApiError>,
) {
}

/// Forgets the dialog of a user who signs out.
pub(super) fn reset_dialogs(_state: WorkspaceState) {}

pub(super) fn render_project_dialog(_state: WorkspaceState) -> View {
    View::Empty
}
