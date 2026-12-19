//! Whether the signed-in account may use the workspace, and the screens that say it may not.

use ember_domain::MeResponse;
use weave::{View, view};
use weave_surface::{ProgressIndicatorOptions, circular_progress};

use super::icons::{self, logo, outline};
use super::shell::sign_out;
use super::state::{Access, AccessNote, Tab, WorkspaceState};
use super::threads::BACK_ID;
use super::{forget_user, refresh_all, start_live, stop_live};
use crate::bridge::{self, ApiError, AuthUser};

const TITLE_ID: &str = "ember-access-title";

/// Asks the server whether the signed-in account may use the workspace.
pub(super) fn check_access(state: WorkspaceState) {
    let session = begin_check(state);
    bridge::spawn_local(async move {
        let reply = bridge::api_get::<MeResponse>("/api/v1/me").await;
        apply_access(state, session, reply.map(drop));
    });
}

/// Starts a check: marks it as on its way and returns the session that asks.
pub(super) fn begin_check(state: WorkspaceState) -> u64 {
    state.access_checking.1.set(true);
    state.access_note.1.set(None);
    state.uid_copied.1.set(None);
    if matches!(state.access.0.get_untracked(), Access::Failed { .. }) {
        state.access.1.set(Access::Checking);
    }
    state.session.0.get_untracked()
}

/// Takes the reply of `GET /api/v1/me` that was asked for in `session`.
pub(super) fn apply_access(state: WorkspaceState, session: u64, reply: Result<(), ApiError>) {
    // The account that asked has left.
    if session != state.session.0.get_untracked() {
        return;
    }
    state.access_checking.1.set(false);
    let was = state.access.0.get_untracked();
    match reply {
        Ok(()) if was != Access::Allowed => {
            state.access.1.set(Access::Allowed);
            refresh_all(state);
            start_live(state);
            focus_workspace(state);
        }
        Ok(()) => {}
        Err(err) if err.is_not_allowlisted() => match was {
            Access::Allowed => remove_access(state),
            Access::Denied => state.access_note.1.set(Some(AccessNote::StillDenied)),
            _ => show(state, Access::Denied),
        },
        Err(err) => match was {
            // The screens report their own errors.
            Access::Allowed => {}
            Access::Denied => state.access_note.1.set(Some(AccessNote::Failed)),
            _ => show(
                state,
                Access::Failed {
                    rejected: err.status == 401,
                },
            ),
        },
    }
}

/// Puts the focus on the screen that has just opened.
fn focus_workspace(state: WorkspaceState) {
    bridge::focus_or("ember-screen-title", "ember-screen-title");
    // A link to a thread opens its conversation. Phones hide the list and its title, and
    // show the back button; desktops hide that button, so the focus stays on the title.
    if state.active_tab.0.get_untracked() == Tab::Threads
        && state.conversation_open.0.get_untracked()
    {
        bridge::focus_or(BACK_ID, "ember-screen-title");
    }
}

/// A request was refused by the allowlist while the workspace is open. The reply may be
/// an old one, so the server is asked about the account that is signed in now.
pub(super) fn recheck(state: WorkspaceState) {
    if state.access.0.get_untracked() == Access::Allowed && !state.access_checking.0.get_untracked()
    {
        check_access(state);
    }
}

/// Clears the workspace of an account that was taken off the list, but not the account.
fn remove_access(state: WorkspaceState) {
    stop_live();
    let account = state.account.0.get_untracked();
    forget_user(state);
    state.account.1.set(account);
    state.clear_error();
    state.notice_banner.1.set(None);
    show(state, Access::Denied);
}

/// Changes to a card and moves the focus to its title.
fn show(state: WorkspaceState, access: Access) {
    state.access.1.set(access);
    focus_title();
}

/// Puts the focus on the title of the card, once it is drawn.
pub(super) fn focus_title() {
    bridge::focus_or(TITLE_ID, TITLE_ID);
}

/// The card shown in place of the workspace.
pub(super) fn render_access(state: WorkspaceState) -> View {
    match state.access.0.get() {
        Access::Allowed => View::Empty,
        Access::Checking => render_checking(),
        Access::Denied => render_denied(state),
        Access::Failed { rejected } => render_failed(state, rejected),
    }
}

fn card(label: &'static str, body: View) -> View {
    view! {
        <section class="ember-access-gate">
            <section class="ember-auth-card" aria-label=label>{body}</section>
        </section>
    }
}

fn title(text: &'static str) -> View {
    view! {
        <div class="ember-auth-title">{logo()}<h1 id=TITLE_ID tabindex="-1">{text}</h1></div>
    }
}

fn render_checking() -> View {
    let spinner = circular_progress(ProgressIndicatorOptions::circular(
        "ember-checking",
        "Checking access",
    ));
    card(
        "Checking access",
        view! {
            {title("Ember Hub")}
            <div class="ember-access-wait">
                {spinner}
                <p role="status">"Checking access…"</p>
            </div>
        },
    )
}

fn sign_out_button(state: WorkspaceState, class: &'static str) -> View {
    view! {
        <button type="button" id="ember-access-sign-out" class=class on:click=move |_| sign_out(state)>
            "Sign out"
        </button>
    }
}

fn render_failed(state: WorkspaceState, rejected: bool) -> View {
    let (reason, actions) = if rejected {
        (
            "Your sign-in was not accepted. Sign out and sign in again.",
            sign_out_button(state, "ember-access-button ember-access-button--filled"),
        )
    } else {
        let out = sign_out_button(state, "ember-access-button ember-access-button--text");
        (
            "The server could not be reached. Try again.",
            view! {
                <button
                    type="button"
                    id="ember-access-retry"
                    class="ember-access-button ember-access-button--filled"
                    on:click=move |_| check_access(state)
                >
                    "Retry"
                </button>
                {out}
            },
        )
    };
    card(
        "Could not check your access",
        view! {
            {title("Could not check your access")}
            <p class="ember-access-error" role="alert">{reason}</p>
            <div class="ember-auth-actions">{actions}</div>
        },
    )
}

/// The UID to show for `user`, if it is known.
fn shown_uid(user: &AuthUser) -> Option<String> {
    match &user.token_sign_in {
        Some(subject) => (!subject.is_empty()).then(|| subject.clone()),
        None => Some(user.uid.clone()),
    }
}

fn account_label(user: &AuthUser) -> String {
    if user.token_sign_in.is_some() {
        "Signed in with a pasted token".to_owned()
    } else if !user.email.is_empty() {
        user.email.clone()
    } else {
        user.display_name.clone()
    }
}

fn copy_uid(state: WorkspaceState, uid: String) {
    let session = state.session.0.get_untracked();
    state.uid_copied.1.set(None);
    bridge::spawn_local(async move {
        let worked = bridge::copy_text(&uid).await.is_ok();
        if session == state.session.0.get_untracked() {
            state.uid_copied.1.set(Some(worked));
        }
    });
}

/// The UID and the button that copies it.
fn uid_parts(state: WorkspaceState, uid: String) -> (View, View) {
    let shown = uid.clone();
    let value = view! {
        <div class="ember-access-label">"Your UID"</div>
        <code class="ember-access-uid">{shown}</code>
    };
    let copy = view! {
        <div class="ember-auth-actions">
            <button
                type="button"
                id="ember-copy-uid"
                class="ember-access-button ember-access-button--tonal"
                on:click=move |_| copy_uid(state, uid.clone())
            >
                {outline(icons::COPY)}
                "Copy UID"
            </button>
            <p
                class=move || match state.uid_copied.0.get() {
                    Some(false) => "ember-access-status ember-access-error",
                    _ => "ember-access-status",
                }
                role="status"
            >
                {move || match state.uid_copied.0.get() {
                    Some(true) => "UID copied.",
                    Some(false) => "Could not copy. Select the UID and copy it yourself.",
                    None => "",
                }}
            </p>
        </div>
    };
    (value, copy)
}

fn render_denied(state: WorkspaceState) -> View {
    let Some(user) = state.auth_user.0.get() else {
        return View::Empty;
    };
    let account = account_label(&user);
    let (uid, copy) = match shown_uid(&user) {
        Some(uid) => uid_parts(state, uid),
        None => (View::Empty, View::Empty),
    };
    let checking = move || state.access_checking.0.get();
    card(
        "No access",
        view! {
            {title("No access")}
            <p class="ember-access-text">"This account is not on the allowlist for this workspace."</p>
            <div class="ember-access-account">
                <div class="ember-access-label">"Signed in as"</div>
                <div class="ember-access-value">{account}</div>
                {uid}
            </div>
            {copy}
            <p class="ember-access-text">"Ask the administrator to add your UID, then check again."</p>
            <div class="ember-auth-actions">
                <button
                    type="button"
                    id="ember-check-again"
                    class="ember-access-button ember-access-button--filled"
                    aria-disabled=move || if checking() { "true" } else { "false" }
                    on:click=move |_| {
                        if !state.access_checking.0.get_untracked() {
                            check_access(state);
                        }
                    }
                >
                    {move || if checking() { "Checking…" } else { "Check again" }}
                </button>
                {sign_out_button(state, "ember-access-button ember-access-button--text")}
                <p
                    class=move || match state.access_note.0.get() {
                        Some(AccessNote::Failed) => "ember-access-status ember-access-error",
                        _ => "ember-access-status",
                    }
                    role="status"
                >
                    {move || match state.access_note.0.get() {
                        Some(AccessNote::StillDenied) => {
                            "Still no access. The administrator may not have applied the change yet."
                        }
                        Some(AccessNote::Failed) => "Could not check your access.",
                        None => "",
                    }}
                </p>
            </div>
        },
    )
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
