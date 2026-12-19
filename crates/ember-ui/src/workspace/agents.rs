//! Agents screen.

use ember_domain::{
    AgentProfile, AgentStatus, CreateAgentRequest, CreateAgentResponse, RotateKeyResponse,
};
use weave::{View, view};

use super::shared::{format_timestamp, parse_csv_list};
use super::state::{IssuedKeyBanner, Tab, Ticket, WorkspaceState};
use crate::bridge::{self, ApiError};
use crate::reactive::reactive_slot;

pub(super) fn load_agents(state: WorkspaceState) {
    bridge::spawn_local(async move {
        match bridge::api_get::<Vec<AgentProfile>>("/api/v1/agents").await {
            Ok(list) => state.agents.1.set(list),
            Err(err) => state.set_error(format!("Failed to load agents: {err}")),
        }
    });
}

pub(super) fn render_agents_tab(state: WorkspaceState) -> View {
    view! {
        <section class="ember-section">
            <div class="ember-section-header">
                <div>
                    <h2>"Agents"</h2>
                    <p class="ember-muted">"Register autonomous agents, inspect polling health, and rotate or revoke API keys."</p>
                </div>
                <button
                    type="button"
                    class="ember-btn ember-btn-ghost ember-btn-sm"
                    on:click=move |_| load_agents(state)
                >
                    "Refresh"
                </button>
            </div>

            {reactive_slot("div", "ember-issued-key-slot", move || {
                match state.issued_key.0.get() {
                    Some(banner) => view! {
                        <div class="ember-secret-banner" role="alert">
                            <div class="ember-secret-header">
                                <strong>"One-Time API Key for " {banner.agent_name}</strong>
                                <button
                                    type="button"
                                    class="ember-banner-close"
                                    on:click=move |_| state.issued_key.1.set(None)
                                >
                                    "I Saved It (Dismiss)"
                                </button>
                            </div>
                            <p class="ember-muted">
                                "Copy this key now. For security, Ember only stores a hash and will never display this key again."
                            </p>
                            <code class="ember-secret-value">{banner.api_key}</code>
                        </div>
                    },
                    None => View::Empty,
                }
            })}

            {reactive_slot("div", "ember-create-agent-wrap", move || {
                let _nonce = state.new_agent_nonce.0.get();
                view! {
                    <div class="ember-card ember-form-card">
                        <h3>"Register New Agent"</h3>
                        <div class="ember-form-grid">
                            <label class="ember-field">
                                <span>"Agent Name"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="Research Bot"
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_agent_name.1.set(v);
                                        }
                                    }
                                />
                            </label>
                            <label class="ember-field">
                                <span>"Capabilities (comma-separated)"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="search, summarize, code"
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_agent_caps.1.set(v);
                                        }
                                    }
                                />
                            </label>
                            <label class="ember-field ember-field-wide">
                                <span>"Description"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="What this agent is responsible for..."
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_agent_desc.1.set(v);
                                        }
                                    }
                                />
                            </label>
                        </div>
                        <button
                            type="button"
                            class="ember-btn ember-btn-primary"
                            on:click=move |_| create_agent(state)
                        >
                            "Create Agent & Issue Key"
                        </button>
                    </div>
                }
            })}

            {reactive_slot("div", "ember-card-grid", move || {
                render_agent_cards(state)
            })}
        </section>
    }
}

fn create_agent(state: WorkspaceState) {
    let name = state.new_agent_name.0.get_untracked().trim().to_owned();
    if name.is_empty() {
        state.set_error("Agent name is required.");
        return;
    }
    let description = state.new_agent_desc.0.get_untracked().trim().to_owned();
    let capabilities = parse_csv_list(&state.new_agent_caps.0.get_untracked());
    state.clear_error();

    let req = CreateAgentRequest {
        name,
        description,
        capabilities,
    };

    bridge::spawn_local(async move {
        match bridge::api_post::<_, CreateAgentResponse>("/api/v1/agents", &req).await {
            Ok(resp) => {
                state.issued_key.1.set(Some(IssuedKeyBanner {
                    agent_id: resp.agent.id.clone(),
                    agent_name: resp.agent.name.clone(),
                    api_key: resp.api_key,
                }));
                state.new_agent_name.1.set(String::new());
                state.new_agent_desc.1.set(String::new());
                state.new_agent_caps.1.set(String::new());
                state.new_agent_nonce.1.update(|n| *n += 1);
                load_agents(state);
            }
            Err(err) => state.set_error(format!("Create agent failed: {err}")),
        }
    });
}

fn render_agent_cards(state: WorkspaceState) -> View {
    let agents = state.agents.0.get();
    if agents.is_empty() {
        return view! {
            <div class="ember-empty-state">
                <p>"No agents registered yet."</p>
            </div>
        };
    }

    let cards: Vec<View> = agents
        .into_iter()
        .map(|agent| {
            let (status_label, status_cls) = match agent.status {
                AgentStatus::Active => ("Active", "ember-pill ember-pill-ok"),
                AgentStatus::Revoked => ("Revoked", "ember-pill ember-pill-danger"),
            };
            let slug_text = format!("@{}", agent.slug);
            let prefix_text = format!("Key: {}...", agent.key_prefix);
            let polled_text = agent
                .last_polled_at
                .map(|ts| format!("Last polled: {}", format_timestamp(ts)))
                .unwrap_or_else(|| "Never polled".to_owned());

            let caps: Vec<View> = agent
                .capabilities
                .iter()
                .map(|c| view! { <span class="ember-pill">{c.clone()}</span> })
                .collect();

            let is_active = agent.status == AgentStatus::Active;
            let rotate_id = agent.id.clone();
            let revoke_id = agent.id.clone();

            view! {
                <article class="ember-card">
                    <div class="ember-card-top">
                        <div>
                            <h3 class="ember-card-title">{agent.name}</h3>
                            <span class="ember-mono ember-accent">{slug_text}</span>
                        </div>
                        <span class=status_cls>{status_label}</span>
                    </div>

                    {if agent.description.is_empty() {
                        View::Empty
                    } else {
                        view! { <p class="ember-card-desc">{agent.description}</p> }
                    }}

                    <div class="ember-meta-row">
                        <span class="ember-mono ember-pill">{prefix_text}</span>
                        <span class="ember-pill">{polled_text}</span>
                    </div>

                    {if caps.is_empty() {
                        View::Empty
                    } else {
                        view! { <div class="ember-meta-row">{caps}</div> }
                    }}

                    <div class="ember-card-footer">
                        <span class="ember-timestamp">{format_timestamp(agent.created_at)}</span>
                        {if is_active {
                            view! {
                                <div class="ember-btn-row">
                                    <button
                                        type="button"
                                        class="ember-btn ember-btn-secondary ember-btn-sm"
                                        on:click=move |_| rotate_agent_key(state, rotate_id.clone())
                                    >
                                        "Rotate Key"
                                    </button>
                                    <button
                                        type="button"
                                        class="ember-btn ember-btn-danger ember-btn-sm"
                                        on:click=move |_| revoke_agent(state, revoke_id.clone())
                                    >
                                        "Revoke"
                                    </button>
                                </div>
                            }
                        } else {
                            View::Empty
                        }}
                    </div>
                </article>
            }
        })
        .collect();

    View::Fragment(cards)
}

fn rotate_agent_key(state: WorkspaceState, agent_id: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/agents/{agent_id}/rotate-key");
        match bridge::api_post_no_body::<RotateKeyResponse>(&path).await {
            Ok(resp) => {
                state.issued_key.1.set(Some(IssuedKeyBanner {
                    agent_id: resp.agent.id,
                    agent_name: resp.agent.name,
                    api_key: resp.api_key,
                }));
                load_agents(state);
            }
            Err(err) => state.set_error(format!("Key rotation failed: {err}")),
        }
    });
}

fn revoke_agent(state: WorkspaceState, agent_id: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/agents/{agent_id}/revoke");
        match bridge::api_post_no_body::<AgentProfile>(&path).await {
            Ok(_) => {
                load_agents(state);
                state.set_notice("Agent revoked.");
            }
            Err(err) => state.set_error(format!("Agent revocation failed: {err}")),
        }
    });
}

// Signatures for the tests; the behaviour follows.
pub(super) fn begin_agents_load(_state: WorkspaceState) -> u64 {
    0
}
pub(super) fn apply_agents(
    _state: WorkspaceState,
    _seq: u64,
    _reply: Result<Vec<AgentProfile>, ApiError>,
) {
}
pub(super) fn reset_agents(_state: WorkspaceState) {}
fn render_agent_status(_state: WorkspaceState) -> View {
    View::Empty
}
fn render_agent_form(_state: WorkspaceState) -> View {
    View::Empty
}
fn render_issued_key(_state: WorkspaceState) -> View {
    View::Empty
}
fn begin_create(_state: WorkspaceState) -> Option<(CreateAgentRequest, Ticket)> {
    None
}
fn apply_created(
    _state: WorkspaceState,
    _ticket: Ticket,
    _reply: Result<CreateAgentResponse, ApiError>,
) {
}
fn dismiss_key(_state: WorkspaceState) {}
fn apply_copy(_state: WorkspaceState, _result: Result<(), String>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn html(view: View) -> String {
        weave::render(view).html
    }

    fn agent(id: &str, name: &str, status: AgentStatus) -> AgentProfile {
        AgentProfile {
            id: id.into(),
            name: name.into(),
            slug: format!("slug-{id}"),
            description: String::new(),
            capabilities: vec!["search".into()],
            status,
            key_prefix: "emb_abc".into(),
            last_polled_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revoked_at: None,
        }
    }

    fn loaded(agents: Vec<AgentProfile>) -> WorkspaceState {
        let state = WorkspaceState::new();
        state.active_tab.1.set(Tab::Agents);
        let seq = begin_agents_load(state);
        apply_agents(state, seq, Ok(agents));
        state
    }

    fn error(status: u16, code: &str, message: &str) -> ApiError {
        ApiError {
            status,
            code: code.into(),
            message: message.into(),
        }
    }

    fn list(state: WorkspaceState) -> String {
        html(render_agent_status(state)) + &html(render_agent_cards(state))
    }

    fn created(id: &str) -> CreateAgentResponse {
        CreateAgentResponse {
            agent: agent(id, "Bot", AgentStatus::Active),
            api_key: "emb_secret_value".into(),
        }
    }

    fn submit(state: WorkspaceState) -> (CreateAgentRequest, Ticket) {
        state.new_agent_name.1.set(" Bot ".into());
        state.new_agent_caps.1.set("a, b".into());
        begin_create(state).expect("a named agent is sent")
    }

    #[test]
    fn loading_failure_and_empty_are_told_apart() {
        let state = WorkspaceState::new();
        assert!(list(state).contains("aria-label=\"Loading agents\""));

        let seq = begin_agents_load(state);
        apply_agents(state, seq, Err(error(0, "NETWORK", "timed out")));
        let out = list(state);
        assert!(out.contains("Could not load agents."), "{out}");
        assert!(out.contains("Retry"), "{out}");
        assert!(!out.contains("No agents registered yet."), "{out}");

        let seq = begin_agents_load(state);
        apply_agents(state, seq, Ok(Vec::new()));
        let out = list(state);
        assert!(out.contains("No agents registered yet."), "{out}");
    }

    #[test]
    fn a_failed_reload_keeps_the_list_and_older_replies_are_dropped() {
        let state = loaded(vec![agent("a1", "Kept", AgentStatus::Active)]);
        let old = begin_agents_load(state);
        let new = begin_agents_load(state);
        apply_agents(state, new, Err(error(0, "NETWORK", "timed out")));
        apply_agents(state, old, Ok(Vec::new()));
        let out = list(state);
        assert!(out.contains("Kept"), "{out}");
        assert!(out.contains("Could not load agents."), "{out}");
    }

    #[test]
    fn cards_offer_actions_by_name_only_while_active_and_show_text_as_text() {
        let mut revoked = agent("a2", "Gone", AgentStatus::Revoked);
        revoked.description = "<img src=x>".into();
        let out = list(loaded(vec![
            agent("a1", "<b>Bot</b>", AgentStatus::Active),
            revoked,
        ]));
        assert!(!out.contains("<b>") && !out.contains("<img"), "{out}");
        assert!(out.contains("id=\"agent-rotate-a1\""), "{out}");
        assert!(out.contains("id=\"agent-revoke-a1\""), "{out}");
        assert!(!out.contains("agent-revoke-a2"), "{out}");
        assert!(out.contains("aria-label=\"Revoke: &lt;b&gt;Bot"), "{out}");
    }

    #[test]
    fn a_missing_name_is_reported_at_the_field_and_nothing_is_sent() {
        let state = loaded(Vec::new());
        state.new_agent_name.1.set("   ".into());
        assert!(begin_create(state).is_none());
        let out = html(render_agent_form(state));
        assert!(out.contains("Agent name is required."), "{out}");
        assert!(out.contains("sm-text-field--error"), "{out}");
        assert!(state.error_banner.0.get_untracked().is_none());
    }

    #[test]
    fn a_create_is_sent_once_and_a_failure_keeps_the_input() {
        let state = loaded(Vec::new());
        let (request, ticket) = submit(state);
        assert_eq!(request.name, "Bot");
        assert_eq!(request.capabilities, ["a", "b"]);
        assert!(begin_create(state).is_none(), "a second click");
        assert!(html(render_agent_form(state)).contains("Creating..."));

        apply_created(state, ticket, Err(error(503, "BUSY", "try later")));
        let out = html(render_agent_form(state));
        assert!(out.contains("busy"), "{out}");
        assert!(out.contains("role=\"alert\""), "{out}");
        assert!(out.contains("value=\" Bot \""), "{out}");
        assert!(begin_create(state).is_some(), "it can be tried again");
    }

    #[test]
    fn a_rejected_name_is_reported_at_the_field() {
        let state = loaded(Vec::new());
        let (_, ticket) = submit(state);
        let message = "agent name must contain at least one alphanumeric character";
        apply_created(state, ticket, Err(error(400, "INVALID_INPUT", message)));
        let errors = state.agent_errors.0.get_untracked();
        assert_eq!(errors.name.as_deref(), Some(message));
    }

    #[test]
    fn a_new_key_is_shown_once_and_the_form_is_cleared() {
        let state = loaded(Vec::new());
        let (_, ticket) = submit(state);
        apply_created(state, ticket, Ok(created("a1")));
        let out = html(render_issued_key(state));
        assert!(out.contains("emb_secret_value"), "{out}");
        assert!(out.contains("One-Time API Key for Bot"), "{out}");
        assert!(out.contains("I Saved It (Dismiss)"), "{out}");
        assert!(out.contains("Copy"), "{out}");
        assert!(state.new_agent_name.0.get_untracked().is_empty());
        assert!(list(state).contains("agent-rotate-a1"));

        dismiss_key(state);
        assert!(state.issued_key.0.get_untracked().is_none());
        assert_eq!(html(render_issued_key(state)), "");
    }

    #[test]
    fn leaving_the_screen_or_signing_out_removes_the_key() {
        let state = loaded(Vec::new());
        let (_, ticket) = submit(state);
        apply_created(state, ticket, Ok(created("a1")));
        state.show_tab(Tab::Threads);
        assert!(state.issued_key.0.get_untracked().is_none());

        state.show_tab(Tab::Agents);
        let (_, ticket) = submit(state);
        apply_created(state, ticket, Ok(created("a2")));
        reset_agents(state);
        assert!(state.issued_key.0.get_untracked().is_none());
        assert!(state.new_agent_name.0.get_untracked().is_empty());
    }

    #[test]
    fn a_key_that_arrives_after_leaving_is_dropped_and_said_so() {
        let state = loaded(Vec::new());
        let (_, ticket) = submit(state);
        state.show_tab(Tab::Tasks);
        state.show_tab(Tab::Agents);
        apply_created(state, ticket, Ok(created("a1")));
        assert!(state.issued_key.0.get_untracked().is_none());
        let notice = state.notice_banner.0.get_untracked().unwrap_or_default();
        assert!(notice.contains("Rotate"), "{notice}");
        assert!(!notice.contains("emb_secret_value"), "{notice}");
    }

    #[test]
    fn a_reply_after_sign_out_leaves_nothing_behind() {
        let state = loaded(Vec::new());
        let (_, ticket) = submit(state);
        reset_agents(state);
        apply_created(state, ticket, Ok(created("a1")));
        assert!(state.issued_key.0.get_untracked().is_none());
        assert!(state.notice_banner.0.get_untracked().is_none());
        assert!(state.agents.0.get_untracked().is_empty());
    }

    #[test]
    fn a_failed_copy_is_said_next_to_the_key() {
        let state = loaded(Vec::new());
        let (_, ticket) = submit(state);
        apply_created(state, ticket, Ok(created("a1")));
        apply_copy(state, Err("denied".into()));
        let out = html(render_issued_key(state));
        assert!(out.contains("Could not copy"), "{out}");
        apply_copy(state, Ok(()));
        assert!(html(render_issued_key(state)).contains("Copied"));
    }

    #[test]
    fn the_screen_has_refresh_a_phone_button_and_the_form_dialog() {
        let out = html(render_agents_tab(WorkspaceState::new()));
        assert!(out.contains("aria-label=\"Refresh agents\""), "{out}");
        assert!(out.contains("New Agent"), "{out}");
        assert!(out.contains("<dialog"), "{out}");
        assert!(out.contains("aria-label=\"Close\""), "{out}");
    }
}
