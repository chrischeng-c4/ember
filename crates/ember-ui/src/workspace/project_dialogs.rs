//! The dialogs that create, rename and archive a project
//! (`docs/design/projects.md`, sections 5.5 to 5.7 and 9).

use std::collections::BTreeSet;

use ember_domain::{
    AgentStatus, DEFAULT_PROJECT_ID, OPEN_TASK_STATUSES, Project, ProjectStatus, clean_name,
    project_slug_candidates,
};
use serde::Deserialize;
use serde_json::{Value, json};
use weave::{View, el, view};
use weave_surface::{
    DialogOptions, MaterialSymbol, TextFieldOptions, WeaveHandler, dialog, text_field,
};

use super::projects::{load_projects, store_project};
use super::shared::{failure_message, form_alert};
use super::state::WorkspaceState;
use crate::bridge::{self, ApiError, encode_uri_component};
use crate::reactive::reactive_slot;

const DIALOG_ID: &str = "ember-project-dialog";
const NAME_ID: &str = "ember-project-name";
const CANCEL_ID: &str = "ember-project-cancel";
const ACCEPT_ID: &str = "ember-project-accept";
const TITLE_ID: &str = "ember-screen-title";
const MAX_NAME_CHARS: usize = 64;
const LIMIT: &str = "There are 100 active projects. Archive one to create another.";
const NOT_ARCHIVED: &str = "Could not archive the project. Nothing was changed. Try again.";
const NOT_CHECKED: &str = "Could not check whether the project was archived.";
const MADE_ALREADY: &str =
    "This project was created already. Close this dialog and check Manage projects.";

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

/// What the archive dialog is drawn from. The counts of a running archive are not
/// part of it, so that an answer changes texts and keeps the live region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Ready,
    Sending,
    Archiving,
    Stopped { remaining: usize },
    Unknown,
}

impl Phase {
    pub(super) fn step(&self) -> Step {
        match self {
            Phase::Ready => Step::Ready,
            Phase::Sending => Step::Sending,
            Phase::Archiving { .. } => Step::Archiving,
            Phase::Stopped { remaining, .. } => Step::Stopped {
                remaining: *remaining,
            },
            Phase::Unknown => Step::Unknown,
        }
    }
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

#[derive(Deserialize)]
struct MachineList {
    machines: Vec<MachineChoice>,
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

// -----------------------------------------------------------------------------
// Opening and closing
// -----------------------------------------------------------------------------

fn open(state: WorkspaceState, kind: DialogKind, opener: &str) -> Ticket {
    let serial = state.dialog_serial.0.get_untracked() + 1;
    state.dialog_serial.1.set(serial);
    state.dialog_phase.1.set(Phase::Ready);
    state.dialog_error.1.set(None);
    state.dialog_seq.1.set(None);
    state.dialog_cancelled.1.set(0);
    let base = match &kind {
        DialogKind::Archive(id) => find(state, id).map_or(0, |p| p.archive_seq),
        DialogKind::New | DialogKind::Rename(_) => 0,
    };
    state.dialog_base.1.set(base);
    state.machines.1.set(Vec::new());
    state.machines_picked.1.set(BTreeSet::new());
    let new_id = if kind == DialogKind::New {
        uuid::Uuid::new_v4().to_string()
    } else {
        String::new()
    };
    state.dialog.1.set(Some(ProjectDialog {
        kind,
        serial,
        opener: opener.to_owned(),
        new_id,
    }));
    Ticket {
        session: state.session.0.get_untracked(),
        serial,
    }
}

fn find(state: WorkspaceState, id: &str) -> Option<Project> {
    state
        .projects
        .0
        .with_untracked(|list| list.iter().find(|p| p.id == id).cloned())
}

fn name_of(state: WorkspaceState, id: &str) -> String {
    find(state, id).map_or_else(|| id.to_owned(), |p| p.name)
}

pub(super) fn open_new(state: WorkspaceState, opener: &str) {
    state.dialog_name.1.set(String::new());
    let ticket = open(state, DialogKind::New, opener);
    bridge::spawn_local(async move {
        let reply = bridge::api_get::<MachineList>("/api/v1/machines").await;
        apply_machines(state, ticket, reply.map(|list| list.machines));
    });
}

pub(super) fn open_rename(state: WorkspaceState, id: &str, opener: &str) {
    let Some(project) = find(state, id) else {
        return;
    };
    state.dialog_name.1.set(project.name);
    open(state, DialogKind::Rename(id.to_owned()), opener);
}

pub(super) fn open_archive(state: WorkspaceState, id: &str, opener: &str) {
    if id == DEFAULT_PROJECT_ID || find(state, id).is_none() {
        return;
    }
    open(state, DialogKind::Archive(id.to_owned()), opener);
}

/// "Continue archiving": the dialog with the progress, and its first request.
pub(super) fn continue_archive(state: WorkspaceState, id: &str, opener: &str) -> Option<Request> {
    let project = find(state, id)?;
    if project.status != ProjectStatus::Archived || !project.cleanup_pending {
        return None;
    }
    open(state, DialogKind::Archive(id.to_owned()), opener);
    state.dialog_seq.1.set(Some(project.archive_seq));
    begin_submit(state)
}

/// Takes the dialog away without moving the focus, as when the screen changes.
pub(super) fn drop_dialog(state: WorkspaceState) {
    if state.dialog.0.with_untracked(Option::is_none) {
        return;
    }
    state.dialog.1.set(None);
    state.dialog_phase.1.set(Phase::Ready);
    state.dialog_error.1.set(None);
}

pub(super) fn close_dialog(state: WorkspaceState) {
    let Some(shown) = state.dialog.0.get_untracked() else {
        return;
    };
    // What became of the project is not known: the list will tell.
    if state.dialog_phase.0.get_untracked() == Phase::Unknown {
        load_projects(state);
    }
    drop_dialog(state);
    // The button is gone when the project has moved to another list.
    bridge::focus_or(&shown.opener, TITLE_ID);
}

/// A request is out that the person cannot walk away from: a new or new-named
/// project, or an archive that has not answered yet.
fn held(kind: &DialogKind, phase: &Phase) -> bool {
    match phase {
        Phase::Sending => !matches!(kind, DialogKind::Archive(_)),
        Phase::Archiving { remaining, .. } => remaining.is_none(),
        Phase::Ready | Phase::Stopped { .. } | Phase::Unknown => false,
    }
}

fn is_held(state: WorkspaceState) -> bool {
    let phase = state.dialog_phase.0.get_untracked();
    state
        .dialog
        .0
        .with_untracked(|d| d.as_ref().is_some_and(|d| held(&d.kind, &phase)))
}

/// Cancel, Close and the close button of the phone.
fn leave(state: WorkspaceState) {
    if !is_held(state) {
        close_dialog(state);
    }
}

/// The element was closed. `true` if it has to be opened again.
pub(super) fn dialog_closed(state: WorkspaceState, serial: u64) -> bool {
    if current(state, serial).is_none() {
        return false;
    }
    if is_held(state) {
        return true;
    }
    close_dialog(state);
    false
}

/// Forgets the dialog of a user who signs out.
pub(super) fn reset_dialogs(state: WorkspaceState) {
    drop_dialog(state);
    state.dialog_name.1.set(String::new());
    state.dialog_seq.1.set(None);
    state.machines.1.set(Vec::new());
    state.machines_picked.1.set(BTreeSet::new());
}

/// The open dialog, if it is the one with this number.
fn current(state: WorkspaceState, serial: u64) -> Option<ProjectDialog> {
    state
        .dialog
        .0
        .get_untracked()
        .filter(|d| d.serial == serial)
}

fn same_user(state: WorkspaceState, ticket: Ticket) -> bool {
    ticket.session == state.session.0.get_untracked()
}

// -----------------------------------------------------------------------------
// What the person types
// -----------------------------------------------------------------------------

pub(super) fn set_name(state: WorkspaceState, name: &str) {
    state.dialog_name.1.set(name.to_owned());
    if state.dialog_error.0.with_untracked(Option::is_some) {
        state.dialog_error.1.set(None);
    }
}

pub(super) fn pick_machine(state: WorkspaceState, id: &str, picked: bool) {
    state.machines_picked.1.update(|set| {
        if picked {
            set.insert(id.to_owned());
        } else {
            set.remove(id);
        }
    });
}

pub(super) fn apply_machines(
    state: WorkspaceState,
    ticket: Ticket,
    reply: Result<Vec<MachineChoice>, ApiError>,
) {
    if !same_user(state, ticket) || current(state, ticket.serial).is_none() {
        return;
    }
    // Without them the block is left out, and nothing is said.
    let Ok(mut list) = reply else {
        return;
    };
    let uid = state
        .auth_user
        .0
        .with_untracked(|u| u.as_ref().map(|u| u.uid.clone()));
    list.retain(|m| m.revoked_at.is_none() && Some(&m.owner_uid) == uid.as_ref());
    state.machines.1.set(list);
}

// -----------------------------------------------------------------------------
// Sending
// -----------------------------------------------------------------------------

fn name_error(raw: &str) -> &'static str {
    if raw.trim().chars().count() > MAX_NAME_CHARS {
        "A name can have up to 64 characters."
    } else {
        "Project name is required."
    }
}

fn path(id: &str) -> String {
    format!("/api/v1/projects/{}", encode_uri_component(id))
}

/// What the dialog sends now, if anything.
pub(super) fn begin_submit(state: WorkspaceState) -> Option<Request> {
    let shown = state.dialog.0.get_untracked()?;
    let phase = state.dialog_phase.0.get_untracked();
    let ticket = Ticket {
        session: state.session.0.get_untracked(),
        serial: shown.serial,
    };
    let request = |method, path, body| Request {
        ticket,
        method,
        path,
        body,
    };
    if let DialogKind::Archive(id) = &shown.kind {
        let seq = state.dialog_seq.0.get_untracked();
        let archive = || {
            let body = seq.map(|seq| json!({ "archive_seq": seq }));
            request("POST", format!("{}/archive", path(id)), body)
        };
        let (next, sent) = match phase {
            Phase::Ready => (
                Phase::Archiving {
                    cancelled: 0,
                    remaining: None,
                },
                archive(),
            ),
            Phase::Stopped {
                cancelled,
                remaining,
            } => (
                Phase::Archiving {
                    cancelled,
                    remaining: Some(remaining),
                },
                archive(),
            ),
            Phase::Unknown => (Phase::Sending, request("GET", path(id), None)),
            Phase::Sending | Phase::Archiving { .. } => return None,
        };
        state.clear_error();
        state.dialog_error.1.set(None);
        state.dialog_phase.1.set(next);
        return Some(sent);
    }
    if phase != Phase::Ready {
        return None;
    }
    let raw = state.dialog_name.0.get_untracked();
    let Ok(name) = clean_name(&raw) else {
        state.dialog_error.1.set(Some(name_error(&raw).to_owned()));
        return None;
    };
    let sent = match &shown.kind {
        DialogKind::New => {
            let picked = state.machines_picked.0.get_untracked();
            let machines: Vec<String> = state.machines.0.with_untracked(|list| {
                list.iter()
                    .filter(|m| picked.contains(&m.id))
                    .map(|m| m.id.clone())
                    .collect()
            });
            request(
                "POST",
                "/api/v1/projects".to_owned(),
                Some(json!({"id": shown.new_id, "name": name, "machine_ids": machines})),
            )
        }
        DialogKind::Rename(id) => request("PATCH", path(id), Some(json!({ "name": name }))),
        DialogKind::Archive(_) => return None,
    };
    state.clear_error();
    state.dialog_error.1.set(None);
    state.dialog_phase.1.set(Phase::Sending);
    Some(sent)
}

/// Sends what the dialog asks for, and goes on as the answers say.
pub(super) fn send(state: WorkspaceState, request: Request) {
    bridge::spawn_local(async move {
        let Some(kind) = current(state, request.ticket.serial).map(|d| d.kind) else {
            return;
        };
        let body = request.body.as_ref();
        match kind {
            DialogKind::New => {
                let reply = bridge::api_request(request.method, &request.path, body).await;
                apply_created(state, request.ticket, reply);
            }
            DialogKind::Rename(_) => {
                let reply = bridge::api_request(request.method, &request.path, body).await;
                apply_renamed(state, request.ticket, reply);
            }
            DialogKind::Archive(id) if request.method == "GET" => {
                reread(state, request.ticket, &id).await;
            }
            DialogKind::Archive(_) => {
                let mut request = request;
                loop {
                    let reply =
                        bridge::api_request(request.method, &request.path, request.body.as_ref())
                            .await;
                    match apply_archived(state, request.ticket, reply) {
                        Next::Nothing => break,
                        Next::Send(next) => request = next,
                        Next::Reread(ticket, id) => {
                            reread(state, ticket, &id).await;
                            break;
                        }
                    }
                }
            }
        }
    });
}

async fn reread(state: WorkspaceState, ticket: Ticket, id: &str) {
    let project = bridge::api_get::<Project>(&path(id)).await;
    let reply = match project {
        Ok(project) => {
            let uri = format!("/api/v1/tasks?project_id={}", encode_uri_component(id));
            bridge::api_get::<Vec<ember_domain::Task>>(&uri)
                .await
                .map(|tasks| {
                    let open = tasks
                        .iter()
                        .filter(|t| OPEN_TASK_STATUSES.contains(&t.status))
                        .count();
                    (project, open)
                })
        }
        Err(err) => Err(err),
    };
    apply_reread(state, ticket, reply);
}

fn submit(state: WorkspaceState) {
    if let Some(request) = begin_submit(state) {
        send(state, request);
    }
}

// -----------------------------------------------------------------------------
// The answers
// -----------------------------------------------------------------------------

/// A failure of the open form: in the dialog, which covers the banners.
fn form_failed(state: WorkspaceState, ticket: Ticket, message: String) {
    if current(state, ticket.serial).is_some() {
        state.dialog_phase.1.set(Phase::Ready);
        state.dialog_error.1.set(Some(message));
    } else {
        state.set_error(message);
    }
}

fn refusal(what: &str, err: &ApiError) -> String {
    if err.code == "PROJECT_LIMIT" {
        LIMIT.to_owned()
    } else {
        failure_message(what, err)
    }
}

pub(super) fn apply_created(
    state: WorkspaceState,
    ticket: Ticket,
    reply: Result<Project, ApiError>,
) {
    if !same_user(state, ticket) {
        return;
    }
    match reply {
        Ok(project) => {
            let name = project.name.clone();
            store_project(state, project);
            if current(state, ticket.serial).is_some() {
                close_dialog(state);
                state.set_notice(format!("{name} was created."));
            }
        }
        // An earlier try got through, with another name or other machines.
        Err(err) if err.code == "CONFLICT" => {
            load_projects(state);
            form_failed(state, ticket, MADE_ALREADY.to_owned());
        }
        Err(err) => form_failed(state, ticket, refusal("Create project", &err)),
    }
}

pub(super) fn apply_renamed(
    state: WorkspaceState,
    ticket: Ticket,
    reply: Result<Project, ApiError>,
) {
    if !same_user(state, ticket) {
        return;
    }
    match reply {
        Ok(project) => {
            store_project(state, project);
            if current(state, ticket.serial).is_some() {
                close_dialog(state);
            }
        }
        Err(err) => form_failed(state, ticket, refusal("Rename project", &err)),
    }
}

fn cancelled_text(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => " 1 task was cancelled.".to_owned(),
        n => format!(" {n} tasks were cancelled."),
    }
}

fn finished(state: WorkspaceState, name: &str, cancelled: usize) {
    close_dialog(state);
    state.set_notice(format!("{name} is archived.{}", cancelled_text(cancelled)));
}

fn changed_by_somebody(state: WorkspaceState, id: &str) {
    let name = name_of(state, id);
    close_dialog(state);
    load_projects(state);
    state.set_error(format!(
        "Archiving stopped. Somebody else changed {name} in the meantime."
    ));
}

/// The open tasks that the last answer to this dialog counted.
fn last_remaining(state: WorkspaceState) -> Option<usize> {
    match state.dialog_phase.0.get_untracked() {
        Phase::Archiving { remaining, .. } => remaining,
        Phase::Stopped { remaining, .. } => Some(remaining),
        Phase::Ready | Phase::Sending | Phase::Unknown => None,
    }
}

pub(super) fn apply_archived(
    state: WorkspaceState,
    ticket: Ticket,
    reply: Result<ArchiveReply, ApiError>,
) -> Next {
    if !same_user(state, ticket) {
        return Next::Nothing;
    }
    let Some(shown) = current(state, ticket.serial) else {
        // The dialog was closed: the request finished, and no further one goes.
        match reply {
            Ok(reply) => store_project(state, reply.project),
            Err(_) => load_projects(state),
        }
        return Next::Nothing;
    };
    let DialogKind::Archive(id) = shown.kind else {
        return Next::Nothing;
    };
    let reply = match reply {
        Ok(reply) => reply,
        Err(err) if err.code == "CONFLICT" => {
            changed_by_somebody(state, &id);
            return Next::Nothing;
        }
        // It may have failed after the project was archived.
        Err(_) => return Next::Reread(ticket, id),
    };
    let previous = last_remaining(state);
    let cancelled = state.dialog_cancelled.0.get_untracked() + reply.cancelled_tasks;
    state.dialog_cancelled.1.set(cancelled);
    let remaining = reply.remaining_tasks;
    let pending = reply.project.cleanup_pending;
    let (name, seq) = (reply.project.name.clone(), reply.project.archive_seq);
    store_project(state, reply.project);
    if !pending {
        finished(state, &name, cancelled);
        return Next::Nothing;
    }
    state.dialog_seq.1.set(Some(seq));
    let progressed = reply.cancelled_tasks > 0
        || previous.is_some_and(|previous| remaining < previous)
        || (remaining == 0 && previous != Some(0));
    if !progressed {
        state.dialog_phase.1.set(Phase::Stopped {
            cancelled,
            remaining,
        });
        return Next::Nothing;
    }
    state.dialog_phase.1.set(Phase::Archiving {
        cancelled,
        remaining: Some(remaining),
    });
    Next::Send(Request {
        ticket,
        method: "POST",
        path: format!("{}/archive", path(&id)),
        body: Some(json!({ "archive_seq": seq })),
    })
}

/// The project and the number of its open tasks, read after a lost answer.
pub(super) fn apply_reread(
    state: WorkspaceState,
    ticket: Ticket,
    reply: Result<(Project, usize), ApiError>,
) {
    if !same_user(state, ticket) {
        return;
    }
    let Some(DialogKind::Archive(id)) = current(state, ticket.serial).map(|d| d.kind) else {
        if let Ok((project, _)) = reply {
            store_project(state, project);
        }
        return;
    };
    let Ok((project, open)) = reply else {
        state.dialog_phase.1.set(Phase::Unknown);
        return;
    };
    let cancelled = state.dialog_cancelled.0.get_untracked();
    let known = state.dialog_seq.0.get_untracked();
    let (status, pending, seq) = (project.status, project.cleanup_pending, project.archive_seq);
    let name = project.name.clone();
    store_project(state, project);
    // With a number, this dialog saw the project archived before.
    let undone = match known {
        Some(known) => known != seq || status == ProjectStatus::Active,
        // Archived and unarchived again since the dialog was opened.
        None => status == ProjectStatus::Active && seq != state.dialog_base.0.get_untracked(),
    };
    if undone {
        changed_by_somebody(state, &id);
    } else if status == ProjectStatus::Active {
        state.dialog_phase.1.set(Phase::Ready);
        state.dialog_error.1.set(Some(NOT_ARCHIVED.to_owned()));
    } else if pending {
        state.dialog_seq.1.set(Some(seq));
        state.dialog_phase.1.set(Phase::Stopped {
            cancelled,
            remaining: open,
        });
    } else {
        finished(state, &name, cancelled);
    }
}

// -----------------------------------------------------------------------------
// Drawing
// -----------------------------------------------------------------------------

/// A button of the dialog. It stays focusable while it cannot be used.
fn action(
    id: &'static str,
    class: &'static str,
    label: impl Fn() -> &'static str + 'static,
    off: impl Fn() -> bool + 'static,
    run: impl Fn() + 'static,
) -> View {
    View::from(
        el("button")
            .attr("type", "button")
            .attr("id", id)
            .attr("class", class)
            .attr(
                "aria-disabled",
                move || {
                    if off() { "true" } else { "false" }
                },
            )
            .on("click", move |_| run())
            .child(label),
    )
}

/// The close button of the full-screen form of a phone.
fn close_button(state: WorkspaceState) -> View {
    view! {
        <button
            type="button"
            class="ember-screen-icon ember-project-close"
            aria-label="Close"
            on:click=move |_| leave(state)
        >
            {super::icons::outline(super::icons::CLOSE)}
        </button>
    }
}

fn build(
    state: WorkspaceState,
    serial: u64,
    headline: &str,
    class: &'static str,
    body: View,
    actions: Vec<View>,
    focus: &'static str,
) -> View {
    let mut options = DialogOptions::new(DIALOG_ID, headline)
        .body(body)
        .data("data-kind", class);
    if class == "archive" {
        options = options.icon(MaterialSymbol::Archive);
    }
    for button in actions {
        options = options.action(button);
    }
    // Escape and a click outside close the element by themselves.
    options = options.on_close(WeaveHandler::new(move |_| {
        if dialog_closed(state, serial) {
            bridge::show_modal(DIALOG_ID);
            bridge::focus(focus);
        }
    }));
    let view = dialog(options).unwrap_or(View::Empty);
    bridge::show_modal(DIALOG_ID);
    bridge::focus(focus);
    view
}

/// The note below the name field.
fn name_note(state: WorkspaceState, shown: &ProjectDialog) -> View {
    if let Some(error) = state.dialog_error.0.get() {
        return form_alert(Some(error));
    }
    let name = state.dialog_name.0.get();
    let own = match &shown.kind {
        DialogKind::Rename(id) => find(state, id),
        _ => None,
    };
    let wanted = clean_name(&name).unwrap_or_default().to_lowercase();
    let list = state.projects.0.get();
    // The list can have the new project before the answer to the form arrives.
    let taken = list.iter().any(|p| {
        p.id != shown.new_id
            && p.name.to_lowercase() == wanted
            && own.as_ref().is_none_or(|own| own.id != p.id)
    });
    let text = if taken {
        let slug = own.map_or_else(
            || {
                project_slug_candidates(&name, &shown.new_id)
                    .into_iter()
                    .find(|slug| list.iter().all(|p| &p.slug != slug))
                    .unwrap_or_default()
            },
            |own| own.slug,
        );
        let which = if shown.kind == DialogKind::New {
            "The new one"
        } else {
            "This one"
        };
        format!("There is already a project with this name. {which} will show as {slug}.")
    } else if let Some(own) = own {
        format!(
            "Links, agents and the short name {} stay the same.",
            own.slug
        )
    } else {
        "Up to 64 characters. You can change it later.".to_owned()
    };
    let class = if taken {
        "ember-project-note ember-project-note-warning"
    } else {
        "ember-project-note"
    };
    view! { <p class=class>{text}</p> }
}

fn render_machines(state: WorkspaceState) -> View {
    let machines = state.machines.0.get();
    if machines.is_empty() {
        return View::Empty;
    }
    let picked = state.machines_picked.0.get_untracked();
    let rows: Vec<View> = machines
        .into_iter()
        .map(|machine| {
            let id = machine.id.clone();
            let used = format!(
                "{} of {} agents in use",
                machine.places_used, machine.max_agents
            );
            let mut input = el("input").attr("type", "checkbox").on("change", move |_| {
                let picked = state.machines_picked.0.with_untracked(|p| p.contains(&id));
                pick_machine(state, &id, !picked);
            });
            if picked.contains(&machine.id) {
                input = input.attr("checked", "checked");
            }
            view! {
                <label class="ember-project-machine">
                    {View::from(input)}
                    <span class="ember-project-machine-name">{machine.name}</span>
                    <span class="ember-project-machine-used">{used}</span>
                </label>
            }
        })
        .collect();
    view! {
        <fieldset class="ember-project-machines">
            <legend>"Machines that can register agents here"</legend>
            {View::Fragment(rows)}
            <p class="ember-project-note">
                "You can change the machines later. Agents see only their own project."
            </p>
        </fieldset>
    }
}

fn render_form(state: WorkspaceState, shown: ProjectDialog) -> View {
    let new = shown.kind == DialogKind::New;
    let headline = match &shown.kind {
        DialogKind::Rename(id) => format!("Rename {}", name_of(state, id)),
        _ => "New project".to_owned(),
    };
    // Built once: drawing it again would take the focus and break an input method.
    let value = state.dialog_name.0.get_untracked();
    let options = TextFieldOptions::new(NAME_ID, "project-name", "Project name")
        .value(&value)
        .placeholder("Atlas website")
        .autofocus(true)
        .on_input(WeaveHandler::new(move |ev: weave::Event| {
            if let Some(v) = ev.target_value() {
                set_name(state, &v);
            }
        }));
    let field = text_field(options).unwrap_or(View::Empty);
    let field = view! { <div class="ember-project-field">{field}</div> };
    let noted = shown.clone();
    let note = reactive_slot("div", "ember-project-note-slot", move || {
        name_note(state, &noted)
    });
    let machines = if new {
        reactive_slot("div", "ember-project-extra", move || render_machines(state))
    } else {
        View::Empty
    };
    let close = close_button(state);
    let body = view! {
        <form class="ember-project-form" on:submit=move |ev: weave::Event| {
            ev.prevent_default();
            submit(state);
        }>
            {close}
            {field}
            {note}
            {machines}
        </form>
    };
    let sending = move || state.dialog_phase.0.get() == Phase::Sending;
    let cancel = action(
        CANCEL_ID,
        "ember-card-button ember-project-cancel",
        || "Cancel",
        sending,
        move || leave(state),
    );
    let verb = if new { "Create project" } else { "Save" };
    let accept = action(
        ACCEPT_ID,
        "ember-card-button ember-project-accept",
        move || match (sending(), new) {
            (false, _) => verb,
            (true, true) => "Creating\u{2026}",
            (true, false) => "Saving\u{2026}",
        },
        sending,
        move || submit(state),
    );
    build(
        state,
        shown.serial,
        &headline,
        if new { "new" } else { "rename" },
        body,
        vec![cancel, accept],
        NAME_ID,
    )
}

fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

/// What the archive stops, as far as the lists say.
fn confirmation(state: WorkspaceState, id: &str) -> View {
    let project = id.to_owned();
    let tasks = move || {
        if !state.tasks_loaded.0.get() {
            return "Open tasks will be cancelled.".to_owned();
        }
        let open = state.tasks.0.with(|list| {
            list.iter()
                .filter(|t| t.project_id == project && OPEN_TASK_STATUSES.contains(&t.status))
                .count()
        });
        format!(
            "{} will be cancelled.",
            plural(open, "open task", "open tasks")
        )
    };
    let project = id.to_owned();
    let agents = move || {
        let stops = if state.agents_loaded.0.get() {
            let count = state.agents.0.with(|list| {
                list.iter()
                    .filter(|a| a.project_id == project && a.status == AgentStatus::Active)
                    .count()
            });
            if count == 1 {
                "1 agent stops getting work.".to_owned()
            } else {
                format!("{count} agents stop getting work.")
            }
        } else {
            "Its agents stop getting work.".to_owned()
        };
        format!(
            "{stops} Threads, files and memories stay and can be read. You can unarchive the \
             project later, but cancelled tasks stay cancelled."
        )
    };
    view! {
        <p class="ember-project-text">
            <strong>{tasks}</strong>
            " Running work stops. Results that were not sent yet are not saved."
        </p>
        <p class="ember-project-text">{agents}</p>
    }
}

/// The running archive. Only the texts and the progress bar change with an answer.
fn render_archiving(state: WorkspaceState, serial: u64, id: &str) -> View {
    let counts = move || match state.dialog_phase.0.get() {
        Phase::Archiving {
            cancelled,
            remaining: Some(remaining),
        } => Some((cancelled, cancelled + remaining)),
        _ => None,
    };
    let shown = move |class: &'static str| {
        move || {
            if counts().is_some() {
                class.to_owned()
            } else {
                format!("{class} ember-project-unknown")
            }
        }
    };
    let progress = el("progress")
        .attr("aria-label", "Tasks cancelled")
        .attr("class", shown("ember-project-progress"))
        .attr("max", move || {
            counts().map_or(1, |(_, total)| total).to_string()
        })
        .attr("value", move || {
            counts().map_or(0, |(cancelled, _)| cancelled).to_string()
        });
    let text = el("p")
        .attr("class", shown("ember-project-text"))
        .child(move || {
            counts().map_or_else(String::new, |(cancelled, total)| {
                format!("{cancelled} of {total} tasks cancelled")
            })
        });
    let body = view! {
        <div role="status">
            {View::from(progress)}
            {View::from(text)}
            <p class="ember-project-text">
                "The project is archived already. No agent can start work in it."
            </p>
        </div>
    };
    let close = action(
        CANCEL_ID,
        "ember-card-button",
        || "Close",
        move || counts().is_none(),
        move || leave(state),
    );
    build(
        state,
        serial,
        &format!("Archiving {}\u{2026}", name_of(state, id)),
        "archive",
        body,
        vec![close],
        CANCEL_ID,
    )
}

fn render_archive(state: WorkspaceState, serial: u64, id: &str) -> View {
    // Every answer of a running archive changes the phase and the project list.
    // The dialog must not be drawn again for those, so only the step is read here.
    if state.dialog_step.get() == Step::Archiving {
        return weave::untrack(|| render_archiving(state, serial, id));
    }
    let phase = state.dialog_phase.0.get_untracked();
    let error = state.dialog_error.0.get();
    let name = name_of(state, id);
    let off = |yes: bool| move || yes;
    let close = |label: &'static str, disabled: bool| {
        action(
            CANCEL_ID,
            "ember-card-button",
            move || label,
            off(disabled),
            move || leave(state),
        )
    };
    let accept = |label: &'static str, class: &'static str| {
        action(
            ACCEPT_ID,
            class,
            move || label,
            off(false),
            move || {
                submit(state);
            },
        )
    };
    let danger = "ember-card-button ember-confirm-accept";
    let primary = "ember-card-button ember-project-accept";
    let (headline, body, actions) = match phase {
        Phase::Ready => (
            format!("Archive {name}?"),
            view! { <div>{form_alert(error)}{confirmation(state, id)}</div> },
            vec![close("Cancel", false), accept("Archive project", danger)],
        ),
        Phase::Archiving { .. } => unreachable!("drawn by render_archiving"),
        Phase::Stopped { remaining, .. } => {
            let (left, next) = match remaining {
                0 => (
                    "All tasks are cancelled, but archiving is not finished.".to_owned(),
                    "Continue to finish it.",
                ),
                1 => (
                    "Could not cancel all tasks. 1 task is still open.".to_owned(),
                    "Continue to cancel the open tasks.",
                ),
                n => (
                    format!("Could not cancel all tasks. {n} tasks are still open."),
                    "Continue to cancel the open tasks.",
                ),
            };
            let text = format!(
                "No agent can start work in this project. {next} You can also do that later in Manage projects."
            );
            (
                format!("{name} is archived"),
                view! {
                    <div>
                        {form_alert(Some(left))}
                        <p class="ember-project-text">{text}</p>
                    </div>
                },
                vec![close("Close", false), accept("Continue archiving", primary)],
            )
        }
        Phase::Unknown => (
            format!("Archive {name}?"),
            view! { <div>{form_alert(Some(NOT_CHECKED.to_owned()))}</div> },
            vec![close("Close", false), accept("Try again", primary)],
        ),
        Phase::Sending => (
            format!("Archive {name}?"),
            view! { <p class="ember-project-text" role="status">"Checking\u{2026}"</p> },
            vec![close("Close", false)],
        ),
    };
    build(
        state, serial, &headline, "archive", body, actions, CANCEL_ID,
    )
}

pub(super) fn render_project_dialog(state: WorkspaceState) -> View {
    let Some(shown) = state.dialog.0.get() else {
        return View::Empty;
    };
    match shown.kind.clone() {
        DialogKind::New | DialogKind::Rename(_) => render_form(state, shown),
        DialogKind::Archive(id) => render_archive(state, shown.serial, &id),
    }
}
