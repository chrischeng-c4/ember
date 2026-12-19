//! Sign-in screen.

use ember_domain::ClientConfig;
use weave::{View, view};

use super::refresh_all;
use super::state::WorkspaceState;
use crate::bridge;

pub(super) fn render_auth_gate(state: WorkspaceState) -> View {
    let cfg = state.config.0.get();
    let has_emulator = cfg.as_ref().is_some_and(|c| c.auth_emulator_url.is_some());

    let (email_a, name_a, email_b, name_b) = extract_demo_users(cfg.as_ref());

    let emulator_section = if has_emulator {
        let email_a_clone = email_a.clone();
        let name_a_clone = name_a.clone();
        let email_b_clone = email_b.clone();
        let name_b_clone = name_b.clone();
        view! {
            <div class="ember-auth-divider"><span>"Local Auth Emulator"</span></div>
            <div class="ember-demo-buttons">
                <button
                    type="button"
                    class="ember-btn ember-btn-ember"
                    on:click=move |_| {
                        let email = email_a_clone.clone();
                        let name = name_a_clone.clone();
                        sign_in_demo(state, email, name);
                    }
                >
                    "Sign in as User A (Owner)"
                </button>
                <button
                    type="button"
                    class="ember-btn ember-btn-secondary"
                    on:click=move |_| {
                        let email = email_b_clone.clone();
                        let name = name_b_clone.clone();
                        sign_in_demo(state, email, name);
                    }
                >
                    "Sign in as User B (Partner)"
                </button>
            </div>
        }
    } else {
        View::Empty
    };

    view! {
        <section class="ember-auth-gate">
            <div class="ember-auth-card">
                <div class="ember-auth-hero">
                    <h1>"Ember Hub"</h1>
                    <p class="ember-muted">
                        "Private multi-agent collaboration workspace. Sign in with an allowlisted account to access threads, approvals, agents, and shared memories."
                    </p>
                </div>

                <button
                    type="button"
                    class="ember-btn ember-btn-primary ember-btn-block"
                    on:click=move |_| {
                        state.clear_error();
                        bridge::spawn_local(async move {
                            match bridge::sign_in_google().await {
                                Ok(user) => {
                                    state.auth_user.1.set(Some(user));
                                    refresh_all(state);
                                }
                                Err(err) => state.set_error(format!("Google sign-in failed: {err}")),
                            }
                        });
                    }
                >
                    "Sign in with Google"
                </button>

                {emulator_section}

                <details class="ember-dev-fallback">
                    <summary>"Manual Token / Dev Fallback"</summary>
                    <div class="ember-form-stack">
                        <label class="ember-field">
                            <span>"Display Name"</span>
                            <input
                                type="text"
                                class="ember-input"
                                placeholder="Local Owner"
                                value=state.manual_name.0.get_untracked()
                                on:input=move |ev| {
                                    if let Some(v) = ev.target_value() {
                                        state.manual_name.1.set(v);
                                    }
                                }
                            />
                        </label>
                        <label class="ember-field">
                            <span>"Bearer / ID Token"</span>
                            <input
                                type="password"
                                class="ember-input"
                                placeholder="Paste Firebase ID token or dev token"
                                on:input=move |ev| {
                                    if let Some(v) = ev.target_value() {
                                        state.manual_token.1.set(v);
                                    }
                                }
                            />
                        </label>
                        <button
                            type="button"
                            class="ember-btn ember-btn-secondary"
                            on:click=move |_| {
                                let token = state.manual_token.0.get_untracked();
                                let name = state.manual_name.0.get_untracked();
                                if token.trim().is_empty() {
                                    state.set_error("Enter a bearer token first.");
                                    return;
                                }
                                state.clear_error();
                                bridge::spawn_local(async move {
                                    match bridge::set_manual_token(token.trim(), name.trim()).await {
                                        Ok(user) => {
                                            state.auth_user.1.set(Some(user));
                                            refresh_all(state);
                                        }
                                        Err(err) => state.set_error(format!("Manual sign-in failed: {err}")),
                                    }
                                });
                            }
                        >
                            "Continue with Token"
                        </button>
                    </div>
                </details>
            </div>
        </section>
    }
}

fn sign_in_demo(state: WorkspaceState, email: String, display_name: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        match bridge::sign_in_emulator_demo(&email, "ember-demo-pass", &display_name).await {
            Ok(user) => {
                state.auth_user.1.set(Some(user));
                refresh_all(state);
            }
            Err(err) => state.set_error(format!("Emulator sign-in failed: {err}")),
        }
    });
}

fn extract_demo_users(cfg: Option<&ClientConfig>) -> (String, String, String, String) {
    let default_a = ("user-a@ember.local".to_owned(), "User A (Owner)".to_owned());
    let default_b = (
        "user-b@ember.local".to_owned(),
        "User B (Partner)".to_owned(),
    );
    let Some(cfg) = cfg else {
        return (default_a.0, default_a.1, default_b.0, default_b.1);
    };
    let a = cfg
        .demo_users
        .first()
        .map(|u| (u.email.clone(), u.display_name.clone()))
        .unwrap_or(default_a);
    let b = cfg
        .demo_users
        .get(1)
        .map(|u| (u.email.clone(), u.display_name.clone()))
        .unwrap_or(default_b);
    (a.0, a.1, b.0, b.1)
}
