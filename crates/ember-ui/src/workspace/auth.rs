//! Sign-in screen.

use ember_domain::ClientConfig;
use weave::{View, view};
use weave_surface::{
    ButtonAction, ButtonAppearance, ButtonOptions, TextFieldKind, TextFieldOptions, WeaveHandler,
    button, text_field,
};

use super::icons::{self, logo, outline};
use super::refresh_all;
use super::state::WorkspaceState;
use crate::bridge;
use crate::reactive::reactive_slot;

pub(super) fn render_auth_gate(state: WorkspaceState) -> View {
    let cfg = state.config.0.get();
    let has_emulator = cfg.as_ref().is_some_and(|c| c.auth_emulator_url.is_some());

    let (email_a, name_a, email_b, name_b) = extract_demo_users(cfg.as_ref());

    let demo_button = move |id: &str, label: &str, email: String, name: String| {
        button(
            ButtonOptions::new(
                id,
                label,
                ButtonAction::Command(WeaveHandler::new(move |_| {
                    sign_in_demo(state, email.clone(), name.clone());
                })),
            )
            .appearance(ButtonAppearance::Tonal),
        )
    };
    let emulator_section = if has_emulator {
        let first = demo_button("ember-demo-a", "Sign in as User A (Owner)", email_a, name_a);
        let second = demo_button(
            "ember-demo-b",
            "Sign in as User B (Partner)",
            email_b,
            name_b,
        );
        view! {
            <div class="ember-auth-divider"><span>"Local Auth Emulator"</span></div>
            <div class="ember-auth-actions">{first}{second}</div>
        }
    } else {
        View::Empty
    };

    let google = button(ButtonOptions::new(
        "ember-google",
        "Sign in with Google",
        ButtonAction::Command(WeaveHandler::new(move |_| sign_in_google(state))),
    ));
    let name = state.manual_name.0.get_untracked();
    let name_field = text_field(
        TextFieldOptions::new("ember-display-name", "display_name", "Display Name")
            .value(&name)
            .placeholder("Local Owner")
            .on_input(WeaveHandler::new(move |ev: weave::Event| {
                if let Some(v) = ev.target_value() {
                    state.manual_name.1.set(v);
                }
            })),
    );
    let with_token = button(
        ButtonOptions::new(
            "ember-token-submit",
            "Continue with Token",
            ButtonAction::Command(WeaveHandler::new(move |_| submit_manual_token(state))),
        )
        .appearance(ButtonAppearance::Outlined),
    );

    view! {
        <section class="ember-auth-gate">
            <section class="ember-auth-card" aria-label="Sign in">
                <div class="ember-auth-hero">
                    <div class="ember-auth-title">{logo()}<h1>"Ember Hub"</h1></div>
                    <p>
                        "Private multi-agent collaboration workspace. Sign in with an allowlisted account to access threads, approvals, agents, and shared memories."
                    </p>
                </div>

                <div class="ember-auth-actions">{google}</div>

                {emulator_section}

                <details class="ember-dev-fallback">
                    <summary>"Manual Token / Dev Fallback"{outline(icons::CHEVRON)}</summary>
                    <div class="ember-form-stack">
                        {name_field}
                        <div aria-live="polite">
                            {reactive_slot("div", "ember-token-field", move || {
                                render_token_field(state)
                            })}
                        </div>
                        <div class="ember-auth-actions">{with_token}</div>
                    </div>
                </details>
            </section>
        </section>
    }
}

fn sign_in_google(state: WorkspaceState) {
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

/// Bearer token input with its own error message.
fn render_token_field(state: WorkspaceState) -> View {
    let error = state.token_error.0.get();
    let mut options = TextFieldOptions::new("ember-token", "token", "Bearer / ID Token")
        .kind(TextFieldKind::Password)
        .placeholder("Paste Firebase ID token or dev token")
        .on_input(WeaveHandler::new(move |ev: weave::Event| {
            if let Some(v) = ev.target_value() {
                state.manual_token.1.set(v);
            }
        }));
    if let Some(error) = error.as_deref() {
        options = options.error(error);
    }
    text_field(options).unwrap_or(View::Empty)
}

/// Signs in with the pasted token.
fn submit_manual_token(state: WorkspaceState) {
    let token = state.manual_token.0.get_untracked();
    let name = state.manual_name.0.get_untracked();
    if token.trim().is_empty() {
        state
            .token_error
            .1
            .set(Some("Enter a bearer token first.".to_owned()));
        return;
    }
    // Only clear a shown error: every change redraws the field and empties it.
    if state.token_error.0.get_untracked().is_some() {
        state.token_error.1.set(None);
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

#[cfg(test)]
mod tests {
    use ember_domain::DemoUser;

    use super::*;

    fn html(view: View) -> String {
        weave::render(view).html
    }

    #[test]
    fn sign_in_screen_uses_surface_buttons() {
        let out = html(render_auth_gate(WorkspaceState::new()));
        assert!(out.contains("sm-button--filled"), "{out}");
        assert!(out.contains("Sign in with Google"), "{out}");
        assert!(out.contains("Manual Token / Dev Fallback"), "{out}");
        assert!(out.contains("Continue with Token"), "{out}");
        assert!(out.contains("sm-button--outlined"), "{out}");
        assert!(!out.contains("Local Auth Emulator"), "{out}");
    }

    #[test]
    fn sign_in_screen_offers_demo_users_with_the_emulator() {
        let state = WorkspaceState::new();
        state.config.1.set(Some(ClientConfig {
            auth_emulator_url: Some("http://127.0.0.1:9099".into()),
            demo_users: vec![DemoUser {
                uid: "demo-user-a".into(),
                email: "user-a@ember.local".into(),
                display_name: "Demo User A".into(),
            }],
            ..ClientConfig::default()
        }));
        let out = html(render_auth_gate(state));
        assert!(out.contains("Local Auth Emulator"), "{out}");
        assert!(out.contains("Sign in as User A (Owner)"), "{out}");
        assert!(out.contains("Sign in as User B (Partner)"), "{out}");
        assert_eq!(out.matches("sm-button--tonal").count(), 2, "{out}");
    }

    #[test]
    fn empty_token_reports_the_error_next_to_the_field() {
        let state = WorkspaceState::new();
        state.manual_token.1.set("   ".into());
        submit_manual_token(state);
        assert_eq!(state.error_banner.0.get_untracked(), None);
        let out = html(render_token_field(state));
        assert!(out.contains("Enter a bearer token first."), "{out}");
        assert!(out.contains("aria-invalid=\"true\""), "{out}");
        assert!(out.contains("type=\"password\""), "{out}");
    }

    #[test]
    fn token_field_starts_without_an_error() {
        let out = html(render_token_field(WorkspaceState::new()));
        assert!(out.contains("Bearer / ID Token"), "{out}");
        assert!(!out.contains("aria-invalid=\"true\""), "{out}");
    }
}
