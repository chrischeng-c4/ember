//! Memories screen.

use ember_domain::{MemoryEntry, MemoryScope, PutMemoryRequest};
use weave::{View, view};

use super::shared::{format_timestamp, parse_csv_list};
use super::state::{MemoryScopeFilter, WorkspaceState};
use crate::bridge::{self, ApiError, encode_uri_component};
use crate::reactive::reactive_slot;

pub(super) fn load_memories(state: WorkspaceState) {
    let query = state.memory_query.0.get_untracked();
    let scope = state.memory_scope.0.get_untracked();
    bridge::spawn_local(async move {
        let path = build_memories_url(&query, scope);
        match bridge::api_get::<Vec<MemoryEntry>>(&path).await {
            Ok(list) => state.memories.1.set(list),
            Err(err) => state.set_error(format!("Failed to load memories: {err}")),
        }
    });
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
    let scope_btn = move |scope: MemoryScopeFilter, label: &'static str| {
        let cls = move || {
            if state.memory_scope.0.get() == scope {
                "ember-filter-pill ember-filter-active"
            } else {
                "ember-filter-pill"
            }
        };
        view! {
            <button
                type="button"
                class=cls
                on:click=move |_| {
                    state.memory_scope.1.set(scope);
                    load_memories(state);
                }
            >
                {label}
            </button>
        }
    };

    view! {
        <section class="ember-section">
            <div class="ember-section-header">
                <div>
                    <h2>"Memories"</h2>
                    <p class="ember-muted">"Shared long-term knowledge and context accessible to humans and agents."</p>
                </div>
            </div>

            <div class="ember-search-bar">
                <input
                    type="search"
                    class="ember-input"
                    placeholder="Search memories by keyword..."
                    on:input=move |ev| {
                        if let Some(v) = ev.target_value() {
                            state.memory_query.1.set(v);
                        }
                    }
                />
                <div class="ember-filter-bar">
                    {scope_btn(MemoryScopeFilter::All, "All")}
                    {scope_btn(MemoryScopeFilter::Shared, "Shared")}
                </div>
                <button
                    type="button"
                    class="ember-btn ember-btn-secondary ember-btn-sm"
                    on:click=move |_| load_memories(state)
                >
                    "Search"
                </button>
            </div>

            {reactive_slot("div", "ember-create-memory-wrap", move || {
                let _nonce = state.new_mem_nonce.0.get();
                view! {
                    <div class="ember-card ember-form-card">
                        <h3>"Add Shared Memory"</h3>
                        <div class="ember-form-grid">
                            <label class="ember-field">
                                <span>"Title"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="Deployment convention"
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_mem_title.1.set(v);
                                        }
                                    }
                                />
                            </label>
                            <label class="ember-field">
                                <span>"Tags (comma-separated)"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="ops, deploy, prod"
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_mem_tags.1.set(v);
                                        }
                                    }
                                />
                            </label>
                            <label class="ember-field ember-field-wide">
                                <span>"Summary"</span>
                                <textarea
                                    class="ember-textarea"
                                    rows="2"
                                    placeholder="Concise fact, decision, or runbook note..."
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_mem_summary.1.set(v);
                                        }
                                    }
                                ></textarea>
                            </label>
                        </div>
                        <button
                            type="button"
                            class="ember-btn ember-btn-primary"
                            on:click=move |_| create_memory(state)
                        >
                            "Save Memory"
                        </button>
                    </div>
                }
            })}

            {reactive_slot("div", "ember-card-grid", move || {
                render_memory_cards(state)
            })}
        </section>
    }
}

fn create_memory(state: WorkspaceState) {
    let title = state.new_mem_title.0.get_untracked().trim().to_owned();
    let summary = state.new_mem_summary.0.get_untracked().trim().to_owned();
    if title.is_empty() || summary.is_empty() {
        state.set_error("Memory title and summary are required.");
        return;
    }
    let tags = parse_csv_list(&state.new_mem_tags.0.get_untracked());
    state.clear_error();

    let req = PutMemoryRequest {
        id: None,
        scope: MemoryScope::Shared,
        title,
        summary,
        tags,
        source_thread_id: state.selected_thread_id.0.get_untracked(),
        embedding: None,
    };

    bridge::spawn_local(async move {
        match bridge::api_post::<_, MemoryEntry>("/api/v1/memories", &req).await {
            Ok(_) => {
                state.new_mem_title.1.set(String::new());
                state.new_mem_summary.1.set(String::new());
                state.new_mem_tags.1.set(String::new());
                state.new_mem_nonce.1.update(|n| *n += 1);
                load_memories(state);
                state.set_notice("Memory saved.");
            }
            Err(err) => state.set_error(format!("Failed to save memory: {err}")),
        }
    });
}

fn render_memory_cards(state: WorkspaceState) -> View {
    let memories = state.memories.0.get();
    if memories.is_empty() {
        return view! {
            <div class="ember-empty-state">
                <p>"No memories found."</p>
            </div>
        };
    }

    let cards: Vec<View> = memories
        .into_iter()
        .map(|mem| {
            let scope_label = match &mem.scope {
                MemoryScope::Shared => "Shared".to_owned(),
                MemoryScope::Agent(id) => format!("Agent: {id}"),
            };
            let tags: Vec<View> = mem
                .tags
                .iter()
                .map(|t| view! { <span class="ember-pill">{format!("#{t}")}</span> })
                .collect();
            let delete_id = mem.id.clone();

            view! {
                <article class="ember-card">
                    <div class="ember-card-top">
                        <h3 class="ember-card-title">{mem.title}</h3>
                        <span class="ember-pill ember-pill-accent">{scope_label}</span>
                    </div>
                    <p class="ember-card-desc">{mem.summary}</p>
                    {if tags.is_empty() {
                        View::Empty
                    } else {
                        view! { <div class="ember-meta-row">{tags}</div> }
                    }}
                    <div class="ember-card-footer">
                        <span class="ember-timestamp">
                            {format!("{} · {}", mem.created_by, format_timestamp(mem.updated_at))}
                        </span>
                        <button
                            type="button"
                            class="ember-btn ember-btn-danger ember-btn-sm"
                            on:click=move |_| delete_memory(state, delete_id.clone())
                        >
                            "Delete"
                        </button>
                    </div>
                </article>
            }
        })
        .collect();

    View::Fragment(cards)
}

fn delete_memory(state: WorkspaceState, id: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/memories/{id}");
        match bridge::api_delete(&path).await {
            Ok(()) => {
                load_memories(state);
                state.set_notice("Memory deleted.");
            }
            Err(err) => state.set_error(format!("Failed to delete memory: {err}")),
        }
    });
}

// Signatures for the tests; the behaviour follows.
pub(super) fn begin_memories_load(_state: WorkspaceState) -> u64 {
    0
}
pub(super) fn apply_memories(
    _state: WorkspaceState,
    _seq: u64,
    _reply: Result<Vec<MemoryEntry>, ApiError>,
) {
}
pub(super) fn reset_memories(_state: WorkspaceState) {}
fn search_memories(_state: WorkspaceState) {}
fn render_memory_status(_state: WorkspaceState) -> View {
    View::Empty
}
fn render_memory_form(_state: WorkspaceState) -> View {
    View::Empty
}
fn begin_save(_state: WorkspaceState) -> Option<(PutMemoryRequest, u64)> {
    None
}
fn apply_saved(_state: WorkspaceState, _session: u64, _reply: Result<MemoryEntry, ApiError>) {}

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
}
