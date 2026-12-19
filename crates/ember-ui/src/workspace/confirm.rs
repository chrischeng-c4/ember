//! The confirmation before an agent or a memory is changed for good.

use ember_domain::{AgentProfile, RotateKeyResponse};
use weave::View;

use super::state::{Confirm, ConfirmKind, Tab, Ticket, WorkspaceState};
use crate::bridge::ApiError;

// Signatures for the tests; the behaviour follows.
pub(super) enum Outcome {
    Revoked(AgentProfile),
    Rotated(RotateKeyResponse),
    Deleted,
}
pub(super) fn open_confirm(_state: WorkspaceState, _kind: ConfirmKind, _id: &str, _name: &str) {}
fn cancel_confirm(_state: WorkspaceState) {}
pub(super) fn reset_confirm(_state: WorkspaceState) {}
pub(super) fn render_confirm(_state: WorkspaceState) -> View {
    View::Empty
}
fn begin_confirmed(_state: WorkspaceState) -> Option<(Confirm, Ticket)> {
    None
}
fn apply_confirmed(
    _state: WorkspaceState,
    _confirm: &Confirm,
    _ticket: Ticket,
    _reply: Result<Outcome, ApiError>,
) {
}
fn memory_path(_id: &str) -> String {
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ember_domain::{AgentProfile, AgentStatus, MemoryEntry, MemoryScope};

    fn html(view: View) -> String {
        weave::render(view).html
    }

    fn agent(id: &str) -> AgentProfile {
        AgentProfile {
            id: id.into(),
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
        }
    }

    fn memory(id: &str) -> MemoryEntry {
        MemoryEntry {
            id: id.into(),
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
}
