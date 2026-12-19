//! Memories screen.

use ember_domain::{MemoryEntry, MemoryScope, PutMemoryRequest};
use weave::{View, view};

use super::shared::{format_timestamp, parse_csv_list};
use super::state::{MemoryScopeFilter, WorkspaceState};
use crate::bridge::{self, encode_uri_component};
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
