//! Projects: the switcher, what each screen shows of them, and links.
//! See `docs/design/projects.md`, section 5.
//!
//! The browser loads the content of all projects and filters it while it draws,
//! so a reply that arrives after a switch cannot show the wrong project.

use std::collections::{BTreeMap, BTreeSet};

use ember_domain::{
    AgentProfile, DEFAULT_PROJECT_ID, Project, ProjectStatus, Task, TaskStatus, Thread,
    parse_mentions, same_project,
};
use weave::{View, el, memo, view};
use weave_surface::{
    ButtonAction, ButtonAppearance, ButtonOptions, SelectOptions, TextFieldKind, TextFieldOptions,
    WeaveHandler, button, select, text_field,
};

use super::agents::load_agents;
use super::icons::{self, outline};
use super::manage::{load_open_left, open_manage};
use super::memories::load_memories;
use super::project_dialogs::{drop_dialog, open_new, reset_dialogs};
use super::state::{AgentErrors, MemoryErrors, Tab, WorkspaceState};
use super::threads::{load_messages, load_threads, select_thread, skeleton};
use crate::bridge::{self, ApiError, encode_uri_component};
use crate::reactive::reactive_slot;

const MENU_ID: &str = "ember-project-menu";
const SWITCH_ID: &str = "ember-project-switch";
/// With more projects than this, the list has a field that filters it.
const FILTER_ABOVE: usize = 8;

/// What the address of the page asks to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Link {
    Thread(String),
    Task(String),
    Project(String),
}

// -----------------------------------------------------------------------------
// The list
// -----------------------------------------------------------------------------

/// One entry of `GET /projects`.
#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct ProjectEntry {
    #[serde(flatten)]
    pub(super) project: Project,
    #[serde(default)]
    pub(super) can_create: bool,
}

/// Whether the account menu leads to Manage projects (section 5.7).
pub(super) fn has_entry(state: WorkspaceState) -> bool {
    state.projects_loaded.0.get()
        && (state.can_create.0.get()
            || state
                .projects
                .0
                .with(|list| list.iter().any(|p| p.id != DEFAULT_PROJECT_ID)))
}

pub(super) fn load_projects(state: WorkspaceState) {
    let seq = begin_projects_load(state);
    bridge::spawn_local(async move {
        let reply = bridge::api_get::<Vec<ProjectEntry>>("/api/v1/projects?include=archived").await;
        apply_projects(state, seq, reply);
    });
}

/// Number of a new load of the project list.
pub(super) fn begin_projects_load(state: WorkspaceState) -> u64 {
    let seq = state.projects_requested.0.get_untracked() + 1;
    state.projects_requested.1.set(seq);
    state.projects_failed.1.set(false);
    seq
}

pub(super) fn apply_projects(
    state: WorkspaceState,
    seq: u64,
    reply: Result<Vec<ProjectEntry>, ApiError>,
) {
    // A slow reply must not undo a newer one.
    if seq <= state.projects_applied.0.get_untracked() {
        return;
    }
    state.projects_applied.1.set(seq);
    if let Ok(entries) = &reply {
        state.can_create.1.set(entries.iter().any(|e| e.can_create));
    }
    let reply = reply.map(|list| list.into_iter().map(|e| e.project).collect::<Vec<_>>());
    let Ok(list) = reply else {
        state.projects_failed.1.set(true);
        // The screens go on in All projects.
        reconcile(state);
        return;
    };
    let loaded = state.projects_loaded.0.get_untracked();
    let before = active_ids(&state.projects.0.get_untracked());
    let changed = loaded && before != active_ids(&list);
    state.projects.1.set(list);
    state.projects_loaded.1.set(true);
    state.projects_failed.1.set(false);
    drop_lost_choice(state);
    if changed {
        // The lists of the server leave out archived projects.
        load_threads(state);
        load_agents(state);
        load_memories(state);
    }
    reconcile(state);
    resolve_link(state);
    if state.managing.0.get_untracked() {
        load_open_left(state);
    }
}

/// Puts the answer of a change into the list, before the list is read again.
pub(super) fn store_project(state: WorkspaceState, project: Project) {
    let mut list = state.projects.0.get_untracked();
    let before = active_ids(&list);
    list.retain(|p| p.id != project.id);
    list.push(project);
    list.sort_by(|a, b| (&a.name, &a.slug).cmp(&(&b.name, &b.slug)));
    // A list that was asked for before the change must not undo it.
    state
        .projects_applied
        .1
        .set(state.projects_requested.0.get_untracked());
    let changed = before != active_ids(&list);
    state.projects.1.set(list);
    drop_lost_choice(state);
    if changed {
        load_threads(state);
        load_agents(state);
        load_memories(state);
    }
    reconcile(state);
    load_projects(state);
}

/// Forgets what belongs to the user who signs out. The browser keeps the choice.
pub(super) fn reset_projects(state: WorkspaceState) {
    state
        .projects_applied
        .1
        .set(state.projects_requested.0.get_untracked());
    state.projects.1.set(Vec::new());
    state.projects_loaded.1.set(false);
    state.projects_failed.1.set(false);
    state.can_create.1.set(false);
    state.managing.1.set(false);
    state.unarchiving.1.set(BTreeSet::new());
    state.open_left.1.set(BTreeMap::new());
    reset_dialogs(state);
    state.chosen_project.1.set(None);
    state.project_search.1.set(String::new());
    clear_form_choices(state);
    state.linked_thread.1.set(None);
    state.linked_task.1.set(None);
    state.created_threads.1.set(BTreeMap::new());
}

fn active_ids(projects: &[Project]) -> BTreeSet<String> {
    projects
        .iter()
        .filter(|p| p.status == ProjectStatus::Active)
        .map(|p| p.id.clone())
        .collect()
}

/// The active projects, by name.
fn active(state: WorkspaceState) -> Vec<Project> {
    let mut list = state.projects.0.get();
    list.retain(|p| p.status == ProjectStatus::Active);
    list.sort_by(|a, b| (&a.name, &a.slug).cmp(&(&b.name, &b.slug)));
    list
}

/// Whether there is anything to choose: two or more active projects. With fewer,
/// no screen says anything about projects.
pub(super) fn multi(state: WorkspaceState) -> bool {
    state.projects.0.with(|list| {
        list.iter()
            .filter(|p| p.status == ProjectStatus::Active)
            .count()
            >= 2
    })
}

fn find(state: WorkspaceState, id: &str) -> Option<Project> {
    state
        .projects
        .0
        .with(|list| list.iter().find(|p| same_project(&p.id, id)).cloned())
}

pub(super) fn is_archived(state: WorkspaceState, id: &str) -> bool {
    find(state, id).is_some_and(|p| p.status == ProjectStatus::Archived)
}

pub(super) fn name_of(state: WorkspaceState, id: &str) -> String {
    find(state, id).map_or_else(|| id.to_owned(), |p| p.name)
}

// -----------------------------------------------------------------------------
// The choice
// -----------------------------------------------------------------------------

fn storage_key(uid: &str) -> String {
    format!("ember.project.{uid}")
}

/// The choice this account made last, before the list is known.
pub(super) fn restore_choice(state: WorkspaceState, uid: &str) {
    state
        .chosen_project
        .1
        .set(bridge::storage_get(&storage_key(uid)).filter(|id| !id.is_empty()));
}

fn set_choice(state: WorkspaceState, project: Option<String>) {
    if let Some(uid) = state.account.0.get_untracked() {
        bridge::storage_set(&storage_key(&uid), project.as_deref());
    }
    state.chosen_project.1.set(project);
}

/// A last choice that is archived or gone opens All projects.
fn drop_lost_choice(state: WorkspaceState) {
    let Some(id) = state.chosen_project.0.get_untracked() else {
        return;
    };
    let found = find(state, &id);
    if found
        .as_ref()
        .is_some_and(|p| p.status == ProjectStatus::Active)
    {
        return;
    }
    set_choice(state, None);
    if let Some(project) = found {
        state.set_notice(format!(
            "{} is archived. Showing all projects.",
            project.name
        ));
    }
}

/// The person chooses a project; `None` is All projects.
pub(super) fn choose(state: WorkspaceState, project: Option<String>) {
    let changed = state.chosen_project.0.get_untracked() != project;
    set_choice(state, project);
    // A thread from a link, or one that the list does not have yet, may be of
    // another project: it does not stay open.
    let selected = state.selected_thread_id.0.get_untracked();
    let linked = state.linked_thread.0.get_untracked();
    let unlisted = selected.as_ref().is_some_and(|id| {
        state
            .threads
            .0
            .with_untracked(|list| !list.iter().any(|t| &t.id == id))
    });
    if linked.is_some() {
        state.linked_thread.1.set(None);
    }
    if state.linked_task.0.with_untracked(Option::is_some) {
        state.linked_task.1.set(None);
    }
    if unlisted && (changed || linked.is_some()) {
        state.selected_thread_id.1.set(None);
        state.conversation_open.1.set(false);
    }
    if changed {
        // Like leaving a screen: what was asked for there is not shown here.
        clear_form_choices(state);
        drop_dialog(state);
        state.confirm.1.set(None);
        state.confirm_error.1.set(None);
        state.issued_key.1.set(None);
        state.copy_result.1.set(None);
        state.agent_errors.1.set(AgentErrors::default());
        state.memory_errors.1.set(MemoryErrors::default());
        state.agent_visit.1.update(|n| *n += 1);
        state.conversation_open.1.set(false);
    }
    reconcile(state);
}

pub(super) fn clear_form_choices(state: WorkspaceState) {
    state.new_thread_project.1.set(String::new());
    state.new_agent_project.1.set(String::new());
    state.new_mem_project.1.set(String::new());
    state.thread_project_error.1.set(None);
}

/// The project that the screens show; `None` shows every project.
pub(super) fn chosen(state: WorkspaceState) -> Option<String> {
    let picked = state.chosen_project.0.get()?;
    if state.projects_loaded.0.get() {
        let there =
            multi(state) && find(state, &picked).is_some_and(|p| p.status == ProjectStatus::Active);
        there.then_some(picked)
    } else if state.projects_failed.0.get() {
        None
    } else {
        Some(picked)
    }
}

/// Whether the screens show content of the project `id`.
pub(super) fn shows(state: WorkspaceState, id: &str) -> bool {
    match chosen(state) {
        Some(chosen) => same_project(&chosen, id),
        None => !is_archived(state, id),
    }
}

/// The name of the chosen project.
pub(super) fn chosen_name(state: WorkspaceState) -> Option<String> {
    chosen(state).map(|id| name_of(state, &id))
}

/// Moves the open conversation to a thread that the screens show.
pub(super) fn reconcile(state: WorkspaceState) {
    let selected = state.selected_thread_id.0.get_untracked();
    let linked = state.pending_link.0.get_untracked();
    if let Some(id) = &selected {
        // A link decides where to go before the choice does.
        if linked == Some(Link::Thread(id.clone())) {
            return;
        }
        let project = state.threads.0.with_untracked(|list| {
            list.iter()
                .find(|t| &t.id == id)
                .map(|t| t.project_id.clone())
        });
        // A thread that is not in the list is new, or opened from a link.
        if project.is_none_or(|project| shows(state, &project)) {
            return;
        }
    }
    let first = state.threads.0.with_untracked(|list| {
        list.iter()
            .find(|t| shows(state, &t.project_id))
            .map(|t| t.id.clone())
    });
    if first == selected {
        return;
    }
    state.conversation_open.1.set(false);
    match first {
        Some(id) => {
            select_thread(state, id.clone());
            load_messages(state, id);
        }
        None => state.selected_thread_id.1.set(None),
    }
}

// -----------------------------------------------------------------------------
// Links
// -----------------------------------------------------------------------------

/// Opens what the address asks for, as soon as the lists it needs are there.
pub(super) fn open_link(state: WorkspaceState, link: Link) {
    state.link_asked.1.set(false);
    state.pending_link.1.set(Some(link));
    resolve_link(state);
}

fn done_with_link(state: WorkspaceState) {
    state.pending_link.1.set(None);
    state.link_project.1.set(None);
}

pub(super) fn resolve_link(state: WorkspaceState) {
    let Some(link) = state.pending_link.0.get_untracked() else {
        return;
    };
    if !state.projects_loaded.0.get_untracked() || state.link_asked.0.get_untracked() {
        return;
    }
    match link {
        Link::Project(id) => {
            done_with_link(state);
            let there = find(state, &id).is_some_and(|p| p.status == ProjectStatus::Active);
            choose(state, there.then_some(id));
        }
        Link::Thread(id) => {
            if !state.threads_loaded.0.get_untracked() || state.threads_failed.0.get_untracked() {
                return;
            }
            let project = state.threads.0.with_untracked(|list| {
                list.iter()
                    .find(|t| t.id == id)
                    .map(|t| t.project_id.clone())
            });
            match project.filter(|p| !is_archived(state, p)) {
                Some(project) => {
                    done_with_link(state);
                    follow(state, &project);
                }
                None => ask_thread(state, &id),
            }
        }
        Link::Task(id) => {
            if !state.tasks_loaded.0.get_untracked() || state.tasks_failed.0.get_untracked() {
                return;
            }
            let project = state.tasks.0.with_untracked(|list| {
                list.iter()
                    .find(|t| t.id == id)
                    .map(|t| t.project_id.clone())
            });
            match project.filter(|p| !is_archived(state, p)) {
                Some(project) => {
                    done_with_link(state);
                    follow(state, &project);
                }
                None => ask_task(state, &id),
            }
        }
    }
}

/// The thread or task of a link decides the project.
fn follow(state: WorkspaceState, project: &str) {
    let wanted = state.link_project.0.get_untracked();
    let open = state.conversation_open.0.get_untracked();
    if wanted.is_some_and(|wanted| same_project(&wanted, project)) && multi(state) {
        choose(state, Some(project.to_owned()));
    } else if chosen(state).is_some_and(|chosen| !same_project(&chosen, project)) {
        choose(state, Some(project.to_owned()));
        state.set_notice(format!("Switched to {}.", name_of(state, project)));
    }
    state.conversation_open.1.set(open);
}

/// Archived threads are not in the list, so ask for this one.
fn ask_thread(state: WorkspaceState, id: &str) {
    state.link_asked.1.set(true);
    let session = state.session.0.get_untracked();
    let path = format!("/api/v1/threads/{}", encode_uri_component(id));
    bridge::spawn_local(async move {
        let reply = bridge::api_get::<Thread>(&path).await;
        apply_linked_thread(state, session, reply);
    });
}

fn ask_task(state: WorkspaceState, id: &str) {
    state.link_asked.1.set(true);
    let session = state.session.0.get_untracked();
    let path = format!("/api/v1/tasks/{}", encode_uri_component(id));
    bridge::spawn_local(async move {
        let reply = bridge::api_get::<Task>(&path).await;
        apply_linked_task(state, session, reply);
    });
}

/// The reply about a linked thread that is not in the list.
pub(super) fn apply_linked_thread(
    state: WorkspaceState,
    session: u64,
    reply: Result<Thread, ApiError>,
) {
    let Some(Link::Thread(id)) = state.pending_link.0.get_untracked() else {
        return;
    };
    if session != state.session.0.get_untracked() {
        return;
    }
    // The person has opened something else in the meantime.
    if state.selected_thread_id.0.get_untracked().as_deref() != Some(id.as_str()) {
        done_with_link(state);
        return;
    }
    match reply {
        Ok(thread) => {
            done_with_link(state);
            if is_archived(state, &thread.project_id) {
                state.linked_thread.1.set(Some(thread));
            } else {
                follow(state, &thread.project_id);
                // The list does not have it yet, so switching has left it.
                select_thread(state, id.clone());
            }
            load_messages(state, id);
        }
        Err(err) => {
            done_with_link(state);
            state.selected_thread_id.1.set(None);
            state.conversation_open.1.set(false);
            reconcile(state);
            if err.status == 404 {
                state.set_error("This thread does not exist.");
            } else {
                state.set_error(format!("Failed to open the thread: {err}"));
            }
        }
    }
}

/// The reply about a linked task that is not in the list.
pub(super) fn apply_linked_task(
    state: WorkspaceState,
    session: u64,
    reply: Result<Task, ApiError>,
) {
    let Some(Link::Task(_)) = state.pending_link.0.get_untracked() else {
        return;
    };
    if session != state.session.0.get_untracked() {
        return;
    }
    done_with_link(state);
    match reply {
        Ok(task) if is_archived(state, &task.project_id) => {
            // Only on the screen that was asked for.
            if state.active_tab.0.get_untracked() == Tab::Tasks {
                state.linked_task.1.set(Some(task));
            }
        }
        Ok(task) => follow(state, &task.project_id),
        Err(err) if err.status == 404 => state.set_error("This task does not exist."),
        Err(err) => state.set_error(format!("Failed to open the task: {err}")),
    }
}

// -----------------------------------------------------------------------------
// Forms
// -----------------------------------------------------------------------------

/// Why there is no project for new content, so nothing is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NoProject {
    /// The person has to choose one.
    NotChosen,
    NotLoaded,
    LoadFailed,
}

impl NoProject {
    /// What to say while the list of projects is not known.
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::NotChosen => "Choose a project.",
            Self::NotLoaded => "Projects are not loaded yet. Try again.",
            Self::LoadFailed => {
                "Could not load projects. Use Retry in the project switcher, then try again."
            }
        }
    }
}

/// The project of new content, from the form's field (`picked`) or the choice.
/// A remembered choice does not count until the list confirms it.
pub(super) fn project_for_new(state: WorkspaceState, picked: &str) -> Result<String, NoProject> {
    if !state.projects_loaded.0.get_untracked() {
        return Err(if state.projects_failed.0.get_untracked() {
            NoProject::LoadFailed
        } else {
            NoProject::NotLoaded
        });
    }
    let list = active(state);
    if list.len() < 2 {
        return Ok(list
            .first()
            .map_or_else(|| DEFAULT_PROJECT_ID.to_owned(), |p| p.id.clone()));
    }
    let wanted = if picked.is_empty() {
        chosen(state)
    } else {
        Some(picked.to_owned())
    };
    wanted
        .filter(|id| list.iter().any(|p| &p.id == id))
        .ok_or(NoProject::NotChosen)
}

/// Two active projects with one name are told apart by their slug.
fn twin(list: &[Project], project: &Project) -> bool {
    list.iter()
        .any(|p| p.id != project.id && p.name == project.name)
}

/// The project field of a form. Nothing with fewer than two projects.
pub(super) fn project_field(
    state: WorkspaceState,
    id: &'static str,
    picked: super::state::SignalPair<String>,
    error: Option<&str>,
) -> View {
    if !multi(state) {
        return View::Empty;
    }
    // Not tracked: choosing in the field does not draw the form again.
    let value = match picked.0.get_untracked() {
        value if value.is_empty() => chosen(state).unwrap_or_default(),
        value => value,
    };
    let list = active(state);
    let labels: Vec<(String, String)> = list
        .iter()
        .map(|p| {
            let label = if twin(&list, p) {
                format!("{} ({})", p.name, p.slug)
            } else {
                p.name.clone()
            };
            (p.id.clone(), label)
        })
        .collect();
    let mut options = SelectOptions::new(id, "project", "Project")
        .option("", "Choose a project")
        .selected_value(&value)
        .on_change(WeaveHandler::new(move |ev: weave::Event| {
            if let Some(v) = ev.target_value() {
                picked.1.set(v);
                state.thread_project_error.1.set(None);
            }
        }));
    for (project, label) in &labels {
        options = options.option(project, label);
    }
    let error = error.map(str::to_owned);
    let class = if error.is_some() {
        "ember-project-field ember-project-field-error"
    } else {
        "ember-project-field"
    };
    let error = error.map(|text| view! { <p class="ember-field-error" role="alert">{text}</p> });
    view! {
        <div class=class>
            {select(options).unwrap_or(View::Empty)}
            {error}
        </div>
    }
}

// -----------------------------------------------------------------------------
// Agents of a thread
// -----------------------------------------------------------------------------

/// The project of a thread on the screen.
pub(super) fn thread_project(state: WorkspaceState, thread_id: &str) -> Option<String> {
    let listed = state.threads.0.with(|list| {
        list.iter()
            .find(|t| t.id == thread_id)
            .map(|t| t.project_id.clone())
    });
    listed
        .or_else(|| {
            state.linked_thread.0.with(|linked| {
                linked
                    .as_ref()
                    .filter(|t| t.id == thread_id)
                    .map(|t| t.project_id.clone())
            })
        })
        .or_else(|| {
            state
                .created_threads
                .0
                .with(|created| created.get(thread_id).cloned())
        })
}

/// The agents that can be mentioned or assigned in the open thread.
pub(super) fn agents_here(state: WorkspaceState) -> Vec<AgentProfile> {
    let mut agents = state.agents.0.get();
    if !multi(state) {
        return agents;
    }
    let project = state
        .selected_thread_id
        .0
        .get()
        .and_then(|id| thread_project(state, &id));
    agents.retain(|a| {
        project
            .as_ref()
            .is_some_and(|project| same_project(&a.project_id, project))
    });
    agents
}

/// The slugs in `text` that name an agent of another project than the thread's.
pub(super) fn strangers(state: WorkspaceState, text: &str) -> Vec<String> {
    if !multi(state) {
        return Vec::new();
    }
    let here: BTreeSet<String> = agents_here(state).into_iter().map(|a| a.slug).collect();
    let agents = state.agents.0.get();
    parse_mentions(text)
        .into_iter()
        .filter(|slug| !here.contains(slug) && agents.iter().any(|a| &a.slug == slug))
        .collect()
}

// -----------------------------------------------------------------------------
// Views
// -----------------------------------------------------------------------------

/// The project of a card, in All projects only.
pub(super) fn project_tag(state: WorkspaceState, id: &str) -> View {
    if !multi(state) || chosen(state).is_some() {
        return View::Empty;
    }
    name_tag(state, id)
}

/// The project's name as a tag.
pub(super) fn name_tag(state: WorkspaceState, id: &str) -> View {
    let name = name_of(state, id);
    let title = name.clone();
    view! {
        <span class="ember-project-tag" title=title>
            {outline(icons::FOLDER)}
            <span>{name}</span>
        </span>
    }
}

/// Whether a card of a shown thread or task carries a project tag.
pub(super) fn tagged(state: WorkspaceState) -> bool {
    multi(state) && chosen(state).is_none()
}

/// Unread threads, and tasks that wait for a person or have stopped.
fn attention(state: WorkspaceState, project: &str) -> usize {
    let uid = state
        .auth_user
        .0
        .with(|u| u.as_ref().map(|u| u.uid.clone()))
        .unwrap_or_default();
    let unread = state.threads.0.with(|list| {
        list.iter()
            .filter(|t| same_project(&t.project_id, project))
            .filter(|t| t.unread_by.get(&uid).copied().unwrap_or(false))
            .count()
    });
    let now = bridge::now();
    let waiting = state.tasks.0.with(|list| {
        list.iter()
            .filter(|t| same_project(&t.project_id, project))
            .filter(|t| {
                t.status == TaskStatus::WaitingApproval
                    || (t.status == TaskStatus::Running
                        && t.lease_expires_at.is_some_and(|end| end < now))
            })
            .count()
    });
    unread + waiting
}

fn count_badge(count: usize) -> View {
    if count == 0 {
        return View::Empty;
    }
    let label = format!("{count} need attention");
    view! {
        <span class="ember-project-count" role="img" aria-label=label>{count.to_string()}</span>
    }
}

/// Whether the header has a switcher: there is something to choose, or a list
/// that was chosen from before is on its way or did not load.
pub(super) fn has_switcher(state: WorkspaceState) -> bool {
    if state.projects_loaded.0.get() {
        multi(state)
    } else {
        state.projects_failed.0.get() || state.chosen_project.0.get().is_some()
    }
}

/// The archived project of the item that a link has opened.
fn viewed_archive(state: WorkspaceState) -> Option<String> {
    let thread = state.linked_thread.0.with(|linked| {
        let linked = linked.as_ref()?;
        let open = state.active_tab.0.get() == Tab::Threads
            && state.selected_thread_id.0.get().as_ref() == Some(&linked.id);
        open.then(|| linked.project_id.clone())
    });
    let task = state.linked_task.0.with(|linked| {
        let linked = linked.as_ref()?;
        (state.active_tab.0.get() == Tab::Tasks).then(|| linked.project_id.clone())
    });
    thread.or(task)
}

fn switch_label(state: WorkspaceState) -> String {
    match viewed_archive(state).or_else(|| chosen(state)) {
        Some(id) if state.projects_loaded.0.get() => name_of(state, &id),
        Some(_) => "Projects".to_owned(),
        None => "All projects".to_owned(),
    }
}

pub(super) fn render_switcher(state: WorkspaceState) -> View {
    if !has_switcher(state) {
        return View::Empty;
    }
    let label = move || format!("Project: {}", switch_label(state));
    let title = move || switch_label(state);
    let icon = reactive_slot("span", "ember-project-switch-icon", move || {
        if viewed_archive(state).or_else(|| chosen(state)).is_some() {
            outline(icons::FOLDER)
        } else {
            outline(icons::GRID)
        }
    });
    let dot = reactive_slot("span", "ember-project-dot-slot", move || {
        let other = chosen(state).is_some_and(|chosen| {
            active(state)
                .iter()
                .any(|p| p.id != chosen && attention(state, &p.id) > 0)
        });
        if other {
            view! {
                <span class="ember-project-dot" role="img" aria-label="Another project needs attention"></span>
            }
        } else {
            View::Empty
        }
    });
    let toggle = el("button")
        .attr("type", "button")
        .attr("id", SWITCH_ID)
        .attr("class", "ember-project-switch")
        .attr("popovertarget", MENU_ID)
        .attr("aria-haspopup", "dialog")
        .attr("aria-label", label)
        .attr("title", title)
        .child(icon)
        .child(view! { <span class="ember-project-switch-name">{title}</span> })
        .child(dot)
        .child(outline(icons::CHEVRON));
    let menu = el("div")
        .attr("id", MENU_ID)
        .attr("class", "ember-project-menu")
        .attr("popover", "auto")
        .attr("role", "dialog")
        .attr("aria-label", "Choose a project")
        .on("toggle", move |_| {
            if !bridge::is_popover_open(MENU_ID)
                && !state.project_search.0.get_untracked().is_empty()
            {
                state.project_search.1.set(String::new());
            }
        })
        .child(view! {
            <div class="ember-project-menu-head">
                <h2>"Projects"</h2>
                <button
                    type="button"
                    class="ember-icon-btn"
                    aria-label="Close"
                    popovertarget=MENU_ID
                    popovertargetaction="hide"
                >
                    {outline(icons::CLOSE)}
                </button>
            </div>
        })
        .child(reactive_slot("div", "ember-project-search", move || {
            render_search(state)
        }))
        .child(reactive_slot("div", "ember-project-list", move || {
            render_project_list(state)
        }))
        .child({
            let can_create = memo(move || state.can_create.0.get());
            reactive_slot("div", "ember-project-commands", move || {
                render_project_commands(state, can_create.get())
            })
        });
    View::Fragment(vec![toggle.into(), menu.into()])
}

/// What the switcher does besides choosing.
fn render_project_commands(state: WorkspaceState, can_create: bool) -> View {
    let create = if can_create {
        view! {
            <button
                type="button"
                id="ember-project-new"
                class="ember-project-command"
                on:click=move |_| {
                    bridge::hide_popover(MENU_ID);
                    open_new(state, SWITCH_ID);
                }
            >
                {outline(icons::PLUS)}
                <span>"New project"</span>
            </button>
        }
    } else {
        View::Empty
    };
    view! {
        {create}
        <button
            type="button"
            class="ember-project-command"
            on:click=move |_| {
                bridge::hide_popover(MENU_ID);
                open_manage(state);
            }
        >
            {outline(icons::GRID)}
            <span>"Manage projects"</span>
        </button>
    }
}

fn render_search(state: WorkspaceState) -> View {
    if active(state).len() <= FILTER_ABOVE {
        return View::Empty;
    }
    let value = state.project_search.0.get_untracked();
    text_field(
        TextFieldOptions::new("ember-project-find", "project-find", "Find a project")
            .kind(TextFieldKind::Search)
            .value(&value)
            .on_input(WeaveHandler::new(move |ev: weave::Event| {
                if let Some(v) = ev.target_value() {
                    state.project_search.1.set(v);
                }
            })),
    )
    .unwrap_or(View::Empty)
}

fn render_project_list(state: WorkspaceState) -> View {
    bridge::keep_focus();
    if !state.projects_loaded.0.get() {
        if state.projects_failed.0.get() {
            let retry = button(
                ButtonOptions::new(
                    "ember-projects-retry",
                    "Retry",
                    ButtonAction::Command(WeaveHandler::new(move |_| load_projects(state))),
                )
                .appearance(ButtonAppearance::Tonal),
            )
            .unwrap_or(View::Empty);
            return view! {
                <div class="ember-load-failure" role="alert">
                    <span>"Could not load projects."</span>
                    {retry}
                </div>
            };
        }
        return skeleton("Loading projects");
    }
    let list = active(state);
    let search = if list.len() > FILTER_ABOVE {
        state.project_search.0.get().trim().to_lowercase()
    } else {
        String::new()
    };
    let total: usize = list.iter().map(|p| attention(state, &p.id)).sum();
    let chosen = chosen(state);
    let all = project_item(
        state,
        None,
        "All projects".to_owned(),
        None,
        total,
        chosen.is_none(),
    );
    let items: Vec<View> = list
        .iter()
        .filter(|p| p.name.to_lowercase().contains(&search) || p.slug.contains(&search))
        .map(|p| {
            project_item(
                state,
                Some(p.id.clone()),
                p.name.clone(),
                twin(&list, p).then(|| p.slug.clone()),
                attention(state, &p.id),
                chosen.as_ref() == Some(&p.id),
            )
        })
        .collect();
    view! { <>{all}<hr/>{items}</> }
}

fn project_item(
    state: WorkspaceState,
    project: Option<String>,
    name: String,
    slug: Option<String>,
    count: usize,
    current: bool,
) -> View {
    let id = format!("ember-project-item-{}", project.as_deref().unwrap_or("all"));
    let icon = if project.is_some() {
        icons::FOLDER
    } else {
        icons::GRID
    };
    let slug = slug.map(|slug| view! { <span class="ember-project-slug">{slug}</span> });
    let mut item = el("button")
        .attr("type", "button")
        .attr("id", id)
        .attr("class", "ember-project-item")
        .attr("title", name.clone())
        .on("click", move |_| {
            choose(state, project.clone());
            bridge::hide_popover(MENU_ID);
            bridge::focus(SWITCH_ID);
        });
    if current {
        item = item.attr("aria-current", "true");
    }
    item.child(outline(icon))
        .child(view! {
            <span class="ember-project-item-name">
                <span>{name}</span>
                {slug}
            </span>
        })
        .child(count_badge(count))
        .child(if current {
            outline(icons::CHECK)
        } else {
            View::Empty
        })
        .into()
}

/// A project that has nothing of one kind: its name before `rest`.
pub(super) fn empty_text(state: WorkspaceState, rest: &str) -> Option<String> {
    chosen_name(state).map(|name| format!("{name} {rest}"))
}
