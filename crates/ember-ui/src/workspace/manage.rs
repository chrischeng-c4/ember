//! Manage projects (`docs/design/projects.md`, sections 5.5 and 5.7).

use std::collections::BTreeMap;

use ember_domain::{
    AgentStatus, DEFAULT_PROJECT_ID, OPEN_TASK_STATUSES, Project, ProjectStatus, Task,
};
use weave::{View, el, view};
use weave_surface::{ButtonAction, ButtonAppearance, ButtonOptions, WeaveHandler, button};

use super::icons::{self, outline};
use super::project_dialogs::{continue_archive, open_archive, open_new, open_rename, send};
use super::projects::{load_projects, store_project};
use super::shared::failure_message;
use super::state::WorkspaceState;
use super::time::time_view;
use crate::bridge::{self, ApiError, encode_uri_component};
use crate::reactive::reactive_slot;

/// The Unarchive button next to the notice of an archived thread or task.
const ARCHIVE_UNARCHIVE_ID: &str = "ember-archive-unarchive";

const TITLE_ID: &str = "ember-screen-title";
const NEW_ID: &str = "ember-new-project";

/// Shows Manage projects in place of the four screens.
pub(super) fn open_manage(state: WorkspaceState) {
    state.leave_screen();
    state.managing.1.set(true);
    load_open_left(state);
    bridge::focus_or(TITLE_ID, TITLE_ID);
}

/// Asks how many tasks each unfinished archive still has open. The task list of
/// the screens leaves out archived projects.
pub(super) fn load_open_left(state: WorkspaceState) {
    let session = state.session.0.get_untracked();
    let pending: Vec<String> = state.projects.0.with_untracked(|list| {
        list.iter()
            .filter(|p| p.status == ProjectStatus::Archived && p.cleanup_pending)
            .map(|p| p.id.clone())
            .collect()
    });
    for id in pending {
        bridge::spawn_local(async move {
            let uri = format!("/api/v1/tasks?project_id={}", encode_uri_component(&id));
            let reply = bridge::api_get::<Vec<Task>>(&uri).await.map(|tasks| {
                tasks
                    .iter()
                    .filter(|t| OPEN_TASK_STATUSES.contains(&t.status))
                    .count()
            });
            apply_open_left(state, session, &id, reply);
        });
    }
}

/// The number of tasks that an unfinished archive still has open.
pub(super) fn apply_open_left(
    state: WorkspaceState,
    session: u64,
    id: &str,
    reply: Result<usize, ApiError>,
) {
    if session != state.session.0.get_untracked() {
        return;
    }
    state
        .open_left
        .1
        .update(|left: &mut BTreeMap<String, usize>| {
            match reply {
                Ok(count) => left.insert(id.to_owned(), count),
                Err(_) => left.remove(id),
            };
        });
}

fn find(state: WorkspaceState, id: &str) -> Option<Project> {
    state
        .projects
        .0
        .with_untracked(|list| list.iter().find(|p| p.id == id).cloned())
}

fn is_unarchiving(state: WorkspaceState, id: &str) -> bool {
    state.unarchiving.0.with_untracked(|set| set.contains(id))
}

/// Marks an unarchive as sent. Gives the session, or `None` if nothing is to be
/// sent.
pub(super) fn begin_unarchive(state: WorkspaceState, id: &str) -> Option<u64> {
    let project = find(state, id)?;
    if project.status != ProjectStatus::Archived
        || project.cleanup_pending
        || is_unarchiving(state, id)
    {
        return None;
    }
    state.clear_error();
    state.unarchiving.1.update(|set| {
        set.insert(id.to_owned());
    });
    Some(state.session.0.get_untracked())
}

/// Sends the unarchive of an archived project.
pub(super) fn unarchive(state: WorkspaceState, id: &str) {
    let Some(session) = begin_unarchive(state, id) else {
        return;
    };
    let id = id.to_owned();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/projects/{}/unarchive", encode_uri_component(&id));
        let reply = bridge::api_post_no_body::<Project>(&path).await;
        apply_unarchived(state, &id, session, reply);
    });
}

/// The Unarchive button next to the notice of a read-only thread or task.
pub(super) fn archive_notice_action(state: WorkspaceState, id: &str) -> View {
    let project = find(state, id);
    if project.is_none_or(|p| p.status != ProjectStatus::Archived || p.cleanup_pending) {
        return View::Empty;
    }
    let id = id.to_owned();
    view! {
        <button
            type="button"
            id=ARCHIVE_UNARCHIVE_ID
            class="ember-card-button"
            on:click=move |_| unarchive(state, &id)
        >
            "Unarchive"
        </button>
    }
}

pub(super) fn apply_unarchived(
    state: WorkspaceState,
    id: &str,
    session: u64,
    reply: Result<Project, ApiError>,
) {
    if session != state.session.0.get_untracked() || !is_unarchiving(state, id) {
        return;
    }
    state.unarchiving.1.update(|set| {
        set.remove(id);
    });
    let name = find(state, id).map_or_else(|| id.to_owned(), |p| p.name);
    match reply {
        Ok(project) => {
            // Asked before the lists are drawn again. A field in use keeps the focus.
            let own = format!("project-unarchive-{id}");
            let free = bridge::focus_is_free_or_on(&[&own, ARCHIVE_UNARCHIVE_ID]);
            // A linked task was shown read only; the list has it again.
            if state
                .linked_task
                .0
                .with_untracked(|t| t.as_ref().is_some_and(|t| t.project_id == id))
            {
                state.linked_task.1.set(None);
            }
            store_project(state, project);
            state.set_notice(format!(
                "{name} is active again. Its agents start working again within 15 minutes."
            ));
            // The button is gone with the archived state.
            if free {
                bridge::focus_or(TITLE_ID, TITLE_ID);
            }
        }
        Err(err) => {
            state.set_error(match err.code.as_str() {
                "PROJECT_CLEANUP_PENDING" => {
                    format!("{name} is not completely archived yet. Finish archiving first.")
                }
                "PROJECT_LIMIT" => {
                    "There are 100 active projects. Archive one to create another.".to_owned()
                }
                _ => failure_message("Unarchive project", &err),
            });
            load_projects(state);
        }
    }
}

fn row_button(
    id: String,
    label: &'static str,
    project: &str,
    icon: &'static str,
    off: bool,
    run: impl Fn(&str) + 'static,
) -> View {
    let opener = id.clone();
    let mut element = el("button")
        .attr("type", "button")
        .attr("id", id)
        .attr("class", "ember-card-button")
        .attr("aria-label", format!("{label} {project}"))
        .on("click", move |_| {
            if !off {
                run(&opener);
            }
        });
    if off {
        element = element.attr("aria-disabled", "true");
    }
    View::from(element.child(outline(icon)).child(label))
}

fn count(n: usize, one: &str, many: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

/// "6 threads · 3 agents · 2 open tasks", or that there is nothing yet.
fn contents(state: WorkspaceState, project: &Project) -> View {
    let loaded = state.threads_loaded.0.get()
        && state.tasks_loaded.0.get()
        && state.agents_loaded.0.get()
        && state.memories_loaded.0.get();
    if !loaded {
        return View::Empty;
    }
    let id = project.id.as_str();
    let threads = state
        .threads
        .0
        .with(|list| list.iter().filter(|t| t.project_id == id).count());
    let agents = state.agents.0.with(|list| {
        list.iter()
            .filter(|a| a.project_id == id && a.status == AgentStatus::Active)
            .count()
    });
    let (tasks, open) = state.tasks.0.with(|list| {
        let own = list.iter().filter(|t| t.project_id == id);
        own.fold((0, 0), |(all, open), t| {
            (
                all + 1,
                open + usize::from(OPEN_TASK_STATUSES.contains(&t.status)),
            )
        })
    });
    let memories = state
        .memories
        .0
        .with(|list| list.iter().filter(|m| m.project_id == id).count());
    if threads + agents + tasks + memories == 0 {
        let created = time_view(project.created_at);
        return view! { <span>"No content yet · Created " {created}</span> };
    }
    let open = match open {
        0 => "No open tasks".to_owned(),
        n => count(n, "open task", "open tasks"),
    };
    let text = format!(
        "{} · {} · {open}",
        count(threads, "thread", "threads"),
        count(agents, "agent", "agents")
    );
    view! { <span>{text}</span> }
}

fn active_row(state: WorkspaceState, project: Project) -> View {
    let general = project.id == DEFAULT_PROJECT_ID;
    let tag = if general {
        view! { <span class="ember-project-tag">"Default"</span> }
    } else {
        View::Empty
    };
    let note = if general {
        view! { <span>"New content from older apps goes here"</span> }
    } else {
        let shown = project.clone();
        reactive_slot("span", "ember-manage-contents", move || {
            contents(state, &shown)
        })
    };
    let id = project.id.clone();
    let rename = row_button(
        format!("project-rename-{id}"),
        "Rename",
        &project.name,
        icons::EDIT,
        false,
        {
            let id = id.clone();
            move |opener| open_rename(state, &id, opener)
        },
    );
    let archive = if general {
        View::Empty
    } else {
        row_button(
            format!("project-archive-{id}"),
            "Archive",
            &project.name,
            icons::ARCHIVE,
            false,
            move |opener| open_archive(state, &id, opener),
        )
    };
    view! {
        <li class="ember-manage-row">
            {outline(icons::FOLDER)}
            <div class="ember-manage-text">
                <span class="ember-manage-name"><strong>{project.name}</strong>{tag}</span>
                <span class="ember-manage-slug">{project.slug}</span>
                <span class="ember-manage-note">{note}</span>
            </div>
            <div class="ember-manage-actions">{rename}{archive}</div>
        </li>
    }
}

fn archived_row(state: WorkspaceState, project: Project) -> View {
    let id = project.id.clone();
    let pending = project.cleanup_pending;
    let name = project.name.clone();
    let unarchive_button = row_button(
        format!("project-unarchive-{id}"),
        "Unarchive",
        &name,
        icons::UNARCHIVE,
        pending,
        {
            let id = id.clone();
            move |_| unarchive(state, &id)
        },
    );
    let (tag, note, resume) = if pending {
        let project = id.clone();
        let note = reactive_slot("span", "ember-manage-left", move || {
            let left = state.open_left.0.with(|left| left.get(&project).copied());
            let first = match left {
                Some(1) => "1 task is not cancelled yet.".to_owned(),
                Some(n) if n > 0 => format!("{n} tasks are not cancelled yet."),
                _ => "Not all tasks are cancelled yet.".to_owned(),
            };
            let text = format!("{first} Finish archiving before you unarchive.");
            view! { <span>{text}</span> }
        });
        let resume = row_button(
            format!("project-continue-{id}"),
            "Continue archiving",
            &name,
            icons::ARCHIVE,
            false,
            move |opener| {
                if let Some(request) = continue_archive(state, &id, opener) {
                    send(state, request);
                }
            },
        );
        (
            view! { <span class="ember-project-tag ember-manage-unfinished">{outline(icons::WARNING)}"Archive not finished"</span> },
            note,
            resume,
        )
    } else {
        let when = project.archived_at.map_or(View::Empty, time_view);
        (
            View::Empty,
            view! { <span>"Archived " {when} " · Read only"</span> },
            View::Empty,
        )
    };
    view! {
        <li class="ember-manage-row">
            {outline(icons::FOLDER)}
            <div class="ember-manage-text">
                <span class="ember-manage-name"><strong>{project.name}</strong>{tag}</span>
                <span class="ember-manage-slug">{project.slug}</span>
                <span class="ember-manage-note">{note}</span>
            </div>
            <div class="ember-manage-actions">{unarchive_button}{resume}</div>
        </li>
    }
}

fn section(title: &'static str, rows: Vec<View>) -> View {
    if rows.is_empty() {
        return View::Empty;
    }
    view! {
        <h3 class="ember-manage-section">{title}</h3>
        <ul class="ember-manage-list">{View::Fragment(rows)}</ul>
    }
}

fn new_project(state: WorkspaceState) -> View {
    let button = button(
        ButtonOptions::new(
            NEW_ID,
            "New project",
            ButtonAction::Command(WeaveHandler::new(move |_| open_new(state, NEW_ID))),
        )
        .appearance(ButtonAppearance::Filled)
        .leading_icon(weave_surface::MaterialSymbol::Add),
    )
    .unwrap_or(View::Empty);
    view! { <div class="ember-manage-new">{button}</div> }
}

fn render_list(state: WorkspaceState) -> View {
    // A list that is read again draws the rows again; the focus stays.
    bridge::keep_focus();
    if !state.projects_loaded.0.get() {
        if !state.projects_failed.0.get() {
            return view! { <p class="ember-manage-empty" role="status">"Loading projects…"</p> };
        }
        let retry = button(
            ButtonOptions::new(
                "ember-manage-retry",
                "Retry",
                ButtonAction::Command(WeaveHandler::new(move |_| load_projects(state))),
            )
            .appearance(ButtonAppearance::Tonal),
        )
        .unwrap_or(View::Empty);
        return view! {
            <div class="ember-manage-empty" role="alert">
                <p><strong>"Could not load projects."</strong></p>
                <p>"Check your connection and try again."</p>
                {retry}
            </div>
        };
    }
    let can_create = state.can_create.0.get();
    let list = state.projects.0.get();
    let create = if can_create {
        new_project(state)
    } else {
        view! { <p class="ember-manage-off">"Creating projects is turned off."</p> }
    };
    if list.iter().all(|p| p.id == DEFAULT_PROJECT_ID) && can_create {
        return view! {
            <div class="ember-manage-empty">
                {outline(icons::FOLDER)}
                <p><strong>"No projects yet"</strong></p>
                <p>"Everything is in General. Create a project to keep its threads, tasks, agents and memories apart."</p>
                {create}
            </div>
        };
    }
    let (active, archived): (Vec<Project>, Vec<Project>) = list
        .into_iter()
        .partition(|p| p.status == ProjectStatus::Active);
    let active = active.into_iter().map(|p| active_row(state, p)).collect();
    let archived = archived
        .into_iter()
        .map(|p| archived_row(state, p))
        .collect();
    view! {
        <div>
            {create}
            {section("Active", active)}
            {section("Archived", archived)}
        </div>
    }
}

pub(super) fn render_manage(state: WorkspaceState) -> View {
    view! {
        <section class="ember-manage">
            <h2 id="ember-screen-title" tabindex="-1">"Projects"</h2>
            <p class="ember-manage-blurb">"Agents see only their own project. People see all projects."</p>
            {reactive_slot("div", "ember-manage-body", move || render_list(state))}
        </section>
    }
}
