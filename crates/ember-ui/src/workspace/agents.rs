//! Agents screen.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ember_domain::{AgentProfile, AgentStatus, CreateAgentRequest, CreateAgentResponse};
use weave::{View, el, view};
use weave_surface::{
    ButtonAction, ButtonAppearance, ButtonOptions, MaterialSymbol, TextFieldOptions, WeaveHandler,
    button, text_field,
};

use super::confirm::{open_confirm, render_confirm};
use super::icons::{self, outline};
use super::projects::{NoProject, empty_text, project_field, project_for_new, project_tag, shows};
use super::shared::{
    failure_message, form_alert, form_dialog, new_button, parse_csv_list, screen_header,
};
use super::state::{AgentErrors, ConfirmKind, IssuedKeyBanner, Tab, Ticket, WorkspaceState};
use super::threads::{empty_state, load_failure, skeleton};
use super::time::time_view;
use crate::bridge::{self, ApiError};
use crate::reactive::reactive_slot;

const DIALOG_ID: &str = "ember-agent-dialog";
const NEW_ID: &str = "ember-agent-new";
const NAME_ID: &str = "ember-agent-name";

pub(super) fn load_agents(state: WorkspaceState) {
    let seq = begin_agents_load(state);
    bridge::spawn_local(async move {
        let reply = bridge::api_get::<Vec<AgentProfile>>("/api/v1/agents").await;
        apply_agents(state, seq, reply);
    });
}

pub(super) fn begin_agents_load(state: WorkspaceState) -> u64 {
    let seq = state.agents_requested.0.get_untracked() + 1;
    state.agents_requested.1.set(seq);
    seq
}

pub(super) fn apply_agents(
    state: WorkspaceState,
    seq: u64,
    reply: Result<Vec<AgentProfile>, ApiError>,
) {
    // A slow reply must not undo a newer one.
    if seq <= state.agents_applied.0.get_untracked() {
        return;
    }
    state.agents_applied.1.set(seq);
    let failed = reply.is_err();
    match reply {
        Ok(list) => {
            if state.agents.0.with_untracked(|old| *old != list) {
                state.agents.1.set(list);
            }
        }
        Err(err) => state.set_error(format!("Failed to load agents: {err}")),
    }
    if state.agents_failed.0.get_untracked() != failed {
        state.agents_failed.1.set(failed);
    }
    if !state.agents_loaded.0.get_untracked() {
        state.agents_loaded.1.set(true);
    }
}

/// Takes the times of changed `agent_presence` documents. No list is loaded.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))] // Called in the browser.
pub(super) fn apply_presence(state: WorkspaceState, changed: Vec<(String, serde_json::Value)>) {
    let mut seen = state.agent_presence.0.get_untracked();
    let mut moved = false;
    for (id, document) in changed {
        let Some(at) = document["last_seen_at"]
            .as_str()
            .and_then(|at| at.parse::<DateTime<Utc>>().ok())
        else {
            continue;
        };
        if seen.get(&id).is_none_or(|old| *old < at) {
            seen.insert(id, at);
            moved = true;
        }
    }
    if moved {
        state.agent_presence.1.set(seen);
    }
}

/// Shows the form for a new agent, once the Agents screen is drawn.
pub(super) fn open_agent_form() {
    bridge::after(0, || {
        bridge::show_modal(DIALOG_ID);
        bridge::focus(NAME_ID);
    });
}

/// Forgets what belongs to the user who signs out.
pub(super) fn reset_agents(state: WorkspaceState) {
    state.session.1.update(|n| *n += 1);
    state.agent_visit.1.update(|n| *n += 1);
    state
        .agents_applied
        .1
        .set(state.agents_requested.0.get_untracked());
    state.agents_loaded.1.set(false);
    state.agents_failed.1.set(false);
    state.agent_presence.1.set(BTreeMap::new());
    state.issued_key.1.set(None);
    state.copy_result.1.set(None);
    state.agent_creating.1.set(false);
    state.agent_errors.1.set(AgentErrors::default());
    clear_agent_form(state);
}

fn clear_agent_form(state: WorkspaceState) {
    state.new_agent_name.1.set(String::new());
    state.new_agent_desc.1.set(String::new());
    state.new_agent_caps.1.set(String::new());
    state.new_agent_project.1.set(String::new());
    state.new_agent_nonce.1.update(|n| *n += 1);
}

fn refresh_agents(state: WorkspaceState) {
    state.clear_error();
    state.agents_failed.1.set(false);
    state.agents_loaded.1.set(false);
    load_agents(state);
}

fn retry_agents(state: WorkspaceState) {
    state.clear_error();
    state.agents_failed.1.set(false);
    if state.agents.0.with_untracked(Vec::is_empty) {
        state.agents_loaded.1.set(false);
    }
    load_agents(state);
}

/// Shows what the server says an agent is now, ahead of the next load.
pub(super) fn store_agent(state: WorkspaceState, agent: AgentProfile) {
    // Lists asked for before this reply do not know about it.
    state
        .agents_applied
        .1
        .set(state.agents_requested.0.get_untracked());
    state
        .agents
        .1
        .update(|list| match list.iter_mut().find(|a| a.id == agent.id) {
            Some(old) => *old = agent,
            None => list.push(agent),
        });
}

/// Takes an agent that is gone off the list, ahead of the next load.
pub(super) fn forget_agent(state: WorkspaceState, id: &str) {
    state
        .agents_applied
        .1
        .set(state.agents_requested.0.get_untracked());
    state.agents.1.update(|list| list.retain(|a| a.id != id));
    let shown = state
        .issued_key
        .0
        .with_untracked(|b| b.as_ref().is_some_and(|b| b.agent_id == id));
    if shown {
        dismiss_key(state);
    }
}

/// Shows a new key, unless the screen it was asked from has been left.
pub(super) fn show_key(state: WorkspaceState, ticket: Ticket, agent: &AgentProfile, key: String) {
    if ticket.visit != state.agent_visit.0.get_untracked()
        || state.active_tab.0.get_untracked() != Tab::Agents
    {
        state.set_lasting_notice(format!(
            "A new API key for {} was not shown because you left the Agents screen or \
             switched projects. \
             Rotate the key to get another one.",
            agent.name
        ));
        return;
    }
    state.copy_result.1.set(None);
    state.issued_key.1.set(Some(IssuedKeyBanner {
        agent_id: agent.id.clone(),
        agent_name: agent.name.clone(),
        api_key: key,
    }));
}

fn dismiss_key(state: WorkspaceState) {
    state.issued_key.1.set(None);
    state.copy_result.1.set(None);
}

fn copy_key(state: WorkspaceState) {
    let Some(key) = state
        .issued_key
        .0
        .with_untracked(|banner| banner.as_ref().map(|b| b.api_key.clone()))
    else {
        return;
    };
    bridge::spawn_local(async move {
        let result = bridge::copy_text(&key).await;
        apply_copy(state, result);
    });
}

fn apply_copy(state: WorkspaceState, result: Result<(), String>) {
    state.copy_result.1.set(Some(result.is_ok()));
}

pub(super) fn render_agents_tab(state: WorkspaceState) -> View {
    let form = reactive_slot("div", "ember-form-body", move || render_agent_form(state));
    view! {
        <section class="ember-screen">
            {screen_header(
                "Agents",
                "Register autonomous agents, inspect polling health, and rotate or revoke API keys.",
                "ember-agents-refresh",
                "Refresh agents",
                move || refresh_agents(state),
            )}
            {new_button(DIALOG_ID, NEW_ID, "New Agent", NAME_ID)}
            {reactive_slot("div", "ember-key-slot", move || render_issued_key(state))}
            {form_dialog(DIALOG_ID, "ember-agent-close", NEW_ID, "Register New Agent", form)}
            {reactive_slot("div", "ember-screen-status", move || render_agent_status(state))}
            {reactive_slot("div", "ember-screen-grid", move || render_agent_cards(state))}
            {reactive_slot("div", "ember-confirm-slot", move || render_confirm(state))}
        </section>
    }
}

fn render_issued_key(state: WorkspaceState) -> View {
    let Some(banner) = state.issued_key.0.get() else {
        return View::Empty;
    };
    bridge::keep_focus();
    let copy = button(
        ButtonOptions::new(
            "ember-key-copy",
            "Copy",
            ButtonAction::Command(WeaveHandler::new(move |_| copy_key(state))),
        )
        .appearance(ButtonAppearance::Outlined),
    );
    let dismiss = button(
        ButtonOptions::new(
            "ember-key-dismiss",
            "I Saved It (Dismiss)",
            ButtonAction::Command(WeaveHandler::new(move |_| {
                dismiss_key(state);
                bridge::focus_or("ember-screen-title", "ember-screen-title");
            })),
        )
        .appearance(ButtonAppearance::Outlined),
    );
    let copied = move || match state.copy_result.0.get() {
        Some(true) => "Copied.",
        Some(false) => "Could not copy. Select the key and copy it yourself.",
        None => "",
    };
    view! {
        <div class="ember-key-banner" role="alert">
            <div class="ember-key-header">
                <div class="ember-key-title">
                    {outline(icons::KEY)}
                    <strong>"One-Time API Key for " {banner.agent_name}</strong>
                </div>
                <div class="ember-key-actions">{copy}{dismiss}</div>
            </div>
            <p>"Copy this key now. For security, Ember only stores a hash and will never display this key again."</p>
            <code class="ember-key-value">{banner.api_key}</code>
            <p class="ember-key-copied" role="status">{copied}</p>
        </div>
    }
}

fn render_agent_form(state: WorkspaceState) -> View {
    let _nonce = state.new_agent_nonce.0.get();
    let errors = state.agent_errors.0.get();
    let creating = state.agent_creating.0.get();
    bridge::keep_focus();
    let field = |id: &'static str,
                 name: &'static str,
                 label: &'static str,
                 placeholder: &'static str,
                 signal: super::state::SignalPair<String>,
                 error: Option<&str>| {
        let value = signal.0.get_untracked();
        let mut options = TextFieldOptions::new(id, name, label)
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
    let fields = el("div")
        .attr("class", "ember-form-fields")
        .on("keydown", move |ev: weave::Event| {
            let press = bridge::key_press(&ev);
            if press.key == "Enter" && !press.composing {
                create_agent(state);
            }
        })
        .child(field(
            NAME_ID,
            "name",
            "Agent Name",
            "Research Bot",
            state.new_agent_name,
            errors.name.as_deref(),
        ))
        .child(project_field(
            state,
            "ember-agent-project",
            state.new_agent_project,
            errors.project.as_deref(),
        ))
        .child(field(
            "ember-agent-caps",
            "capabilities",
            "Capabilities (comma-separated)",
            "search, summarize, code",
            state.new_agent_caps,
            None,
        ))
        .child(field(
            "ember-agent-desc",
            "description",
            "Description",
            "What this agent is responsible for...",
            state.new_agent_desc,
            None,
        ));
    let submit = button(
        ButtonOptions::new(
            "ember-agent-create",
            if creating {
                "Creating..."
            } else {
                "Create Agent & Issue Key"
            },
            ButtonAction::Command(WeaveHandler::new(move |_| create_agent(state))),
        )
        .leading_icon(MaterialSymbol::Add),
    );
    view! {
        <h3 class="ember-form-title">"Register New Agent"</h3>
        {View::from(fields)}
        {form_alert(errors.form)}
        <div class="ember-form-actions">{submit}</div>
    }
}

/// Checks the form and marks it as being sent. `None` if nothing is to be sent.
pub(super) fn begin_create(state: WorkspaceState) -> Option<(CreateAgentRequest, Ticket)> {
    if state.agent_creating.0.get_untracked() {
        return None;
    }
    let name = state.new_agent_name.0.get_untracked().trim().to_owned();
    let project = project_for_new(state, &state.new_agent_project.0.get_untracked());
    if name.is_empty() || project.is_err() {
        state.agent_errors.1.set(AgentErrors {
            name: name.is_empty().then(|| "Agent name is required.".into()),
            project: (project == Err(NoProject::NotChosen))
                .then(|| "Choose a project for this agent.".into()),
            form: project
                .as_ref()
                .err()
                .filter(|why| **why != NoProject::NotChosen)
                .map(|why| why.message().into()),
        });
        bridge::focus(if name.is_empty() {
            NAME_ID
        } else {
            "ember-agent-project"
        });
        return None;
    }
    state.clear_error();
    state.agent_errors.1.set(AgentErrors::default());
    state.agent_creating.1.set(true);
    let request = CreateAgentRequest {
        project_id: project.ok(),
        name,
        description: state.new_agent_desc.0.get_untracked().trim().to_owned(),
        capabilities: parse_csv_list(&state.new_agent_caps.0.get_untracked()),
    };
    let ticket = Ticket {
        session: state.session.0.get_untracked(),
        visit: state.agent_visit.0.get_untracked(),
    };
    Some((request, ticket))
}

fn create_agent(state: WorkspaceState) {
    let Some((request, ticket)) = begin_create(state) else {
        return;
    };
    bridge::spawn_local(async move {
        let reply = bridge::api_post::<_, CreateAgentResponse>("/api/v1/agents", &request).await;
        apply_created(state, ticket, reply);
    });
}

pub(super) fn apply_created(
    state: WorkspaceState,
    ticket: Ticket,
    reply: Result<CreateAgentResponse, ApiError>,
) {
    if ticket.session != state.session.0.get_untracked() {
        return;
    }
    state.agent_creating.1.set(false);
    match reply {
        Ok(response) => {
            clear_agent_form(state);
            bridge::close_modal(DIALOG_ID);
            show_key(state, ticket, &response.agent, response.api_key);
            store_agent(state, response.agent);
            load_agents(state);
            // The next thing to do with a new key is to copy it.
            if state.issued_key.0.with_untracked(Option::is_some) {
                bridge::focus_or("ember-key-copy", "ember-screen-title");
            }
        }
        Err(err) => {
            if ticket.visit != state.agent_visit.0.get_untracked() {
                state.set_error(failure_message("Create agent", &err));
            } else if err.status == 400 && err.message.contains("name") {
                state.agent_errors.1.set(AgentErrors {
                    project: None,
                    name: Some(err.message),
                    form: None,
                });
            } else {
                state.agent_errors.1.set(AgentErrors {
                    project: None,
                    name: None,
                    form: Some(failure_message("Create agent", &err)),
                });
            }
        }
    }
}

fn render_agent_status(state: WorkspaceState) -> View {
    if !state.agents_loaded.0.get() {
        return skeleton("Loading agents");
    }
    if state.agents_failed.0.get() {
        return load_failure("ember-agents-retry", "Could not load agents.", move || {
            retry_agents(state);
        });
    }
    let any = state
        .agents
        .0
        .get()
        .iter()
        .any(|a| shows(state, &a.project_id));
    if any {
        View::Empty
    } else if let Some(text) =
        empty_text(state, "has no agents yet. Register one for this project.")
    {
        empty_state(icons::AGENTS, None, text)
    } else {
        empty_state(icons::AGENTS, None, "No agents registered yet.")
    }
}

fn render_agent_cards(state: WorkspaceState) -> View {
    bridge::keep_focus();
    if !state.agents_loaded.0.get() {
        return View::Empty;
    }
    View::Fragment(
        state
            .agents
            .0
            .get()
            .into_iter()
            .filter(|agent| shows(state, &agent.project_id))
            .map(|agent| {
                let seen = state
                    .agent_presence
                    .0
                    .with(|all| all.get(&agent.id).copied());
                render_agent_card(state, agent, seen)
            })
            .collect(),
    )
}

/// A card button that asks before it acts.
fn ask_button(
    state: WorkspaceState,
    agent: &AgentProfile,
    kind: ConfirmKind,
    label: &'static str,
) -> View {
    let (prefix, class) = if kind == ConfirmKind::Revoke {
        ("agent-revoke", "ember-card-button ember-card-danger")
    } else {
        ("agent-rotate", "ember-card-button")
    };
    let id = agent.id.clone();
    let target = format!("{} (@{})", agent.name, agent.slug);
    el("button")
        .attr("type", "button")
        .attr("id", format!("{prefix}-{}", agent.id))
        .attr("class", class)
        .attr("aria-label", format!("{label}: {target}"))
        .on("click", move |_| open_confirm(state, kind, &id, &target))
        .child(if kind == ConfirmKind::Rotate {
            outline(icons::KEY)
        } else {
            View::Empty
        })
        .child(label)
        .into()
}

/// `seen` is from `agent_presence`; the list may be newer or older than it.
fn render_agent_card(
    state: WorkspaceState,
    agent: AgentProfile,
    seen: Option<DateTime<Utc>>,
) -> View {
    let active = agent.status == AgentStatus::Active;
    let (status_label, status_class) = if active {
        ("Active", "ember-tag ember-tag-ok")
    } else {
        ("Revoked", "ember-tag ember-tag-danger")
    };
    let actions = if active {
        let rotate = ask_button(state, &agent, ConfirmKind::Rotate, "Rotate Key");
        let revoke = ask_button(state, &agent, ConfirmKind::Revoke, "Revoke");
        view! { <div class="ember-card-actions">{rotate}{revoke}</div> }
    } else {
        View::Empty
    };
    let polled = seen.max(agent.last_polled_at).map_or_else(
        || view! { <>"Never polled"</> },
        |ts| view! { <>"Last polled: "{time_view(ts)}</> },
    );
    let caps: Vec<View> = agent
        .capabilities
        .iter()
        .map(|c| view! { <span class="ember-tag">{c.clone()}</span> })
        .collect();
    let project = project_tag(state, &agent.project_id);
    let description = if agent.description.is_empty() {
        View::Empty
    } else {
        view! { <p class="ember-item-text">{agent.description}</p> }
    };

    view! {
        <article class="ember-item">
            <div class="ember-item-top">
                <div>
                    <h3>{agent.name}</h3>
                    <span class="ember-item-slug">{format!("@{}", agent.slug)}</span>
                </div>
                <span class=status_class>{status_label}</span>
            </div>
            {description}
            <div class="ember-tags">
                <span class="ember-tag ember-tag-mono">{format!("Key: {}...", agent.key_prefix)}</span>
                <span class="ember-tag"><span>{polled}</span></span>
            </div>
            <div class="ember-tags">{project}{caps}</div>
            <div class="ember-item-foot">
                <span class="ember-timestamp">{time_view(agent.created_at)}</span>
                {actions}
            </div>
        </article>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(view: View) -> String {
        weave::render(view).html
    }

    fn agent(id: &str, name: &str, status: AgentStatus) -> AgentProfile {
        AgentProfile {
            id: id.into(),
            project_id: "default".into(),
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
            mentions_read_at: None,
            machine_id: None,
            created_by: None,
            key_version: None,
            registration: Default::default(),
        }
    }

    fn loaded(agents: Vec<AgentProfile>) -> WorkspaceState {
        let state = WorkspaceState::new();
        // Creating needs the project list; none stored means General.
        state.projects_loaded.1.set(true);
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
        crate::bridge::test_clock::advance(60_000);
        assert!(state.notice_banner.0.get_untracked().is_some());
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

    #[test]
    fn agent_times_are_time_elements() {
        let state = WorkspaceState::new();
        let mut polled = agent("a1", "Bot", AgentStatus::Active);
        polled.last_polled_at = Some(polled.created_at);
        let out = html(render_agent_card(state, polled, None));
        assert!(out.contains("Last polled: <time "), "{out}");
        assert_eq!(out.matches("<time ").count(), 2, "{out}");
        assert!(!out.contains("UTC"), "{out}");
    }

    fn seen(id: &str, time: &str) -> (String, serde_json::Value) {
        (id.to_owned(), serde_json::json!({ "last_seen_at": time }))
    }

    #[test]
    fn presence_moves_last_polled_without_a_load_of_the_list() {
        let mut stored = agent("a1", "Bot", AgentStatus::Active);
        stored.last_polled_at = Some("2020-01-01T00:00:00Z".parse().unwrap());
        let state = loaded(vec![stored, agent("a2", "Other", AgentStatus::Active)]);
        let requested = state.agents_requested.0.get_untracked();
        let before = list(state);
        assert!(before.contains("2020-01-01"), "{before}");
        assert!(before.contains("Never polled"), "{before}");

        apply_presence(state, vec![seen("a1", "2026-05-06T07:08:09Z")]);
        let after = list(state);
        assert!(after.contains("2026-05-06"), "{after}");
        assert!(!after.contains("2020-01-01"), "{after}");
        assert!(after.contains("Never polled"), "the other one: {after}");

        // An older or unreadable document changes nothing.
        apply_presence(
            state,
            vec![
                seen("a1", "2021-01-01T00:00:00Z"),
                seen("a2", "not a time"),
                ("a2".into(), serde_json::json!({})),
            ],
        );
        assert_eq!(list(state), after);
        assert_eq!(state.agents_requested.0.get_untracked(), requested);
    }

    #[test]
    fn a_list_that_is_newer_than_presence_wins() {
        let mut stored = agent("a1", "Bot", AgentStatus::Active);
        stored.last_polled_at = Some("2026-05-06T07:08:09Z".parse().unwrap());
        let state = loaded(vec![stored]);
        apply_presence(state, vec![seen("a1", "2021-01-01T00:00:00Z")]);
        assert!(list(state).contains("2026-05-06"));
    }

    #[test]
    fn signing_out_forgets_presence() {
        let state = loaded(Vec::new());
        apply_presence(state, vec![seen("a1", "2026-05-06T07:08:09Z")]);
        assert_eq!(state.agent_presence.0.get_untracked().len(), 1);
        reset_agents(state);
        assert!(state.agent_presence.0.get_untracked().is_empty());
    }
}
