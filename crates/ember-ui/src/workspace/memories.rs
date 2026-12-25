//! Memories screen.

use ember_domain::{MemoryEntry, MemoryScope, PutMemoryRequest};
use weave::{View, el, view};
use weave_surface::{
    ButtonAction, ButtonAppearance, ButtonOptions, MaterialSymbol, TextFieldKind, TextFieldLines,
    TextFieldOptions, WeaveHandler, button, text_field,
};

use super::agents::load_agents;
use super::confirm::{open_confirm, render_confirm};
use super::icons::{self, outline};
use super::projects::{
    NoProject, empty_text, multi, project_field, project_for_new, project_tag, shows, tagged,
    thread_project,
};
use super::shared::{
    failure_message, form_alert, form_dialog, new_button, parse_csv_list, screen_header,
};
use super::state::{ConfirmKind, MemoryErrors, MemoryScopeFilter, SignalPair, Tab, WorkspaceState};
use super::threads::{empty_state, load_failure, skeleton};
use super::time::time_view;
use crate::bridge::{self, ApiError, encode_uri_component};
use crate::reactive::reactive_slot;

const DIALOG_ID: &str = "ember-memory-dialog";
const NEW_ID: &str = "ember-memory-new";
const TITLE_ID: &str = "ember-memory-title";
const SUMMARY_ID: &str = "ember-memory-summary";

pub(super) fn load_memories(state: WorkspaceState) {
    let query = state.memory_searched.0.get_untracked();
    let scope = state.memory_scope.0.get_untracked();
    let seq = begin_memories_load(state);
    bridge::spawn_local(async move {
        let path = build_memories_url(&query, scope);
        let reply = bridge::api_get::<Vec<MemoryEntry>>(&path).await;
        apply_memories(state, seq, reply);
    });
}

pub(super) fn begin_memories_load(state: WorkspaceState) -> u64 {
    let seq = state.memories_requested.0.get_untracked() + 1;
    state.memories_requested.1.set(seq);
    seq
}

pub(super) fn apply_memories(
    state: WorkspaceState,
    seq: u64,
    reply: Result<Vec<MemoryEntry>, ApiError>,
) {
    // A slow reply must not undo a newer one.
    if seq <= state.memories_applied.0.get_untracked() {
        return;
    }
    state.memories_applied.1.set(seq);
    let failed = reply.is_err();
    match reply {
        Ok(list) => {
            // The author may be an agent that registered since the agents were loaded.
            if list.iter().any(|m| has_unlisted_author(state, m)) {
                load_agents(state);
            }
            if state.memories.0.with_untracked(|old| *old != list) {
                state.memories.1.set(list);
            }
        }
        Err(err) => state.set_error(format!("Failed to load memories: {err}")),
    }
    if state.memories_failed.0.get_untracked() != failed {
        state.memories_failed.1.set(failed);
    }
    if !state.memories_loaded.0.get_untracked() {
        state.memories_loaded.1.set(true);
    }
}

/// A shared memory by neither the signed-in user nor a listed agent.
fn has_unlisted_author(state: WorkspaceState, memory: &MemoryEntry) -> bool {
    let by = &memory.created_by;
    memory.scope == MemoryScope::Shared
        && state
            .account
            .0
            .with_untracked(|uid| uid.as_ref() != Some(by))
        && state
            .agents
            .0
            .with_untracked(|agents| !agents.iter().any(|a| &a.id == by))
}

/// Makes replies to earlier loads out of date.
fn outdate_loads(state: WorkspaceState) {
    state
        .memories_applied
        .1
        .set(state.memories_requested.0.get_untracked());
}

/// Forgets what belongs to the user who signs out.
pub(super) fn reset_memories(state: WorkspaceState) {
    state.session.1.update(|n| *n += 1);
    outdate_loads(state);
    state.memories_loaded.1.set(false);
    state.memories_failed.1.set(false);
    state.memory_query.1.set(String::new());
    state.memory_searched.1.set(String::new());
    state.memory_scope.1.set(MemoryScopeFilter::All);
    state.memory_saving.1.set(false);
    state.memory_errors.1.set(MemoryErrors::default());
    clear_memory_form(state);
}

fn clear_memory_form(state: WorkspaceState) {
    state.new_mem_title.1.set(String::new());
    state.new_mem_summary.1.set(String::new());
    state.new_mem_tags.1.set(String::new());
    state.new_mem_project.1.set(String::new());
    state.new_mem_nonce.1.update(|n| *n += 1);
}

fn reload(state: WorkspaceState) {
    state.clear_error();
    outdate_loads(state);
    state.memories_failed.1.set(false);
    state.memories_loaded.1.set(false);
    load_memories(state);
}

/// Asks for the list with the text now in the search field.
fn search_memories(state: WorkspaceState) {
    state
        .memory_searched
        .1
        .set(state.memory_query.0.get_untracked());
    reload(state);
}

fn retry_memories(state: WorkspaceState) {
    state.clear_error();
    state.memories_failed.1.set(false);
    if state.memories.0.with_untracked(Vec::is_empty) {
        state.memories_loaded.1.set(false);
    }
    load_memories(state);
}

/// Takes a deleted memory off the list, ahead of the next load.
pub(super) fn forget_memory(state: WorkspaceState, id: &str) {
    outdate_loads(state);
    state.memories.1.update(|list| list.retain(|m| m.id != id));
}

fn build_memories_url(query: &str, scope: MemoryScopeFilter) -> String {
    let mut params = Vec::new();
    if scope == MemoryScopeFilter::Shared {
        params.push("scope=shared".to_owned());
    }
    let trimmed = query.trim();
    if !trimmed.is_empty() {
        params.push(format!("q={}", encode_uri_component(trimmed)));
    }
    if params.is_empty() {
        "/api/v1/memories".to_owned()
    } else {
        format!("/api/v1/memories?{}", params.join("&"))
    }
}

pub(super) fn render_memories_tab(state: WorkspaceState) -> View {
    let form = reactive_slot("div", "ember-form-body", move || render_memory_form(state));
    view! {
        <section class="ember-screen">
            {screen_header(
                "Memories",
                "Shared long-term knowledge and context accessible to humans and agents.",
                "ember-memories-refresh",
                "Refresh memories",
                move || reload(state),
            )}
            {new_button(DIALOG_ID, NEW_ID, "New Memory", TITLE_ID)}
            {render_search(state)}
            {form_dialog(DIALOG_ID, "ember-memory-close", NEW_ID, "Add Shared Memory", form)}
            {reactive_slot("div", "ember-screen-status", move || render_memory_status(state))}
            {reactive_slot("div", "ember-screen-grid", move || render_memory_cards(state))}
            {reactive_slot("div", "ember-confirm-slot", move || render_confirm(state))}
        </section>
    }
}

fn render_search(state: WorkspaceState) -> View {
    let chip = move |scope: MemoryScopeFilter, label: &'static str| {
        let pressed = move || {
            if state.memory_scope.0.get() == scope {
                "true"
            } else {
                "false"
            }
        };
        view! {
            <button
                type="button"
                class="ember-chip"
                aria-pressed=pressed
                on:click=move |_| {
                    state.memory_scope.1.set(scope);
                    search_memories(state);
                }
            >
                {label}
            </button>
        }
    };
    let value = state.memory_query.0.get_untracked();
    let field = text_field(
        TextFieldOptions::new("ember-memory-search", "q", "Search")
            .kind(TextFieldKind::Search)
            .trailing_icon(MaterialSymbol::Search)
            .value(&value)
            .placeholder("Search memories by keyword...")
            .on_input(WeaveHandler::new(move |ev: weave::Event| {
                if let Some(v) = ev.target_value() {
                    state.memory_query.1.set(v);
                }
            })),
    )
    .unwrap_or(View::Empty);
    let query = el("div")
        .attr("class", "ember-search-field")
        .on("keydown", move |ev: weave::Event| {
            let press = bridge::key_press(&ev);
            if press.key == "Enter" && !press.composing {
                search_memories(state);
            }
        })
        .child(field);
    let search = button(
        ButtonOptions::new(
            "ember-memory-search-button",
            "Search",
            ButtonAction::Command(WeaveHandler::new(move |_| search_memories(state))),
        )
        .appearance(ButtonAppearance::Tonal),
    );
    view! {
        <div class="ember-search">
            {View::from(query)}
            <div class="ember-chips" role="group" aria-label="Scope filter">
                {chip(MemoryScopeFilter::All, "All")}
                {chip(MemoryScopeFilter::Shared, "Shared")}
            </div>
            {search}
        </div>
    }
}

fn render_memory_form(state: WorkspaceState) -> View {
    let _nonce = state.new_mem_nonce.0.get();
    let errors = state.memory_errors.0.get();
    let saving = state.memory_saving.0.get();
    bridge::keep_focus();
    let field = |id: &'static str,
                 name: &'static str,
                 label: &'static str,
                 placeholder: &'static str,
                 lines: TextFieldLines,
                 signal: SignalPair<String>,
                 error: Option<&str>| {
        let value = signal.0.get_untracked();
        let mut options = TextFieldOptions::new(id, name, label)
            .lines(lines)
            .value(&value)
            .placeholder(placeholder)
            .on_input(WeaveHandler::new(move |ev: weave::Event| {
                if let Some(v) = ev.target_value() {
                    signal.1.set(v);
                }
            }));
        if let Some(message) = error {
            options = options.error(message);
        }
        text_field(options).unwrap_or(View::Empty)
    };
    // Enter saves from the one-line fields; in the summary it starts a line.
    let line_fields = el("div")
        .attr("class", "ember-form-fields")
        .on("keydown", move |ev: weave::Event| {
            let press = bridge::key_press(&ev);
            if press.key == "Enter" && !press.composing {
                save_memory(state);
            }
        })
        .child(field(
            TITLE_ID,
            "title",
            "Title",
            "Deployment convention",
            TextFieldLines::SingleLine,
            state.new_mem_title,
            errors.title.as_deref(),
        ))
        .child(field(
            "ember-memory-tags",
            "tags",
            "Tags (comma-separated)",
            "ops, deploy, prod",
            TextFieldLines::SingleLine,
            state.new_mem_tags,
            None,
        ));
    let summary = field(
        SUMMARY_ID,
        "summary",
        "Summary",
        "Concise fact, decision, or runbook note...",
        TextFieldLines::Multiline(3),
        state.new_mem_summary,
        errors.summary.as_deref(),
    );
    let submit = button(
        ButtonOptions::new(
            "ember-memory-save",
            if saving { "Saving..." } else { "Save Memory" },
            ButtonAction::Command(WeaveHandler::new(move |_| save_memory(state))),
        )
        .leading_icon(MaterialSymbol::Check),
    );
    view! {
        <h3 class="ember-form-title">"Add Shared Memory"</h3>
        {View::from(line_fields)}
        {project_field(
            state,
            "ember-memory-project",
            state.new_mem_project,
            errors.project.as_deref(),
        )}
        {summary}
        {form_alert(errors.form)}
        <div class="ember-form-actions">{submit}</div>
    }
}

/// Checks the form and marks it as being sent. `None` if nothing is to be sent.
pub(super) fn begin_save(state: WorkspaceState) -> Option<(PutMemoryRequest, u64)> {
    if state.memory_saving.0.get_untracked() {
        return None;
    }
    let title = state.new_mem_title.0.get_untracked().trim().to_owned();
    let summary = state.new_mem_summary.0.get_untracked().trim().to_owned();
    let project = project_for_new(state, &state.new_mem_project.0.get_untracked());
    if title.is_empty() || summary.is_empty() || project.is_err() {
        state.memory_errors.1.set(MemoryErrors {
            title: title.is_empty().then(|| "Title is required.".into()),
            summary: summary.is_empty().then(|| "Summary is required.".into()),
            project: (project == Err(NoProject::NotChosen))
                .then(|| "Choose a project for this memory.".into()),
            form: project
                .as_ref()
                .err()
                .filter(|why| **why != NoProject::NotChosen)
                .map(|why| why.message().into()),
        });
        bridge::focus(if title.is_empty() {
            TITLE_ID
        } else if summary.is_empty() {
            SUMMARY_ID
        } else {
            "ember-memory-project"
        });
        return None;
    }
    let project_id = project.ok();
    // A thread of another project is not a source of this memory, nor is one
    // whose project is not known while there are several.
    let source_thread_id = state.selected_thread_id.0.get_untracked().filter(|thread| {
        weave::untrack(|| {
            !multi(state)
                || thread_project(state, thread)
                    .zip(project_id.as_ref())
                    .is_some_and(|(of, project)| ember_domain::same_project(&of, project))
        })
    });
    state.clear_error();
    state.memory_errors.1.set(MemoryErrors::default());
    state.memory_saving.1.set(true);
    let request = PutMemoryRequest {
        project_id,
        id: None,
        scope: MemoryScope::Shared,
        title,
        summary,
        tags: parse_csv_list(&state.new_mem_tags.0.get_untracked()),
        source_thread_id,
        embedding: None,
    };
    Some((request, state.session.0.get_untracked()))
}

fn save_memory(state: WorkspaceState) {
    let Some((request, session)) = begin_save(state) else {
        return;
    };
    bridge::spawn_local(async move {
        let reply = bridge::api_post::<_, MemoryEntry>("/api/v1/memories", &request).await;
        apply_saved(state, session, reply);
    });
}

fn apply_saved(state: WorkspaceState, session: u64, reply: Result<MemoryEntry, ApiError>) {
    if session != state.session.0.get_untracked() {
        return;
    }
    state.memory_saving.1.set(false);
    match reply {
        Ok(entry) => {
            clear_memory_form(state);
            bridge::close_modal(DIALOG_ID);
            outdate_loads(state);
            state.memories.1.update(|list| {
                list.retain(|m| m.id != entry.id);
                list.insert(0, entry);
            });
            load_memories(state);
            state.set_notice("Memory saved.");
        }
        Err(err) => {
            let message = failure_message("Save memory", &err);
            if state.active_tab.0.get_untracked() == Tab::Memories {
                state.memory_errors.1.set(MemoryErrors {
                    form: Some(message),
                    ..MemoryErrors::default()
                });
            } else {
                state.set_error(message);
            }
        }
    }
}

fn render_memory_status(state: WorkspaceState) -> View {
    if !state.memories_loaded.0.get() {
        return skeleton("Loading memories");
    }
    if state.memories_failed.0.get() {
        return load_failure(
            "ember-memories-retry",
            "Could not load memories.",
            move || retry_memories(state),
        );
    }
    let any = state
        .memories
        .0
        .get()
        .iter()
        .any(|m| shows(state, &m.project_id));
    if any {
        return View::Empty;
    }
    let searching = !state.memory_searched.0.get().trim().is_empty();
    match empty_text(state, "has no memories yet.").filter(|_| !searching) {
        Some(text) => empty_state(icons::MEMORIES, None, text),
        None => empty_state(icons::MEMORIES, None, "No memories found."),
    }
}

fn render_memory_cards(state: WorkspaceState) -> View {
    bridge::keep_focus();
    if !state.memories_loaded.0.get() {
        return View::Empty;
    }
    View::Fragment(
        state
            .memories
            .0
            .get()
            .into_iter()
            .filter(|memory| shows(state, &memory.project_id))
            .map(|memory| render_memory_card(state, memory))
            .collect(),
    )
}

/// Who wrote a shared memory, without showing any id.
///
/// `created_by` is a bare user or agent id with no mark of which it is, so only
/// the signed-in user and the listed agents can be told apart.
fn author_tag(state: WorkspaceState, created_by: String) -> View {
    // The user and the agents may arrive after the memories.
    let label = move || {
        let own = state
            .auth_user
            .0
            .with(|u| u.as_ref().is_some_and(|u| u.uid == created_by));
        if own {
            return "By You".to_owned();
        }
        let name = state.agents.0.with(|agents| {
            let agent = agents.iter().find(|a| a.id == created_by);
            agent.map(|a| format!("By {}", a.name))
        });
        name.unwrap_or_else(|| {
            // A whole list has every agent, revoked ones too.
            if state.agents_loaded.0.get() && !state.agents_failed.0.get() {
                "By another user".to_owned()
            } else {
                "By another user or agent".to_owned()
            }
        })
    };
    view! { <span class="ember-tag">{label}</span> }
}

fn render_memory_card(state: WorkspaceState, memory: MemoryEntry) -> View {
    let id = memory.id.clone();
    let title = memory.title.clone();
    let delete = el("button")
        .attr("type", "button")
        .attr("id", format!("memory-delete-{}", memory.id))
        .attr("class", "ember-card-button ember-card-danger")
        .attr("aria-label", format!("Delete: {}", memory.title))
        .on("click", move |_| {
            open_confirm(state, ConfirmKind::Delete, &id, &title);
        })
        .child(outline(icons::TRASH))
        .child("Delete");
    // An agent's own memory already names it.
    let author = if memory.scope == MemoryScope::Shared {
        author_tag(state, memory.created_by.clone())
    } else {
        View::Empty
    };
    let scope = match memory.scope {
        MemoryScope::Shared => {
            let text = if tagged(state) {
                "Shared in project"
            } else {
                "Shared"
            };
            view! { <span class="ember-tag ember-tag-scope">{text}</span> }
        }
        // The agents may arrive after the memories.
        MemoryScope::Agent(agent_id) => {
            let name = move || {
                state.agents.0.with(|agents| {
                    let found = agents.iter().find(|a| a.id == agent_id);
                    format!("Agent: {}", found.map_or(&agent_id, |a| &a.slug))
                })
            };
            view! { <span class="ember-tag ember-tag-scope">{name}</span> }
        }
    };
    let project = project_tag(state, &memory.project_id);
    let tags: Vec<View> = memory
        .tags
        .iter()
        .map(|t| view! { <span class="ember-tag">{t.clone()}</span> })
        .collect();

    view! {
        <article class="ember-item">
            <div class="ember-item-top">
                <h3>{memory.title}</h3>
                {scope}
            </div>
            <p class="ember-item-text">{memory.summary}</p>
            <div class="ember-tags">{project}{author}{tags}</div>
            <div class="ember-item-foot">
                <span class="ember-timestamp">{time_view(memory.updated_at)}</span>
                {View::from(delete)}
            </div>
        </article>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn html(view: View) -> String {
        weave::render(view).html
    }

    fn memory(id: &str, title: &str) -> MemoryEntry {
        MemoryEntry {
            id: id.into(),
            project_id: "default".into(),
            scope: MemoryScope::Shared,
            title: title.into(),
            summary: "Summary".into(),
            tags: vec!["ops".into()],
            source_thread_id: None,
            embedding: None,
            created_by: "user-a".into(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn loaded(memories: Vec<MemoryEntry>) -> WorkspaceState {
        let state = WorkspaceState::new();
        // Creating needs the project list; none stored means General.
        state.projects_loaded.1.set(true);
        state.active_tab.1.set(Tab::Memories);
        let seq = begin_memories_load(state);
        apply_memories(state, seq, Ok(memories));
        state
    }

    fn error(status: u16, code: &str) -> ApiError {
        ApiError {
            status,
            code: code.into(),
            message: "detail".into(),
        }
    }

    fn list(state: WorkspaceState) -> String {
        html(render_memory_status(state)) + &html(render_memory_cards(state))
    }

    fn submit(state: WorkspaceState) -> (PutMemoryRequest, u64) {
        state.new_mem_title.1.set(" Title ".into());
        state.new_mem_summary.1.set("Fact".into());
        begin_save(state).expect("a full form is sent")
    }

    #[test]
    fn memories_url_carries_scope_and_query() {
        assert_eq!(
            build_memories_url("", MemoryScopeFilter::All),
            "/api/v1/memories"
        );
        assert_eq!(
            build_memories_url("deploy plan", MemoryScopeFilter::Shared),
            "/api/v1/memories?scope=shared&q=deploy%20plan"
        );
    }

    #[test]
    fn loading_failure_and_empty_are_told_apart() {
        let state = WorkspaceState::new();
        assert!(list(state).contains("aria-label=\"Loading memories\""));

        let seq = begin_memories_load(state);
        apply_memories(state, seq, Err(error(503, "BUSY")));
        let out = list(state);
        assert!(out.contains("Could not load memories."), "{out}");
        assert!(out.contains("Retry"), "{out}");
        assert!(!out.contains("No memories found."), "{out}");

        let seq = begin_memories_load(state);
        apply_memories(state, seq, Ok(Vec::new()));
        assert!(list(state).contains("No memories found."));
    }

    #[test]
    fn a_failed_reload_keeps_the_list() {
        let state = loaded(vec![memory("m1", "Kept")]);
        let seq = begin_memories_load(state);
        apply_memories(state, seq, Err(error(0, "NETWORK")));
        let out = list(state);
        assert!(out.contains("Kept"), "{out}");
        assert!(out.contains("Could not load memories."), "{out}");
    }

    #[test]
    fn a_new_search_shows_the_skeleton_and_drops_older_replies() {
        let state = loaded(vec![memory("m1", "Before")]);
        let old = begin_memories_load(state);
        state.memory_query.1.set("deploy".into());
        assert_eq!(state.memory_searched.0.get_untracked(), "");
        search_memories(state);
        assert_eq!(state.memory_searched.0.get_untracked(), "deploy");
        apply_memories(state, old, Ok(vec![memory("m2", "Stale")]));
        let out = list(state);
        assert!(out.contains("ember-skeleton"), "{out}");
        assert!(!out.contains("Stale"), "{out}");
    }

    #[test]
    fn cards_show_text_as_text_and_name_what_delete_removes() {
        let mut entry = memory("m1", "<b>Rule</b>");
        entry.summary = "<script>1</script>".into();
        entry.scope = MemoryScope::Agent("a1".into());
        let out = list(loaded(vec![entry]));
        assert!(!out.contains("<b>") && !out.contains("<script"), "{out}");
        assert!(out.contains("Agent: a1"), "{out}");
        assert!(out.contains("id=\"memory-delete-m1\""), "{out}");
        assert!(out.contains("aria-label=\"Delete: &lt;b&gt;Rule"), "{out}");
    }

    #[test]
    fn missing_fields_are_reported_at_each_field() {
        let state = loaded(Vec::new());
        assert!(begin_save(state).is_none());
        let out = html(render_memory_form(state));
        assert!(out.contains("Title is required."), "{out}");
        assert!(out.contains("Summary is required."), "{out}");
        assert!(out.contains("<textarea"), "{out}");
    }

    #[test]
    fn a_save_is_sent_once_and_each_failure_is_explained_with_the_input_kept() {
        for (status, code, text) in [
            (403, "FORBIDDEN", "not allowed"),
            (409, "CONFLICT", "Refresh"),
            (503, "BUSY", "busy"),
        ] {
            let state = loaded(Vec::new());
            let (request, session) = submit(state);
            assert_eq!(request.title, "Title");
            assert!(begin_save(state).is_none(), "a second click");
            assert!(html(render_memory_form(state)).contains("Saving..."));

            apply_saved(state, session, Err(error(status, code)));
            let out = html(render_memory_form(state));
            assert!(out.contains(text), "{status}: {out}");
            assert!(out.contains("detail"), "{out}");
            assert!(out.contains("value=\" Title \""), "{out}");
            assert!(begin_save(state).is_some());
        }
    }

    #[test]
    fn a_failure_after_leaving_the_screen_is_said_in_the_banner() {
        let state = loaded(Vec::new());
        let (_, session) = submit(state);
        state.show_tab(Tab::Tasks);
        apply_saved(state, session, Err(error(409, "CONFLICT")));
        let banner = state.error_banner.0.get_untracked().unwrap_or_default();
        assert!(banner.contains("Refresh"), "{banner}");
        assert!(state.memory_errors.0.get_untracked().form.is_none());
    }

    #[test]
    fn a_saved_memory_appears_and_clears_the_form() {
        let state = loaded(Vec::new());
        let (_, session) = submit(state);
        apply_saved(state, session, Ok(memory("m9", "Title")));
        assert!(state.new_mem_title.0.get_untracked().is_empty());
        assert!(list(state).contains("memory-delete-m9"));
        let notice = state.notice_banner.0.get_untracked().unwrap_or_default();
        assert_eq!(notice, "Memory saved.");
    }

    #[test]
    fn signing_out_forgets_the_form_and_late_replies() {
        let state = loaded(vec![memory("m1", "One")]);
        let load = begin_memories_load(state);
        let (_, session) = submit(state);
        state.memories.1.set(Vec::new());
        reset_memories(state);
        apply_memories(state, load, Ok(vec![memory("m1", "One")]));
        apply_saved(state, session, Ok(memory("m2", "Two")));
        assert!(state.memories.0.get_untracked().is_empty());
        assert!(state.new_mem_title.0.get_untracked().is_empty());
        assert!(state.notice_banner.0.get_untracked().is_none());
    }

    #[test]
    fn the_screen_has_search_filters_refresh_and_the_form_dialog() {
        let out = html(render_memories_tab(WorkspaceState::new()));
        for text in [
            "aria-label=\"Refresh memories\"",
            "aria-label=\"Scope filter\"",
            "type=\"search\"",
            "New Memory",
            "<dialog",
        ] {
            assert!(out.contains(text), "{text}: {out}");
        }
    }

    #[test]
    fn a_shared_card_says_who_wrote_it_before_the_tags() {
        let by = |id: &str, who: &str| {
            let mut m = memory(id, "t");
            m.created_by = who.into();
            m
        };
        let mut own_note = by("m4", "agent-1");
        own_note.scope = MemoryScope::Agent("agent-1".into());
        let state = loaded(vec![
            by("m1", "user-a"),
            by("m2", "agent-1"),
            by("m3", "someone-else"),
            own_note,
        ]);
        state.auth_user.1.set(Some(crate::bridge::AuthUser {
            uid: "user-a".into(),
            email: "a@example.test".into(),
            display_name: String::new(),
            is_demo: false,
            token_sign_in: None,
        }));
        let labels = |out: &str| -> Vec<String> {
            out.split("<span class=\"ember-tag\">By ")
                .skip(1)
                .map(|rest| rest.split('<').next().unwrap_or_default().to_owned())
                .collect()
        };
        let draw = || weave::render(render_memory_cards(state)).html;

        // Without the agents list, an id may be a person or an agent.
        let out = draw();
        assert_eq!(
            labels(&out),
            ["You", "another user or agent", "another user or agent"]
        );

        state.agents.1.set(vec![ember_domain::AgentProfile {
            id: "agent-1".into(),
            project_id: "default".into(),
            name: "<b>Builder</b>".into(),
            slug: "builder".into(),
            description: String::new(),
            capabilities: Vec::new(),
            status: ember_domain::AgentStatus::Revoked,
            key_prefix: "emb".into(),
            last_polled_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revoked_at: None,
            mentions_read_at: None,
            machine_id: None,
            created_by: None,
            key_version: None,
            registration: Default::default(),
        }]);
        state.agents_loaded.1.set(true);
        let out = draw();
        assert_eq!(labels(&out).len(), 3, "not on the agent's own note: {out}");
        assert_eq!(labels(&out)[1], "&lt;b&gt;Builder&lt;/b&gt;");
        assert_eq!(labels(&out)[2], "another user");
        assert!(out.contains("Agent: builder"), "{out}");
        for hidden in ["someone-else", "user-a", "a@example.test"] {
            assert!(!out.contains(hidden), "{hidden}: {out}");
        }
        assert!(out.find("By You") < out.find(">ops<"), "before the tags");

        state.agents_failed.1.set(true);
        assert_eq!(labels(&draw())[2], "another user or agent");
    }

    #[test]
    fn a_shared_memory_by_an_unlisted_author_reloads_the_agents() {
        let state = WorkspaceState::new();
        let asked = || state.agents_requested.0.get_untracked();
        let mut mine = memory("m1", "t");
        mine.created_by = "user-a".into();
        state.account.1.set(Some("user-a".into()));
        let seq = begin_memories_load(state);
        apply_memories(state, seq, Ok(vec![mine.clone()]));
        assert_eq!(asked(), 0, "own memories need no agent list");

        // It may be an agent that registered after the list was loaded.
        let mut other = memory("m2", "t");
        other.created_by = "agent-new".into();
        let seq = begin_memories_load(state);
        apply_memories(state, seq, Ok(vec![mine, other]));
        assert_eq!(asked(), 1);
    }

    #[test]
    fn memory_times_are_time_elements() {
        let state = WorkspaceState::new();
        let out = html(render_memory_card(state, memory("m1", "Note")));
        assert!(out.contains("<time "), "{out}");
        assert!(!out.contains("UTC"), "{out}");
    }
}
