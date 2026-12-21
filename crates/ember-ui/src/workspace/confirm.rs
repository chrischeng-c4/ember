//! The confirmation before an agent or a memory is changed for good.

use ember_domain::{AgentProfile, RotateKeyResponse};
use weave::{View, el, view};
use weave_surface::{DialogOptions, MaterialSymbol, WeaveHandler, dialog};

use super::agents::{forget_agent, load_agents, show_key, store_agent};
use super::memories::{forget_memory, load_memories};
use super::shared::{failure_message, form_alert};
use super::state::{Confirm, ConfirmKind, Ticket, WorkspaceState};
use crate::bridge::{self, ApiError, encode_uri_component};
use crate::reactive::reactive_slot;

const DIALOG_ID: &str = "ember-confirm";
const CANCEL_ID: &str = "ember-confirm-cancel";

/// What the server did.
pub(super) enum Outcome {
    Revoked(AgentProfile),
    Rotated(RotateKeyResponse),
    Deleted,
}

pub(super) fn open_confirm(state: WorkspaceState, kind: ConfirmKind, id: &str, name: &str) {
    state.confirm_error.1.set(None);
    state.confirm.1.set(Some(Confirm {
        kind,
        id: id.to_owned(),
        name: name.to_owned(),
    }));
}

/// Closes the dialog and gives the focus back to the button that opened it.
fn cancel_confirm(state: WorkspaceState) {
    let Some(confirm) = state.confirm.0.get_untracked() else {
        return;
    };
    state.confirm_error.1.set(None);
    state.confirm.1.set(None);
    let prefix = match confirm.kind {
        ConfirmKind::Revoke => "agent-revoke",
        ConfirmKind::Rotate => "agent-rotate",
        ConfirmKind::Delete => "memory-delete",
    };
    // The button is gone when its item was revoked or deleted.
    bridge::focus_or(&format!("{prefix}-{}", confirm.id), "ember-screen-title");
}

/// The element was closed. `true` if it has to be opened again.
fn dialog_closed(state: WorkspaceState, shown: &Confirm) -> bool {
    if state.confirm.0.get_untracked().as_ref() != Some(shown) {
        return false;
    }
    // Closing does not stop the request, so it must not look cancelled.
    if is_pending(state, shown) {
        return true;
    }
    cancel_confirm(state);
    false
}

/// Forgets the dialog and the actions of a user who signs out.
pub(super) fn reset_confirm(state: WorkspaceState) {
    state.confirm.1.set(None);
    state.confirm_error.1.set(None);
    state.confirm_pending.1.update(|pending| pending.clear());
}

fn is_pending(state: WorkspaceState, confirm: &Confirm) -> bool {
    let key = (confirm.kind, confirm.id.clone());
    state.confirm_pending.0.with(|p| p.contains(&key))
}

pub(super) fn render_confirm(state: WorkspaceState) -> View {
    let Some(confirm) = state.confirm.0.get() else {
        return View::Empty;
    };
    let name = &confirm.name;
    let (headline, text, verb) = match confirm.kind {
        ConfirmKind::Revoke => (
            format!("Revoke {name}?"),
            "Its API key stops working immediately. This cannot be undone.".to_owned(),
            "Revoke",
        ),
        ConfirmKind::Rotate => (
            format!("Rotate the API key for {name}?"),
            "The current key stops working immediately. The new key is shown only once.".to_owned(),
            "Rotate",
        ),
        ConfirmKind::Delete => (
            "Delete this memory?".to_owned(),
            format!("\u{201c}{name}\u{201d} will be removed for everyone, including agents."),
            "Delete",
        ),
    };

    let action =
        |id: &'static str, class: &'static str, label: &'static str, run: fn(WorkspaceState)| {
            let target = confirm.clone();
            let busy = confirm.clone();
            View::from(
                el("button")
                    .attr("type", "button")
                    .attr("id", id)
                    .attr("class", class)
                    .attr("aria-disabled", move || {
                        if is_pending(state, &busy) {
                            "true"
                        } else {
                            "false"
                        }
                    })
                    .on("click", move |_| {
                        let current = state.confirm.0.get_untracked();
                        if current.as_ref() == Some(&target) && !is_pending(state, &target) {
                            run(state);
                        }
                    })
                    .child(label),
            )
        };
    let cancel = action(CANCEL_ID, "ember-card-button", "Cancel", cancel_confirm);
    let accept = action(
        "ember-confirm-accept",
        "ember-card-button ember-confirm-accept",
        verb,
        run_confirmed,
    );
    let error = reactive_slot("div", "ember-confirm-error", move || {
        form_alert(state.confirm_error.0.get())
    });

    let sending = confirm.clone();
    let status = move || {
        if is_pending(state, &sending) {
            "Sending\u{2026}"
        } else {
            ""
        }
    };
    let body =
        view! { <div><p class="ember-confirm-status" role="status">{status}</p>{error}</div> };

    let shown = confirm.clone();
    let mut options = DialogOptions::new(DIALOG_ID, &headline)
        .icon(MaterialSymbol::Warning)
        .supporting_text(&text)
        .body(body)
        .action(cancel)
        .action(accept);
    // Escape and a click outside close the element by themselves.
    options = options.on_close(WeaveHandler::new(move |_| {
        if dialog_closed(state, &shown) {
            bridge::show_modal(DIALOG_ID);
            bridge::focus(CANCEL_ID);
        }
    }));
    let view = dialog(options).unwrap_or(View::Empty);
    bridge::show_modal(DIALOG_ID);
    bridge::focus(CANCEL_ID);
    view
}

/// Marks the confirmed action as being sent. `None` if nothing is to be sent.
fn begin_confirmed(state: WorkspaceState) -> Option<(Confirm, Ticket)> {
    let confirm = state.confirm.0.get_untracked()?;
    let key = (confirm.kind, confirm.id.clone());
    if state.confirm_pending.0.with_untracked(|p| p.contains(&key)) {
        return None;
    }
    state.clear_error();
    state.confirm_error.1.set(None);
    state.confirm_pending.1.update(|p| {
        p.insert(key);
    });
    let ticket = Ticket {
        session: state.session.0.get_untracked(),
        visit: state.agent_visit.0.get_untracked(),
    };
    Some((confirm, ticket))
}

fn memory_path(id: &str) -> String {
    format!("/api/v1/memories/{}", encode_uri_component(id))
}

fn run_confirmed(state: WorkspaceState) {
    let Some((confirm, ticket)) = begin_confirmed(state) else {
        return;
    };
    bridge::spawn_local(async move {
        let agent = encode_uri_component(&confirm.id);
        let reply = match confirm.kind {
            ConfirmKind::Revoke => {
                let path = format!("/api/v1/agents/{agent}/revoke");
                bridge::api_post_no_body(&path).await.map(Outcome::Revoked)
            }
            ConfirmKind::Rotate => {
                let path = format!("/api/v1/agents/{agent}/rotate-key");
                bridge::api_post_no_body(&path).await.map(Outcome::Rotated)
            }
            ConfirmKind::Delete => bridge::api_delete(&memory_path(&confirm.id))
                .await
                .map(|()| Outcome::Deleted),
        };
        apply_confirmed(state, &confirm, ticket, reply);
    });
}

fn apply_confirmed(
    state: WorkspaceState,
    confirm: &Confirm,
    ticket: Ticket,
    reply: Result<Outcome, ApiError>,
) {
    let key = (confirm.kind, confirm.id.clone());
    // Signing out clears the pending actions, and their replies with them.
    if ticket.session != state.session.0.get_untracked()
        || !state.confirm_pending.0.with_untracked(|p| p.contains(&key))
    {
        return;
    }
    state.confirm_pending.1.update(|p| {
        p.remove(&key);
    });
    // Another dialog may be open by now; this reply is not about that one.
    let current = state.confirm.0.get_untracked().as_ref() == Some(confirm);
    match reply {
        Ok(outcome) => {
            if current {
                cancel_confirm(state);
            }
            match outcome {
                Outcome::Revoked(agent) => {
                    let shown = state
                        .issued_key
                        .0
                        .with_untracked(|b| b.as_ref().is_some_and(|b| b.agent_id == agent.id));
                    if shown {
                        state.issued_key.1.set(None);
                    }
                    store_agent(state, agent);
                    load_agents(state);
                    state.set_notice("Agent revoked.");
                }
                Outcome::Rotated(response) => {
                    show_key(state, ticket, &response.agent, response.api_key);
                    store_agent(state, response.agent);
                    load_agents(state);
                }
                Outcome::Deleted => {
                    forget_memory(state, &confirm.id);
                    load_memories(state);
                    state.set_notice("Memory deleted.");
                }
            }
        }
        Err(err) => {
            let what = match confirm.kind {
                ConfirmKind::Revoke => "Agent revocation",
                ConfirmKind::Rotate => "Key rotation",
                ConfirmKind::Delete => "Delete memory",
            };
            let message = failure_message(what, &err);
            if err.status == 404 {
                // Nothing is left to confirm: close, and say it once.
                if current {
                    cancel_confirm(state);
                }
                match confirm.kind {
                    ConfirmKind::Delete => {
                        forget_memory(state, &confirm.id);
                        load_memories(state);
                    }
                    ConfirmKind::Revoke | ConfirmKind::Rotate => {
                        forget_agent(state, &confirm.id);
                        load_agents(state);
                    }
                }
                state.set_error(message);
            } else if current {
                state.confirm_error.1.set(Some(message));
            } else {
                state.set_error(message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::Tab;
    use super::*;
    use chrono::Utc;
    use ember_domain::{AgentProfile, AgentStatus, MemoryEntry, MemoryScope};

    fn html(view: View) -> String {
        weave::render(view).html
    }

    fn agent(id: &str) -> AgentProfile {
        AgentProfile {
            id: id.into(),
            project_id: "default".into(),
            name: "Bot".into(),
            slug: "bot".into(),
            description: String::new(),
            capabilities: Vec::new(),
            status: AgentStatus::Active,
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
        }
    }

    fn memory(id: &str) -> MemoryEntry {
        MemoryEntry {
            id: id.into(),
            project_id: "default".into(),
            scope: MemoryScope::Shared,
            title: id.into(),
            summary: "s".into(),
            tags: Vec::new(),
            source_thread_id: None,
            embedding: None,
            created_by: "u".into(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn busy() -> ApiError {
        ApiError {
            status: 503,
            code: "BUSY".into(),
            message: "try later".into(),
        }
    }

    fn on_agents() -> WorkspaceState {
        let state = WorkspaceState::new();
        state.active_tab.1.set(Tab::Agents);
        state.agents.1.set(vec![agent("a1"), agent("a2")]);
        state
    }

    #[test]
    fn each_dialog_names_its_target() {
        for (kind, headline) in [
            (ConfirmKind::Revoke, "Revoke Bot (@bot)?"),
            (ConfirmKind::Rotate, "Rotate the API key for Bot (@bot)?"),
            (ConfirmKind::Delete, "Delete this memory?"),
        ] {
            let state = WorkspaceState::new();
            open_confirm(state, kind, "a1", "Bot (@bot)");
            let out = html(render_confirm(state));
            assert!(out.contains(headline), "{out}");
            assert!(out.contains("Bot (@bot)"), "{out}");
            assert!(out.contains("<dialog"), "{out}");
            assert!(out.contains("Cancel"), "{out}");
        }
        assert_eq!(html(render_confirm(WorkspaceState::new())), "");
    }

    #[test]
    fn cancel_sends_and_changes_nothing() {
        let state = on_agents();
        open_confirm(state, ConfirmKind::Revoke, "a1", "Bot");
        cancel_confirm(state);
        assert!(state.confirm.0.get_untracked().is_none());
        assert!(begin_confirmed(state).is_none());
        assert_eq!(state.agents.0.get_untracked().len(), 2);
    }

    #[test]
    fn the_target_stays_when_the_list_changes_and_is_sent_once() {
        let state = on_agents();
        open_confirm(state, ConfirmKind::Revoke, "a1", "Bot");
        state.agents.1.set(vec![agent("a2")]);
        let (confirm, _) = begin_confirmed(state).expect("sent");
        assert_eq!(confirm.id, "a1");
        assert!(begin_confirmed(state).is_none(), "a second click");
        let out = html(render_confirm(state));
        assert!(out.contains("aria-disabled=\"true\""), "{out}");
    }

    #[test]
    fn a_failure_keeps_the_dialog_open_and_can_be_tried_again() {
        let state = on_agents();
        open_confirm(state, ConfirmKind::Revoke, "a1", "Bot");
        let (confirm, ticket) = begin_confirmed(state).unwrap();
        apply_confirmed(state, &confirm, ticket, Err(busy()));
        assert_eq!(state.confirm.0.get_untracked().as_ref(), Some(&confirm));
        let message = state.confirm_error.0.get_untracked().unwrap_or_default();
        assert!(message.contains("busy"), "{message}");
        assert!(begin_confirmed(state).is_some());
    }

    #[test]
    fn a_late_reply_does_not_close_another_dialog() {
        let state = on_agents();
        open_confirm(state, ConfirmKind::Revoke, "a1", "Bot");
        let (first, ticket) = begin_confirmed(state).unwrap();
        cancel_confirm(state);
        open_confirm(state, ConfirmKind::Revoke, "a2", "Other");
        let mut revoked = agent("a1");
        revoked.status = AgentStatus::Revoked;
        apply_confirmed(state, &first, ticket, Ok(Outcome::Revoked(revoked)));
        assert_eq!(state.confirm.0.get_untracked().unwrap().id, "a2");
        assert_eq!(
            state.agents.0.get_untracked()[0].status,
            AgentStatus::Revoked
        );
        assert_eq!(
            state.agents.0.get_untracked()[1].status,
            AgentStatus::Active
        );
    }

    #[test]
    fn a_rotated_key_is_shown_once_and_revoking_that_agent_removes_it() {
        let state = on_agents();
        open_confirm(state, ConfirmKind::Rotate, "a1", "Bot");
        let (confirm, ticket) = begin_confirmed(state).unwrap();
        let reply = RotateKeyResponse {
            agent: agent("a1"),
            api_key: "emb_rotated".into(),
        };
        apply_confirmed(state, &confirm, ticket, Ok(Outcome::Rotated(reply)));
        assert!(state.confirm.0.get_untracked().is_none());
        let banner = state.issued_key.0.get_untracked().expect("banner");
        assert_eq!(banner.api_key, "emb_rotated");

        open_confirm(state, ConfirmKind::Revoke, "a1", "Bot");
        let (confirm, ticket) = begin_confirmed(state).unwrap();
        apply_confirmed(state, &confirm, ticket, Ok(Outcome::Revoked(agent("a1"))));
        assert!(state.issued_key.0.get_untracked().is_none());
    }

    #[test]
    fn a_deleted_memory_leaves_the_list_and_only_that_one() {
        let state = WorkspaceState::new();
        state.memories.1.set(vec![memory("m1"), memory("m2")]);
        open_confirm(state, ConfirmKind::Delete, "m2", "m2");
        let (confirm, ticket) = begin_confirmed(state).unwrap();
        apply_confirmed(state, &confirm, ticket, Ok(Outcome::Deleted));
        let left = state.memories.0.get_untracked();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, "m1");
    }

    #[test]
    fn leaving_the_screen_or_signing_out_closes_the_dialog() {
        let state = on_agents();
        open_confirm(state, ConfirmKind::Revoke, "a1", "Bot");
        state.show_tab(Tab::Memories);
        assert!(state.confirm.0.get_untracked().is_none());

        open_confirm(state, ConfirmKind::Revoke, "a1", "Bot");
        let (confirm, ticket) = begin_confirmed(state).unwrap();
        reset_confirm(state);
        state.agents.1.set(Vec::new());
        apply_confirmed(state, &confirm, ticket, Err(busy()));
        assert!(state.confirm.0.get_untracked().is_none());
        assert!(state.error_banner.0.get_untracked().is_none());
    }

    #[test]
    fn a_memory_id_stays_one_path_segment() {
        assert_eq!(memory_path("a/b?c"), "/api/v1/memories/a%2Fb%3Fc");
    }

    #[test]
    fn a_dialog_closed_while_sending_stays_until_the_reply() {
        let state = on_agents();
        open_confirm(state, ConfirmKind::Revoke, "a1", "Bot");
        let (confirm, ticket) = begin_confirmed(state).unwrap();
        assert!(dialog_closed(state, &confirm), "open it again");
        assert_eq!(state.confirm.0.get_untracked().as_ref(), Some(&confirm));
        let out = html(render_confirm(state));
        assert!(out.contains("Sending"), "{out}");

        apply_confirmed(state, &confirm, ticket, Err(busy()));
        assert!(!dialog_closed(state, &confirm), "closable after the reply");
        assert!(state.confirm.0.get_untracked().is_none());
    }

    #[test]
    fn a_target_that_is_gone_closes_the_dialog_and_is_said_once() {
        let gone = || ApiError {
            status: 404,
            code: "NOT_FOUND".into(),
            message: "no such item".into(),
        };
        let state = on_agents();
        state.memories.1.set(vec![memory("m1"), memory("m2")]);
        for (kind, id) in [
            (ConfirmKind::Delete, "m2"),
            (ConfirmKind::Revoke, "a1"),
            (ConfirmKind::Rotate, "a2"),
        ] {
            state.clear_error();
            open_confirm(state, kind, id, id);
            let (confirm, ticket) = begin_confirmed(state).unwrap();
            apply_confirmed(state, &confirm, ticket, Err(gone()));
            assert!(state.confirm.0.get_untracked().is_none(), "{kind:?}");
            assert!(state.confirm_error.0.get_untracked().is_none(), "{kind:?}");
            let banner = state.error_banner.0.get_untracked().unwrap_or_default();
            assert!(banner.contains("no longer exists"), "{banner}");
        }
        assert_eq!(state.memories.0.get_untracked().len(), 1);
        assert!(state.agents.0.get_untracked().is_empty());
    }
}
