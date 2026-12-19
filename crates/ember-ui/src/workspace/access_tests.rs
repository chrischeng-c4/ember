use super::super::state::{Access, AccessNote, IssuedKeyBanner};
use super::super::{adopt_user, apply_auth_user};
use super::*;
use crate::bridge::AuthUser;

fn user(uid: &str) -> AuthUser {
    AuthUser {
        uid: uid.into(),
        email: "sam@example.com".into(),
        display_name: "Sam".into(),
        is_demo: false,
        token_sign_in: None,
    }
}

fn error(status: u16, code: &str) -> ApiError {
    ApiError {
        status,
        code: code.into(),
        message: "m".into(),
    }
}

fn denied() -> ApiError {
    error(403, "NOT_ALLOWLISTED")
}

fn signed_in(reply: Result<(), ApiError>) -> WorkspaceState {
    let state = WorkspaceState::new();
    apply_auth_user(state, Some(user("u1")));
    answer(state, reply);
    state
}

fn answer(state: WorkspaceState, reply: Result<(), ApiError>) {
    let session = begin_check(state);
    apply_access(state, session, reply);
}

fn access(state: WorkspaceState) -> Access {
    state.access.0.get_untracked()
}

fn note(state: WorkspaceState) -> Option<AccessNote> {
    state.access_note.0.get_untracked()
}

fn html(state: WorkspaceState) -> String {
    weave::render(render_access(state)).html
}

#[test]
fn signing_in_starts_a_check_and_shows_no_workspace() {
    let state = WorkspaceState::new();
    apply_auth_user(state, Some(user("u1")));
    assert_eq!(access(state), Access::Checking);
    assert!(state.access_checking.0.get_untracked());
    let out = html(state);
    assert!(out.contains("Checking access…"), "{out}");
    assert!(out.contains("role=\"progressbar\""), "{out}");
}

#[test]
fn only_the_allowlist_code_means_no_access() {
    assert_eq!(access(signed_in(Ok(()))), Access::Allowed);
    assert_eq!(access(signed_in(Err(denied()))), Access::Denied);
    for (status, code, rejected) in [
        (0, "NETWORK_ERROR", false),
        (500, "INTERNAL_ERROR", false),
        (503, "BUSY", false),
        (403, "FORBIDDEN", false),
        (200, "DECODE_ERROR", false),
        (401, "UNAUTHORIZED", true),
    ] {
        let state = signed_in(Err(error(status, code)));
        assert_eq!(
            access(state),
            Access::Failed { rejected },
            "{status} {code}"
        );
    }
}

#[test]
fn a_failed_check_offers_retry_unless_the_sign_in_was_refused() {
    let out = html(signed_in(Err(error(500, "INTERNAL_ERROR"))));
    assert!(out.contains("Could not check your access"), "{out}");
    assert!(
        out.contains("The server could not be reached. Try again."),
        "{out}"
    );
    assert!(
        out.contains(">Retry<") && out.contains(">Sign out<"),
        "{out}"
    );
    assert!(!out.contains("No access"), "{out}");

    let out = html(signed_in(Err(error(401, "UNAUTHORIZED"))));
    assert!(out.contains("Your sign-in was not accepted."), "{out}");
    assert!(!out.contains(">Retry<"), "{out}");
}

#[test]
fn a_retry_after_a_failure_shows_the_check_again() {
    let state = signed_in(Err(error(0, "NETWORK_ERROR")));
    begin_check(state);
    assert_eq!(access(state), Access::Checking);
}

#[test]
fn no_access_shows_the_account_and_its_uid_in_tab_order() {
    let out = html(signed_in(Err(denied())));
    for text in [
        "id=\"ember-access-title\"",
        "tabindex=\"-1\"",
        ">No access<",
        "This account is not on the allowlist for this workspace.",
        "sam@example.com",
        "Your UID",
        ">u1</code>",
        "Ask the administrator to add your UID, then check again.",
    ] {
        assert!(out.contains(text), "{text}: {out}");
    }
    let at = |id: &str| out.find(id).unwrap_or_else(|| panic!("{id}: {out}"));
    assert!(at("ember-copy-uid") < at("ember-check-again"));
    assert!(at("ember-check-again") < at("ember-access-sign-out"));
    assert_eq!(out.matches("role=\"status\"").count(), 2, "{out}");
}

#[test]
fn a_pasted_token_shows_its_subject_or_no_uid() {
    for (subject, shown) in [("real-uid", true), ("", false)] {
        let state = WorkspaceState::new();
        apply_auth_user(
            state,
            Some(AuthUser {
                token_sign_in: Some(subject.into()),
                ..user("manual-token-user")
            }),
        );
        answer(state, Err(denied()));
        let out = html(state);
        assert!(out.contains("Signed in with a pasted token"), "{out}");
        assert!(!out.contains("sam@example.com"), "{out}");
        assert!(!out.contains("manual-token-user"), "{out}");
        assert_eq!(out.contains("Your UID"), shown, "{out}");
        assert_eq!(out.contains("ember-copy-uid"), shown, "{out}");
    }
}

#[test]
fn copying_the_uid_says_whether_it_worked() {
    let state = signed_in(Err(denied()));
    state.uid_copied.1.set(Some(true));
    assert!(html(state).contains("UID copied."));
    state.uid_copied.1.set(Some(false));
    assert!(html(state).contains("Could not copy. Select the UID and copy it yourself."));
}

#[test]
fn check_again_reports_what_came_of_it() {
    let state = signed_in(Err(denied()));
    begin_check(state);
    assert_eq!(access(state), Access::Denied);
    let out = html(state);
    assert!(out.contains("Checking…"), "{out}");
    assert!(out.contains("aria-disabled=\"true\""), "{out}");

    answer(state, Err(denied()));
    assert_eq!(note(state), Some(AccessNote::StillDenied));
    assert!(html(state).contains("Still no access. The administrator may not have applied"));
    assert!(!state.access_checking.0.get_untracked());

    answer(state, Err(error(0, "NETWORK_ERROR")));
    assert_eq!(access(state), Access::Denied);
    assert_eq!(note(state), Some(AccessNote::Failed));
    assert!(html(state).contains("Could not check your access."));

    answer(state, Ok(()));
    assert_eq!(access(state), Access::Allowed);
    assert_eq!(note(state), None);
}

#[test]
fn a_reply_for_an_earlier_account_is_dropped() {
    let state = WorkspaceState::new();
    apply_auth_user(state, Some(user("u1")));
    let old = begin_check(state);
    apply_auth_user(state, Some(user("u2")));
    apply_access(state, old, Ok(()));
    assert_eq!(access(state), Access::Checking);
    apply_auth_user(state, None);
    apply_access(state, old, Err(denied()));
    assert_eq!(access(state), Access::Checking);
}

#[test]
fn the_same_account_reported_again_stays_allowed() {
    let state = signed_in(Ok(()));
    adopt_user(state, user("u1"));
    apply_auth_user(state, Some(user("u1")));
    assert_eq!(access(state), Access::Allowed);
    assert!(!state.access_checking.0.get_untracked());
}

#[test]
fn removal_from_the_list_forgets_the_data_and_keeps_the_account() {
    let state = signed_in(Ok(()));
    state.selected_thread_id.1.set(Some("t1".into()));
    state
        .composer_texts
        .1
        .update(|t| drop(t.insert("t1".into(), "draft".into())));
    state.issued_key.1.set(Some(IssuedKeyBanner {
        agent_id: "a1".into(),
        agent_name: "Bot".into(),
        api_key: "emb_example".into(),
    }));
    state.set_error("Failed to load tasks");
    state.set_notice("Saved.");
    let before = state.session.0.get_untracked();

    answer(state, Err(denied()));

    assert_eq!(access(state), Access::Denied);
    assert_eq!(note(state), None);
    assert!(state.auth_user.0.get_untracked().is_some());
    assert_eq!(state.account.0.get_untracked().as_deref(), Some("u1"));
    assert!(state.selected_thread_id.0.get_untracked().is_none());
    assert!(state.composer_texts.0.get_untracked().is_empty());
    assert!(state.issued_key.0.get_untracked().is_none());
    assert!(state.error_banner.0.get_untracked().is_none());
    assert!(state.notice_banner.0.get_untracked().is_none());
    assert_ne!(state.session.0.get_untracked(), before);
}

#[test]
fn a_failed_recheck_while_in_the_workspace_changes_nothing() {
    let state = signed_in(Ok(()));
    answer(state, Err(error(500, "INTERNAL_ERROR")));
    assert_eq!(access(state), Access::Allowed);
}

#[test]
fn a_deep_link_waits_for_the_check() {
    let state = WorkspaceState::new();
    state.selected_thread_id.1.set(Some("t1".into()));
    apply_auth_user(state, Some(user("u1")));
    answer(state, Err(denied()));
    assert_eq!(
        state.selected_thread_id.0.get_untracked().as_deref(),
        Some("t1")
    );
}

#[test]
fn the_same_account_reported_again_is_not_checked_again() {
    for reply in [denied(), error(500, "INTERNAL_ERROR")] {
        let state = signed_in(Err(reply));
        let before = access(state);
        apply_auth_user(state, Some(user("u1")));
        assert!(!state.access_checking.0.get_untracked(), "{before:?}");
        assert_eq!(access(state), before);
    }
}

#[test]
fn check_again_clears_what_the_last_copy_said() {
    let state = signed_in(Err(denied()));
    state.uid_copied.1.set(Some(true));
    begin_check(state);
    assert_eq!(state.uid_copied.0.get_untracked(), None);
}

#[test]
fn every_screen_has_a_title_that_can_take_the_focus() {
    use super::super::agents::render_agents_tab;
    use super::super::memories::render_memories_tab;
    use super::super::tasks::render_tasks_tab;
    use super::super::threads::render_threads_tab;

    let screens: [fn(WorkspaceState) -> View; 4] = [
        render_threads_tab,
        render_tasks_tab,
        render_agents_tab,
        render_memories_tab,
    ];
    for render in screens {
        let out = weave::render(render(WorkspaceState::new())).html;
        assert_eq!(
            out.matches("<h2 id=\"ember-screen-title\" tabindex=\"-1\"")
                .count(),
            1,
            "{out}"
        );
    }
}
