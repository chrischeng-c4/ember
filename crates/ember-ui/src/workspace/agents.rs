//! Agents screen.

use ember_domain::{
    AgentProfile, AgentStatus, CreateAgentRequest, CreateAgentResponse, RotateKeyResponse,
};
use weave::{View, view};

use super::shared::{format_timestamp, parse_csv_list};
use super::state::{IssuedKeyBanner, WorkspaceState};
use crate::bridge;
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
