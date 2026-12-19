//! Workspace frame: header, banners and navigation around the four screens.

use ember_domain::{DevicePlatform, RegisterDeviceRequest, Task, TaskStatus, Thread};
use weave::{View, view};

use super::agents::render_agents_tab;
use super::memories::render_memories_tab;
use super::state::{Tab, WorkspaceState};
use super::tasks::render_tasks_tab;
use super::threads::render_threads_tab;
use crate::bridge;
use crate::reactive::reactive_slot;

pub(super) fn render_header(app_name: String, state: WorkspaceState) -> View {
    let badge_text = move || match state.config.0.get() {
        Some(cfg) if cfg.auth_emulator_url.is_some() => "Emulator".to_owned(),
        Some(cfg) if !cfg.firebase_project_id.is_empty() => "Firebase Live".to_owned(),
        Some(_) => "Local Mode".to_owned(),
        None => "Connecting".to_owned(),
    };

    let badge_class = move || match state.config.0.get() {
        Some(cfg) if cfg.auth_emulator_url.is_some() => "ember-badge ember-badge-emulator",
        Some(cfg) if !cfg.firebase_project_id.is_empty() => "ember-badge ember-badge-live",
        _ => "ember-badge ember-badge-local",
    };

    view! {
        <header class="ember-header">
            <div class="ember-brand">
                <span class="ember-logo" aria-hidden="true">
                    <svg viewBox="0 0 24 24" width="22" height="22" fill="currentColor">
                        <path d="M12 2C10.2 5.4 7 7.6 7 12.2C7 15.6 9.3 18.6 12 20C14.7 18.6 17 15.6 17 12.2C17 9.6 15.8 7.5 14.3 5.8C14.1 7.6 13.1 8.8 12.2 9.4C12.8 6.8 12.9 4.4 12 2ZM12 17.6C10.5 16.7 9.5 15 9.5 13.1C9.5 11.7 10.2 10.6 11.2 9.6C11.1 11 11.8 12 12.8 12.6C13.7 13.1 14.5 14 14.5 15.1C14.5 16.4 13.4 17.3 12 17.6Z"/>
                    </svg>
                </span>
                <span class="ember-brand-name">{app_name}</span>
                <span class=badge_class>{badge_text}</span>
            </div>
            {reactive_slot("div", "ember-header-actions", move || {
                match state.auth_user.0.get() {
                    Some(user) => {
                        let push_label = if state.push_enabled.0.get() {
                            "Push Active"
                        } else {
                            "Enable Push"
                        };
                        let push_cls = if state.push_enabled.0.get() {
                            "ember-btn ember-btn-ghost ember-btn-active"
                        } else {
                            "ember-btn ember-btn-ghost"
                        };
                        let label = user.label().to_owned();
                        let email = user.email.clone();
                        view! {
                            <button
                                type="button"
                                class=push_cls
                                on:click=move |_| trigger_enable_push(state)
                            >
                                {push_label}
                            </button>
                            <div class="ember-user-pill">
                                <span class="ember-user-name">{label}</span>
                                <span class="ember-user-email">{email}</span>
                            </div>
                            <button
                                type="button"
                                class="ember-btn ember-btn-secondary"
                                on:click=move |_| {
                                    bridge::spawn_local(async move {
                                        if let Err(err) = bridge::sign_out().await {
                                            state.set_error(format!("Sign out failed: {err}"));
                                        } else {
                                            state.auth_user.1.set(None);
                                            state.set_notice("Signed out.");
                                        }
                                    });
                                }
                            >
                                "Sign Out"
                            </button>
                        }
                    }
                    None => View::Empty,
                }
            })}
        </header>
    }
}

fn trigger_enable_push(state: WorkspaceState) {
    state.clear_error();
    bridge::spawn_local(async move {
        match bridge::enable_push().await {
            Ok(fcm_token) => {
                let req = RegisterDeviceRequest {
                    fcm_token,
                    platform: DevicePlatform::WebPwa,
                    user_agent: bridge::user_agent(),
                };
                match bridge::api_post::<_, serde_json::Value>("/api/v1/devices", &req).await {
                    Ok(_) => {
                        state.push_enabled.1.set(true);
                        state.set_notice("Push notifications enabled for this device.");
                    }
                    Err(err) => {
                        state.set_error(format!("Device registration failed: {err}"));
                    }
                }
            }
            Err(err) => {
                state.set_error(format!("Push notifications unavailable: {err}"));
            }
        }
    });
}

pub(super) fn render_banners(state: WorkspaceState) -> View {
    let mut nodes: Vec<View> = Vec::new();
    if let Some(err) = state.error_banner.0.get() {
        nodes.push(view! {
            <div class="ember-banner ember-banner-error" role="alert">
                <span>{err}</span>
                <button
                    type="button"
                    class="ember-banner-close"
                    on:click=move |_| state.clear_error()
                >
                    "Dismiss"
                </button>
            </div>
        });
    }
    if let Some(msg) = state.notice_banner.0.get() {
        nodes.push(view! {
            <div class="ember-banner ember-banner-notice" role="status">
                <span>{msg}</span>
                <button
                    type="button"
                    class="ember-banner-close"
                    on:click=move |_| state.notice_banner.1.set(None)
                >
                    "Dismiss"
                </button>
            </div>
        });
    }
    View::Fragment(nodes)
}

pub(super) fn render_authenticated_layout(state: WorkspaceState) -> View {
    view! {
        <div class="ember-workspace">
            {render_nav(state)}
            <main class="ember-main">
                {reactive_slot("div", "ember-tab-content", move || {
                    match state.active_tab.0.get() {
                        Tab::Threads => render_threads_tab(state),
                        Tab::Tasks => render_tasks_tab(state),
                        Tab::Agents => render_agents_tab(state),
                        Tab::Memories => render_memories_tab(state),
                    }
                })}
            </main>
        </div>
    }
}

fn render_nav(state: WorkspaceState) -> View {
    let nav_btn = move |tab: Tab, label: &'static str, badge_fn: fn(WorkspaceState) -> usize| {
        let cls = move || {
            if state.active_tab.0.get() == tab {
                "ember-nav-item ember-nav-active"
            } else {
                "ember-nav-item"
            }
        };
        let badge_text = move || {
            let count = badge_fn(state);
            if count > 0 {
                count.to_string()
            } else {
                String::new()
            }
        };
        let has_badge = move || badge_fn(state) > 0;
        view! {
            <button
                type="button"
                class=cls
                on:click=move |_| state.active_tab.1.set(tab)
            >
                <span class="ember-nav-label">{label}</span>
                <span class="ember-nav-badge" hidden=move || !has_badge()>{badge_text}</span>
            </button>
        }
    };

    view! {
        <nav class="ember-nav" aria-label="Workspace navigation">
            {nav_btn(Tab::Threads, "Threads", unread_threads_count)}
            {nav_btn(Tab::Tasks, "Tasks", pending_approvals_count)}
            {nav_btn(Tab::Agents, "Agents", |_| 0)}
            {nav_btn(Tab::Memories, "Memories", |_| 0)}
        </nav>
    }
}

fn unread_threads_count(state: WorkspaceState) -> usize {
    let uid = state
        .auth_user
        .0
        .with(|u| u.as_ref().map(|x| x.uid.clone()));
    let Some(uid) = uid else {
        return 0;
    };
    state
        .threads
        .0
        .with(|list| count_unread_threads(list, &uid))
}

fn pending_approvals_count(state: WorkspaceState) -> usize {
    state.tasks.0.with(|list| count_pending_approvals(list))
}

/// Counts threads marked unread for `uid`.
pub fn count_unread_threads(threads: &[Thread], uid: &str) -> usize {
    threads
        .iter()
        .filter(|t| t.unread_by.get(uid).copied().unwrap_or(false))
        .count()
}

/// Counts tasks currently waiting for human approval.
pub fn count_pending_approvals(tasks: &[Task]) -> usize {
    tasks
        .iter()
        .filter(|t| t.status == TaskStatus::WaitingApproval)
        .count()
}

/// Push, account and sign-out controls (desktop row and phone menu).
#[cfg_attr(not(test), expect(dead_code))]
fn render_header_actions(_state: WorkspaceState) -> View {
    View::Empty
}

/// Spinner shown until the Firebase configuration is loaded.
#[cfg_attr(not(test), expect(dead_code))]
pub(super) fn render_loading() -> View {
    View::Empty
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::AuthUser;
    use chrono::Utc;
    use std::collections::BTreeMap;

    use super::super::test_support::sample_task;

    #[test]
    fn counters_compute_unread_and_pending_approvals() {
        let now = Utc::now();
        let mut unread_by = BTreeMap::new();
        unread_by.insert("uid-a".into(), true);
        let t1 = Thread {
            id: "t1".into(),
            title: "Alpha".into(),
            participants: vec![],
            active_agent_id: None,
            status: ember_domain::ThreadStatus::Open,
            last_message_at: None,
            last_message_preview: None,
            unread_by,
            created_by: "uid-a".into(),
            created_at: now,
            updated_at: now,
        };
        assert_eq!(count_unread_threads(&[t1], "uid-a"), 1);

        let tasks = vec![
            sample_task(TaskStatus::WaitingApproval),
            sample_task(TaskStatus::Running),
            sample_task(TaskStatus::WaitingApproval),
        ];
        assert_eq!(count_pending_approvals(&tasks), 2);
    }

    fn signed_in() -> WorkspaceState {
        let state = WorkspaceState::new();
        state.auth_user.1.set(Some(AuthUser {
            uid: "uid-a".into(),
            email: "owner@example.test".into(),
            display_name: "Sample Owner".into(),
            is_demo: false,
        }));
        state
    }

    fn html(view: View) -> String {
        weave::render(view).html
    }

    #[test]
    fn header_offers_push_user_and_sign_out_on_desktop_and_phone() {
        let out = html(render_header_actions(signed_in()));
        assert!(out.contains("ember-actions-wide"), "{out}");
        assert!(out.contains("ember-actions-phone"), "{out}");
        assert!(out.contains("aria-label=\"Account and settings\""), "{out}");
        assert!(out.contains("<surface-menu"), "{out}");
        for text in [
            "Enable Push",
            "Sample Owner",
            "owner@example.test",
            "Sign Out",
        ] {
            assert_eq!(out.matches(text).count(), 2, "{text}: {out}");
        }
    }

    #[test]
    fn header_shows_when_push_is_active() {
        let state = signed_in();
        state.push_enabled.1.set(true);
        let out = html(render_header_actions(state));
        assert_eq!(out.matches("Push Active").count(), 2, "{out}");
        assert!(!out.contains("Enable Push"), "{out}");
    }

    #[test]
    fn header_is_empty_when_signed_out() {
        assert_eq!(html(render_header_actions(WorkspaceState::new())), "");
    }

    #[test]
    fn nav_marks_the_current_screen_and_labels_counts() {
        let state = signed_in();
        state.active_tab.1.set(Tab::Tasks);
        state
            .tasks
            .1
            .set(vec![sample_task(TaskStatus::WaitingApproval)]);
        let out = html(render_nav(state));
        assert_eq!(out.matches("aria-current=\"page\"").count(), 1, "{out}");
        assert!(out.contains("aria-label=\"1 need attention\""), "{out}");
        assert_eq!(out.matches("<svg").count(), 4, "{out}");
    }

    #[test]
    fn banners_use_surface_banners_with_roles_and_dismiss() {
        let state = WorkspaceState::new();
        state.set_error("Failed to load tasks: request timed out.");
        state.set_notice("Memory saved.");
        let out = html(render_banners(state));
        assert_eq!(out.matches("class=\"sm-banner ").count(), 2, "{out}");
        assert!(out.contains("role=\"alert\""), "{out}");
        assert!(out.contains("role=\"status\""), "{out}");
        assert_eq!(out.matches("Dismiss").count(), 2, "{out}");
    }

    #[test]
    fn loading_shows_a_labelled_progress_indicator() {
        let out = html(render_loading());
        assert!(out.contains("role=\"progressbar\""), "{out}");
        assert!(out.contains("Connecting to Ember Hub..."), "{out}");
    }
}
