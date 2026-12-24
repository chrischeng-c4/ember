//! Responsive mobile-first PWA workspace UI for Ember Hub.
//!
//! One module per screen; `state` and `shared` hold what the screens have in common.

mod access;
mod agents;
mod auth;
mod composer;
mod confirm;
mod icons;
mod manage;
#[cfg(test)]
mod manage_tests;
mod memories;
mod project_dialogs;
mod projects;
#[cfg(test)]
mod projects_tests;
mod shared;
mod shell;
mod state;
mod tasks;
#[cfg(test)]
mod test_support;
mod threads;
mod time;

use weave::{View, el};

use crate::bridge;
use crate::reactive::reactive_slot;

pub use shared::{format_bytes, parse_csv_list};
pub use shell::{count_pending_approvals, count_unread_threads};
pub use state::{MemoryScopeFilter, Tab, TaskFilter};

use access::{check_access, focus_title, recheck, render_access};
#[cfg(target_arch = "wasm32")]
use agents::apply_presence;
use agents::{load_agents, reset_agents};
use auth::render_auth_gate;
use confirm::reset_confirm;
use memories::{load_memories, reset_memories};
use projects::{Link, load_projects, open_link, reset_projects, restore_choice};
use shell::{render_authenticated_layout, render_banner_place, render_header, render_loading};
use state::{Access, WorkspaceState};
use tasks::{load_tasks, reset_tasks};
use threads::{load_messages, load_threads};

/// Renders the root Ember Hub PWA workspace view.
///
/// Intended to be called from an `#[island]` component in the host application crate.
pub fn workspace_view(app_name: String) -> View {
    let state = WorkspaceState::new();

    // Bootstrap Firebase config, auth listener, URL deep links, and Firestore live listeners.
    let shell = el("div")
        .attr("class", "ember-shell")
        .on_mount(move |_| {
            bootstrap_workspace(state);
        })
        .child(render_header(app_name, state))
        .child(render_banner_place(state))
        .child(reactive_slot("div", "ember-body", move || {
            if !state.auth_ready.0.get() {
                return render_loading();
            }
            if state.auth_user.0.get().is_none() {
                render_auth_gate(state)
            } else if state.access.0.get() == Access::Allowed {
                render_authenticated_layout(state)
            } else {
                render_access(state)
            }
        }));

    shell.into()
}

fn bootstrap_workspace(state: WorkspaceState) {
    bridge::every_minute(time::refresh_times);
    bridge::on_resize(threads::fit_mentions);
    bridge::on_visibility(move |hidden| state.hold_notice(state::Hold::PageHidden, hidden));

    // Deep links from push notification clicks (`/?thread=...&task=...`).
    let project = bridge::query_param("project");
    let mut link = None;
    if let Some(task_id) = bridge::query_param("task")
        && !task_id.is_empty()
    {
        state.active_tab.1.set(Tab::Tasks);
        link = Some(Link::Task(task_id));
    }
    if let Some(thread_id) = bridge::query_param("thread")
        && !thread_id.is_empty()
    {
        state.selected_thread_id.1.set(Some(thread_id.clone()));
        state.conversation_open.1.set(true);
        state.active_tab.1.set(Tab::Threads);
        link = Some(Link::Thread(thread_id));
    }
    // The thread or task decides; alone, `?project=` opens that project.
    match link {
        Some(link) => {
            state.link_project.1.set(project);
            open_link(state, link);
        }
        None => {
            if let Some(project) = project {
                open_link(state, Link::Project(project));
            }
        }
    }

    bridge::on_not_allowlisted(move || recheck(state));

    bridge::spawn_local(async move {
        match bridge::init_firebase().await {
            Ok(cfg) => {
                state.config.1.set(Some(cfg));
            }
            Err(err) => {
                state.set_error(format!("Config initialization warning: {err}"));
            }
        }
        state.auth_ready.1.set(true);

        bridge::on_auth_change(move |user| apply_auth_user(state, user));
    });

    // Subscribe to active thread messages whenever the selected thread changes.
    #[cfg(target_arch = "wasm32")]
    {
        let active_sub: std::rc::Rc<std::cell::RefCell<bridge::SubscriptionHandle>> =
            std::rc::Rc::new(std::cell::RefCell::new(bridge::SubscriptionHandle::empty()));
        let cleanup_sub = active_sub.clone();
        weave::on_cleanup(move || {
            cleanup_sub.borrow_mut().unsubscribe();
        });
        weave::effect(move || {
            let thread_id = state.selected_thread_id.0.get();
            let signed_in =
                state.auth_user.0.get().is_some() && state.access.0.get() == Access::Allowed;
            active_sub.borrow_mut().unsubscribe();
            if signed_in && let Some(tid) = thread_id {
                let path = format!("threads/{tid}/messages");
                let tid_for_cb = tid.clone();
                let handle = bridge::subscribe_collection(&path, move || {
                    load_messages(state, tid_for_cb.clone());
                });
                *active_sub.borrow_mut() = handle;
            }
        });
    }
}

fn apply_auth_user(state: WorkspaceState, user: Option<bridge::AuthUser>) {
    let Some(user) = user else {
        state.auth_user.1.set(None);
        forget_user(state);
        return;
    };
    adopt_user(state, user);
    state.clear_error();
    // The workspace loads only after the server has let the account in.
    match state.access.0.get_untracked() {
        Access::Allowed => refresh_all(state),
        Access::Checking if !state.access_checking.0.get_untracked() => check_access(state),
        Access::Checking => {}
        // Already answered. This report has drawn the card again, without the focus.
        Access::Denied | Access::Failed { .. } => focus_title(),
    }
}

/// Makes `user` the signed-in user, keeping nothing of another account.
fn adopt_user(state: WorkspaceState, user: bridge::AuthUser) {
    let other = state
        .account
        .0
        .with_untracked(|uid| uid.as_ref().is_some_and(|uid| *uid != user.uid));
    if other {
        forget_user(state);
        state.clear_error();
        state.clear_notice();
    }
    if state.account.0.with_untracked(Option::is_none) {
        restore_choice(state, &user.uid);
    }
    state.account.1.set(Some(user.uid.clone()));
    state.auth_user.1.set(Some(user));
}

/// Forgets what belongs to the user who leaves.
fn forget_user(state: WorkspaceState) {
    stop_live();
    state.access.1.set(Access::Checking);
    state.access_checking.1.set(false);
    state.access_note.1.set(None);
    state.uid_copied.1.set(None);
    // Not on the report that comes before a session is restored.
    if state.account.0.with_untracked(Option::is_some) {
        state.account.1.set(None);
        threads::reset_composer(state);
        state.selected_thread_id.1.set(None);
        state.new_thread_title.1.set(String::new());
        state.dispatch_as_task.1.set(false);
        state.dispatch_max_steps.1.set("15".to_owned());
        state.dispatch_agent_id.1.set(String::new());
        state.push_enabled.1.set(false);
        state.pending_link.1.set(None);
        state.link_project.1.set(None);
    }
    reset_projects(state);
    state.threads.1.set(Vec::new());
    state.messages.1.set(Vec::new());
    state.tasks.1.set(Vec::new());
    reset_tasks(state);
    state.agents.1.set(Vec::new());
    reset_agents(state);
    state.memories.1.set(Vec::new());
    reset_memories(state);
    reset_confirm(state);
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    /// The live subscriptions of the signed-in account.
    static LIVE: std::cell::RefCell<Vec<bridge::SubscriptionHandle>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn start_live(state: WorkspaceState) {
    #[cfg(target_arch = "wasm32")]
    LIVE.set(vec![
        bridge::subscribe_collection("projects", move || load_projects(state)),
        bridge::subscribe_collection("threads", move || load_threads(state)),
        bridge::subscribe_collection("tasks", move || load_tasks(state)),
        bridge::subscribe_collection("agents", move || load_agents(state)),
        // Changes often: its documents are used as they come.
        bridge::subscribe_documents("agent_presence", move |changed| {
            apply_presence(state, changed);
        }),
        bridge::subscribe_collection("memories", move || load_memories(state)),
    ]);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = state;
}

/// Cancels the subscriptions, if there are any.
fn stop_live() {
    #[cfg(target_arch = "wasm32")]
    drop(LIVE.take());
}

fn refresh_all(state: WorkspaceState) {
    load_projects(state);
    load_threads(state);
    load_tasks(state);
    load_agents(state);
    load_memories(state);
    if let Some(tid) = state.selected_thread_id.0.get_untracked() {
        load_messages(state, tid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_view_renders_shell_on_ssr() {
        let html = weave::render(workspace_view("Ember Hub".into())).html;
        assert!(html.contains("ember-shell"));
        assert!(html.contains("Ember Hub"));
        assert!(html.contains("ember-header"));
        assert!(html.contains("ember-body"));
    }

    #[test]
    fn a_deep_link_stays_open_until_a_signed_in_user_signs_out() {
        let state = WorkspaceState::new();
        state.conversation_open.1.set(true);
        // The first report, before the saved session is restored.
        apply_auth_user(state, None);
        assert!(state.conversation_open.0.get_untracked());

        apply_auth_user(
            state,
            Some(bridge::AuthUser {
                uid: "user-a".into(),
                email: String::new(),
                display_name: String::new(),
                is_demo: false,
                token_sign_in: None,
            }),
        );
        state
            .composer_texts
            .1
            .update(|t| drop(t.insert("t1".into(), "draft".into())));
        apply_auth_user(state, None);
        assert!(!state.conversation_open.0.get_untracked());
        assert!(state.composer_texts.0.get_untracked().is_empty());
    }

    #[test]
    fn switching_accounts_without_signing_out_forgets_the_last_one() {
        let user = |uid: &str| bridge::AuthUser {
            uid: uid.into(),
            email: String::new(),
            display_name: String::new(),
            is_demo: false,
            token_sign_in: None,
        };
        for direct in [false, true] {
            let state = WorkspaceState::new();
            apply_auth_user(state, Some(user("a")));
            state.issued_key.1.set(Some(state::IssuedKeyBanner {
                agent_id: "a1".into(),
                agent_name: "Bot".into(),
                api_key: "emb_secret".into(),
            }));
            state.confirm.1.set(Some(state::Confirm {
                kind: state::ConfirmKind::Revoke,
                id: "a1".into(),
                name: "Bot".into(),
            }));
            state.confirm_pending.1.update(|p| {
                p.insert((state::ConfirmKind::Revoke, "a1".into()));
            });
            state.new_agent_name.1.set("draft".into());
            state.new_mem_title.1.set("draft".into());
            state
                .composer_texts
                .1
                .update(|t| drop(t.insert("t1".into(), "draft".into())));
            state.selected_thread_id.1.set(Some("t1".into()));
            state.set_notice("about a");
            let before = state.session.0.get_untracked();

            // The auth gate sets the user itself, before the listener reports.
            if direct {
                adopt_user(state, user("b"));
            }
            apply_auth_user(state, Some(user("b")));

            assert!(state.issued_key.0.get_untracked().is_none());
            assert!(state.confirm.0.get_untracked().is_none());
            assert!(state.confirm_pending.0.get_untracked().is_empty());
            assert!(state.new_agent_name.0.get_untracked().is_empty());
            assert!(state.new_mem_title.0.get_untracked().is_empty());
            assert!(state.composer_texts.0.get_untracked().is_empty());
            assert!(state.selected_thread_id.0.get_untracked().is_none());
            assert!(state.notice_banner.0.get_untracked().is_none());
            assert_ne!(state.session.0.get_untracked(), before);
        }
    }

    #[test]
    fn a_timer_of_the_last_account_does_not_close_the_new_ones_message() {
        use crate::bridge::test_clock::advance;
        let user = |uid: &str| bridge::AuthUser {
            uid: uid.into(),
            email: String::new(),
            display_name: String::new(),
            is_demo: false,
            token_sign_in: None,
        };
        let state = WorkspaceState::new();
        apply_auth_user(state, Some(user("a")));
        state.set_notice("about a");
        advance(5_000);
        apply_auth_user(state, None);
        apply_auth_user(state, Some(user("b")));
        state.set_notice("about b");
        advance(5_999);
        assert_eq!(
            state.notice_banner.0.get_untracked().as_deref(),
            Some("about b")
        );
        advance(1);
        assert!(state.notice_banner.0.get_untracked().is_none());
    }

    #[test]
    fn the_same_account_reported_again_keeps_its_drafts() {
        let user = || bridge::AuthUser {
            uid: "a".into(),
            email: String::new(),
            display_name: String::new(),
            is_demo: false,
            token_sign_in: None,
        };
        let state = WorkspaceState::new();
        apply_auth_user(state, Some(user()));
        state.new_agent_name.1.set("draft".into());
        apply_auth_user(state, Some(user()));
        assert_eq!(state.new_agent_name.0.get_untracked(), "draft");
    }
}
