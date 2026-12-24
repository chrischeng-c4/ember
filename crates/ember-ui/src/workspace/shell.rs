//! Workspace frame: header, banners and navigation around the four screens.

use ember_domain::{DevicePlatform, RegisterDeviceRequest, Task, TaskStatus, Thread};
use weave::{View, el, memo, view};
use weave_surface::{
    BannerOptions, BannerSeverity, ButtonAction, ButtonAppearance, ButtonOptions,
    IconButtonOptions, MaterialSymbol, MenuOptions, MenuPlacement, ProgressIndicatorOptions,
    WeaveHandler, banner, button, circular_progress,
    html::{MenuItem, MenuItemAction},
    icon_button, menu,
};

use super::agents::render_agents_tab;
use super::icons::{self, logo, outline};
use super::manage::{open_manage, render_manage};
use super::memories::render_memories_tab;
use super::project_dialogs::render_project_dialog;
use super::projects::{has_entry, has_switcher, render_switcher, shows};
use super::state::{Access, Hold, Tab, WorkspaceState};
use super::tasks::render_tasks_tab;
use super::threads::render_threads_tab;
use crate::bridge::{self, AuthUser};
use crate::reactive::reactive_slot;

/// The "Projects" item of both account menus. A macro, because the type of a menu
/// item names the host of Surface.
macro_rules! projects_item {
    ($state:expr) => {
        MenuItem::new(
            "Projects",
            MenuItemAction::Command(WeaveHandler::new(move |_| open_manage($state))),
        )
        .leading_icon(MaterialSymbol::Folder)
    };
}

pub(super) fn render_header(app_name: String, state: WorkspaceState) -> View {
    let badge_text = move || match state.config.0.get() {
        Some(cfg) if cfg.auth_emulator_url.is_some() => "Emulator".to_owned(),
        Some(cfg) if !cfg.firebase_project_id.is_empty() => "Firebase Live".to_owned(),
        Some(_) => "Local Mode".to_owned(),
        None => "Connecting".to_owned(),
    };

    // Drawn again only when it comes or goes, so an open list stays open.
    let switcher = memo(move || has_switcher(state));

    view! {
        <header class="ember-header">
            <div class="ember-brand">
                {logo()}
                <span class="ember-brand-name">{app_name}</span>
                <span class="ember-badge">{badge_text}</span>
                {reactive_slot("div", "ember-project-slot", move || {
                    if switcher.get() && state.access.0.get() == Access::Allowed {
                        weave::untrack(|| render_switcher(state))
                    } else {
                        View::Empty
                    }
                })}
            </div>
            {{
                // Only a change of the entry draws the actions again, so a list
                // that is read again does not close the menu.
                let entry = memo(move || has_entry(state));
                reactive_slot("div", "ember-header-actions", move || {
                    entry.get();
                    render_header_actions(state)
                })
            }}
        </header>
    }
}

/// Push, account and sign-out controls (desktop row and phone menu).
fn render_header_actions(state: WorkspaceState) -> View {
    let Some(user) = state.auth_user.0.get() else {
        return View::Empty;
    };
    if state.access.0.get() != Access::Allowed {
        return View::Empty;
    }
    let push_label = if state.push_enabled.0.get() {
        "Push Active"
    } else {
        "Enable Push"
    };
    let (name, email) = account_lines(&user);
    let entry = weave::untrack(|| has_entry(state));
    let name_title = email.is_none().then(|| name.clone());
    let pill_email = email.clone().map_or(View::Empty, |email| {
        let title = email.clone();
        view! { <span class="ember-user-email" title=title>{email}</span> }
    });
    let pill_name = match name_title {
        Some(title) => {
            view! { <span class="ember-user-name" title=title>{name.clone()}</span> }
        }
        None => view! { <span class="ember-user-name">{name.clone()}</span> },
    };

    let push = button(
        ButtonOptions::new(
            "ember-push",
            push_label,
            ButtonAction::Command(WeaveHandler::new(move |_| trigger_enable_push(state))),
        )
        .appearance(ButtonAppearance::Tonal)
        .leading_icon(MaterialSymbol::Notifications),
    );
    let out = button(
        ButtonOptions::new(
            "ember-sign-out",
            "Sign Out",
            ButtonAction::Command(WeaveHandler::new(move |_| sign_out(state))),
        )
        .appearance(ButtonAppearance::Text)
        .leading_icon(MaterialSymbol::Logout),
    );
    let trigger = icon_button(IconButtonOptions::new(
        "ember-account-button",
        "Account and settings",
        MaterialSymbol::MoreVert,
        ButtonAction::Command(WeaveHandler::noop()),
    ));
    let account = trigger.and_then(|trigger| {
        // The account lines are disabled items, so keyboard focus skips them.
        let mut options = MenuOptions::new("ember-account", trigger)
            .label("Account")
            .placement(MenuPlacement::BottomEnd);
        for line in std::iter::once(&name).chain(email.as_ref()) {
            options = options.item(
                MenuItem::new(line, MenuItemAction::Command(WeaveHandler::noop())).disabled(true),
            );
        }
        if entry {
            options = options.divider().item(projects_item!(state));
        }
        menu(
            options
                .divider()
                .item(
                    MenuItem::new(
                        push_label,
                        MenuItemAction::Command(WeaveHandler::new(move |_| {
                            trigger_enable_push(state);
                        })),
                    )
                    .leading_icon(MaterialSymbol::Notifications),
                )
                .item(
                    MenuItem::new(
                        "Sign Out",
                        MenuItemAction::Command(WeaveHandler::new(move |_| sign_out(state))),
                    )
                    .leading_icon(MaterialSymbol::Logout),
                ),
        )
    });

    // With a way into Manage projects, the name opens a menu (section 5.7).
    let pill = if entry {
        let trigger = el("button")
            .attr("type", "button")
            .attr("id", "ember-account-wide-button")
            .attr("class", "ember-user-pill ember-user-pill-button")
            .attr("aria-label", format!("Account: {name}"))
            .attr("aria-haspopup", "menu")
            .child(view! { <span class="ember-user-lines">{pill_name}{pill_email}</span> })
            .child(outline(icons::CHEVRON));
        let mut options = MenuOptions::new("ember-account-wide", trigger.into())
            .label("Account")
            .placement(MenuPlacement::BottomEnd);
        for line in std::iter::once(&name).chain(email.as_ref()) {
            options = options.item(
                MenuItem::new(line, MenuItemAction::Command(WeaveHandler::noop())).disabled(true),
            );
        }
        menu(options.divider().item(projects_item!(state))).unwrap_or(View::Empty)
    } else {
        view! { <div class="ember-user-pill">{pill_name}{pill_email}</div> }
    };

    view! {
        <div class="ember-actions-wide">
            {push}
            {pill}
            {out}
        </div>
        <div class="ember-actions-phone">{account}</div>
    }
}

/// The name, and the email when it says something the name does not.
fn account_lines(user: &AuthUser) -> (String, Option<String>) {
    let name = user.display_name.trim();
    let email = user.email.trim();
    if email.is_empty() {
        (user.label().to_owned(), None)
    } else if name.is_empty() || name.eq_ignore_ascii_case(email) {
        (email.to_owned(), None)
    } else {
        (name.to_owned(), Some(email.to_owned()))
    }
}

pub(super) fn sign_out(state: WorkspaceState) {
    bridge::spawn_local(async move {
        if let Err(err) = bridge::sign_out().await {
            state.set_error(format!("Sign out failed: {err}"));
        } else {
            state.auth_user.1.set(None);
            state.set_notice("Signed out.");
        }
    });
}

fn trigger_enable_push(state: WorkspaceState) {
    state.clear_error();
    let session = state.session.0.get_untracked();
    bridge::spawn_local(async move {
        let same = move || session == state.session.0.get_untracked();
        match bridge::enable_push().await {
            Ok(fcm_token) if same() => {
                let req = RegisterDeviceRequest {
                    fcm_token,
                    platform: DevicePlatform::WebPwa,
                    user_agent: bridge::user_agent(),
                };
                match bridge::api_post::<_, serde_json::Value>("/api/v1/devices", &req).await {
                    _ if !same() => {}
                    Ok(device) => {
                        if let Some(id) = device["id"].as_str() {
                            bridge::push_registered(id);
                        }
                        state.push_enabled.1.set(true);
                        state.set_notice("Push notifications enabled for this device.");
                    }
                    Err(err) => {
                        state.set_error(format!("Device registration failed: {err}"));
                    }
                }
            }
            Err(err) if same() => {
                state.set_error(format!("Push notifications unavailable: {err}"));
            }
            _ => {}
        }
    });
}

#[cfg(test)]
pub(super) fn render_banners(state: WorkspaceState) -> View {
    banners(state, "ember")
}

/// The place for messages outside a conversation.
pub(super) fn render_banner_place(state: WorkspaceState) -> View {
    place(state, "ember-banners", "ember")
}

/// Errors and success messages have a place of their own each, on the page
/// before any message. An error is an alert, which screen readers read by
/// itself; a success message needs a region that they already watch.
fn place(state: WorkspaceState, class: &'static str, prefix: &'static str) -> View {
    let errors = reactive_slot("div", "ember-banner-errors", move || {
        error_message(state, prefix)
    });
    let notices = reactive_slot("div", "ember-banner-notices", move || {
        notice_message(state, prefix)
    });
    el("div")
        .attr("class", class)
        .child(errors)
        .child(live(notices))
        .into()
}

fn live(place: View) -> View {
    match place {
        View::Element(element) => element.attr("aria-live", "polite").into(),
        other => other,
    }
}

/// The same messages between the conversation and its composer, where phones
/// show them. The styles show one of the two places.
pub(super) fn render_inline_banners(state: WorkspaceState) -> View {
    place(state, "ember-banners ember-banners-inline", "ember-inline")
}

#[cfg(test)]
fn banners(state: WorkspaceState, prefix: &str) -> View {
    View::Fragment(vec![
        error_message(state, prefix),
        notice_message(state, prefix),
    ])
}

fn error_message(state: WorkspaceState, prefix: &str) -> View {
    let Some(err) = state.error_banner.0.get() else {
        return View::Empty;
    };
    dismissible(
        state,
        &format!("{prefix}-error"),
        &err,
        BannerSeverity::Error,
        move || state.clear_error(),
    )
    .unwrap_or(View::Empty)
}

fn notice_message(state: WorkspaceState, prefix: &str) -> View {
    let Some(msg) = state.notice_banner.0.get() else {
        return View::Empty;
    };
    dismissible(
        state,
        &format!("{prefix}-notice"),
        &msg,
        BannerSeverity::Success,
        move || state.clear_notice(),
    )
    .map_or(View::Empty, |banner| held_open(state, banner))
}

/// Keeps the success message while the pointer or the focus is on it.
fn held_open(state: WorkspaceState, banner: View) -> View {
    let hold = move |what, on| move |_| state.hold_notice(what, on);
    el("div")
        .attr("class", "ember-banner-hold")
        .on("pointerenter", hold(Hold::Pointer, true))
        .on("pointerleave", hold(Hold::Pointer, false))
        .on("focusin", hold(Hold::Focus, true))
        .on("focusout", hold(Hold::Focus, false))
        .child(banner)
        .into()
}

/// Closes a message from its Dismiss button.
fn dismiss(state: WorkspaceState, button_id: &str, close: impl Fn()) {
    let had_focus = bridge::focused_id().is_some_and(|id| id == button_id);
    close();
    if !had_focus {
        return;
    }
    // The button is gone with its message: hand the focus to what is next.
    let in_conversation = state.active_tab.0.get_untracked() == Tab::Threads
        // A phone may show the list although a thread is picked.
        && bridge::is_shown(super::threads::COMPOSER_ID);
    if state.access.0.get_untracked() != Access::Allowed {
        bridge::focus(super::access::TITLE_ID);
    } else if in_conversation {
        bridge::focus(super::threads::COMPOSER_ID);
    } else {
        bridge::focus("ember-screen-title");
    }
}

fn dismissible(
    state: WorkspaceState,
    id: &str,
    message: &str,
    severity: BannerSeverity,
    on_dismiss: impl Fn() + Copy + 'static,
) -> Option<View> {
    let role = if severity == BannerSeverity::Error {
        "alert"
    } else {
        "status"
    };
    let button_id = format!("{id}-dismiss");
    let pressed = button_id.clone();
    let dismiss = button(
        ButtonOptions::new(
            &button_id,
            "Dismiss",
            ButtonAction::Command(WeaveHandler::new(move |_| {
                dismiss(state, &pressed, on_dismiss);
            })),
        )
        .appearance(ButtonAppearance::Text),
    )?;
    // A pointer press leaves the focus where it is, so a phone keyboard does
    // not open or close.
    let dismiss: View = el("span")
        .attr("class", "ember-banner-dismiss")
        .on("mousedown", |ev| ev.prevent_default())
        .child(dismiss)
        .into();
    banner(
        BannerOptions::new(id, message)
            .severity(severity)
            .role(role)
            .action(dismiss),
    )
}

pub(super) fn render_authenticated_layout(state: WorkspaceState) -> View {
    view! {
        <div class="ember-workspace">
            {render_nav(state)}
            <main class="ember-main">
                {reactive_slot("div", "ember-tab-content", move || {
                    if state.managing.0.get() {
                        return render_manage(state);
                    }
                    match state.active_tab.0.get() {
                        Tab::Threads => render_threads_tab(state),
                        Tab::Tasks => render_tasks_tab(state),
                        Tab::Agents => render_agents_tab(state),
                        Tab::Memories => render_memories_tab(state),
                    }
                })}
            </main>
            {reactive_slot("div", "ember-project-dialog-slot", move || {
                render_project_dialog(state)
            })}
        </div>
    }
}

fn render_nav(state: WorkspaceState) -> View {
    let nav_btn = move |tab: Tab,
                        label: &'static str,
                        icon: &'static str,
                        badge_fn: fn(WorkspaceState) -> usize| {
        let current = move || {
            if !state.managing.0.get() && state.active_tab.0.get() == tab {
                "page"
            } else {
                "false"
            }
        };
        let badge_text = move || match badge_fn(state) {
            0 => String::new(),
            count => count.to_string(),
        };
        let badge_label = move || format!("{} need attention", badge_fn(state));
        view! {
            <button
                type="button"
                class="ember-nav-item"
                aria-current=current
                on:click=move |_| state.show_tab(tab)
            >
                <span class="ember-nav-indicator">
                    {outline(icon)}
                    <span
                        class="ember-nav-badge"
                        role="img"
                        aria-label=badge_label
                        hidden=move || badge_fn(state) == 0
                    >{badge_text}</span>
                </span>
                <span class="ember-nav-label">{label}</span>
            </button>
        }
    };

    view! {
        <nav class="ember-nav" aria-label="Workspace navigation">
            {nav_btn(Tab::Threads, "Threads", icons::THREADS, unread_threads_count)}
            {nav_btn(Tab::Tasks, "Tasks", icons::TASKS, pending_approvals_count)}
            {nav_btn(Tab::Agents, "Agents", icons::AGENTS, |_| 0)}
            {nav_btn(Tab::Memories, "Memories", icons::MEMORIES, |_| 0)}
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
    let mut threads = state.threads.0.get();
    threads.retain(|t| shows(state, &t.project_id));
    count_unread_threads(&threads, &uid)
}

fn pending_approvals_count(state: WorkspaceState) -> usize {
    let mut tasks = state.tasks.0.get();
    tasks.retain(|t| shows(state, &t.project_id));
    count_pending_approvals(&tasks)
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

/// Spinner shown until the Firebase configuration is loaded.
pub(super) fn render_loading() -> View {
    let spinner = circular_progress(ProgressIndicatorOptions::circular(
        "ember-connecting",
        "Connecting to Ember Hub",
    ));
    view! {
        <div class="ember-loading-card">
            {spinner}
            <p>"Connecting to Ember Hub..."</p>
        </div>
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn header_offers_nothing_until_access_is_allowed() {
        use super::super::state::Access;
        for access in [
            Access::Checking,
            Access::Denied,
            Access::Failed { rejected: false },
        ] {
            let state = signed_in();
            state.access.1.set(access);
            assert_eq!(html(render_header_actions(state)), "", "{access:?}");
        }
    }

    use super::*;
    use crate::bridge::AuthUser;
    use chrono::Utc;
    use std::collections::BTreeMap;

    use super::super::test_support::sample_task;

    #[test]
    fn dismiss_with_the_focus_in_a_conversation_moves_it_to_the_composer() {
        let state = signed_in();
        state.selected_thread_id.1.set(Some("t1".into()));
        state.set_error("Sample error");
        bridge::test_dom::set_focused("ember-inline-error-dismiss");
        dismiss(state, "ember-inline-error-dismiss", || state.clear_error());
        assert_eq!(state.error_banner.0.get(), None);
        assert_eq!(bridge::focused_id().as_deref(), Some("ember-composer"));
    }

    #[test]
    fn dismiss_with_the_focus_elsewhere_moves_it_to_the_screen_title() {
        let state = signed_in();
        state.active_tab.1.set(Tab::Agents);
        state.selected_thread_id.1.set(Some("t1".into()));
        state.set_notice("Sample message");
        bridge::test_dom::set_focused("ember-notice-dismiss");
        dismiss(state, "ember-notice-dismiss", || state.clear_notice());
        assert_eq!(bridge::focused_id().as_deref(), Some("ember-screen-title"));
    }

    /// A pointer press leaves the focus where it was, so nothing moves it.
    #[test]
    fn dismiss_without_the_focus_leaves_it_alone() {
        let state = signed_in();
        state.selected_thread_id.1.set(Some("t1".into()));
        state.set_error("Sample error");
        bridge::test_dom::set_focused("ember-attach");
        dismiss(state, "ember-inline-error-dismiss", || state.clear_error());
        assert_eq!(bridge::focused_id().as_deref(), Some("ember-attach"));
    }

    /// A phone shows the list although a thread is already picked.
    #[test]
    fn dismiss_on_a_list_with_a_picked_thread_moves_the_focus_to_the_title() {
        let state = signed_in();
        state.selected_thread_id.1.set(Some("t1".into()));
        state.set_error("Sample error");
        bridge::test_dom::set_hidden("ember-composer");
        bridge::test_dom::set_focused("ember-error-dismiss");
        dismiss(state, "ember-error-dismiss", || state.clear_error());
        assert_eq!(bridge::focused_id().as_deref(), Some("ember-screen-title"));
    }

    /// `role="alert"` is a live region by itself: nothing around it may be one.
    #[test]
    fn errors_are_in_no_second_live_region() {
        let shown = html(render_banner_place(signed_in()));
        let start = shown.split('>').next().unwrap_or_default();
        assert!(!start.contains("aria-live"), "{shown}");
        assert!(
            shown.contains(r#"<div class="ember-banner-errors"></div>"#),
            "{shown}"
        );
        assert!(
            shown.contains(r#"<div class="ember-banner-notices" aria-live="polite"></div>"#),
            "{shown}"
        );
    }

    #[test]
    fn message_places_are_live_regions_before_any_message() {
        let state = signed_in();
        for view in [render_banner_place(state), render_inline_banners(state)] {
            let shown = html(view);
            assert!(shown.contains(r#"aria-live="polite""#), "{shown}");
        }
    }

    #[test]
    fn counters_compute_unread_and_pending_approvals() {
        let now = Utc::now();
        let mut unread_by = BTreeMap::new();
        unread_by.insert("uid-a".into(), true);
        let t1 = Thread {
            id: "t1".into(),
            project_id: "default".into(),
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
        state.access.1.set(super::super::state::Access::Allowed);
        state.auth_user.1.set(Some(AuthUser {
            uid: "uid-a".into(),
            email: "owner@example.test".into(),
            display_name: "Sample Owner".into(),
            is_demo: false,
            token_sign_in: None,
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
            let shown = out.replace(&format!("title=\"{text}\""), "");
            assert_eq!(shown.matches(text).count(), 2, "{text}: {out}");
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

    fn header_for(email: &str, display_name: &str) -> String {
        let state = signed_in();
        state.auth_user.1.update(|user| {
            let user = user.as_mut().unwrap();
            user.email = email.into();
            user.display_name = display_name.into();
        });
        html(render_header_actions(state))
    }

    #[test]
    fn an_email_without_another_name_appears_once_per_layout() {
        let long = "a.very.long.address.for.the.header@subdomain.example.test";
        for (email, name) in [
            ("sam@example.test", ""),
            ("sam@example.test", "sam@example.test"),
            ("sam@example.test", " Sam@Example.test "),
            (long, ""),
        ] {
            let out = header_for(email, name);
            // Desktop: the text and its title. Phone: one menu item.
            let title = format!("title=\"{email}\"");
            assert_eq!(out.matches(&title).count(), 1, "{name:?}: {out}");
            let shown = out.replace(&title, "");
            assert_eq!(
                shown.to_lowercase().matches(email).count(),
                2,
                "{name:?}: {out}"
            );
            assert!(!out.contains("ember-user-email"), "{out}");
        }
    }

    #[test]
    fn a_name_and_an_email_take_two_lines() {
        let out = header_for("sam@example.test", "Sam Doe");
        assert_eq!(out.matches("Sam Doe").count(), 2, "{out}");
        assert!(out.contains("ember-user-email"), "{out}");
    }
}
