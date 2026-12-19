//! Responsive mobile-first PWA workspace UI for Ember Hub.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ember_domain::{
    AgentProfile, AgentStatus, ClientConfig, CreateAgentRequest, CreateAgentResponse,
    CreateThreadRequest, DecideApprovalRequest, DevicePlatform, DispatchTaskOptions, MemoryEntry,
    MemoryScope, Message, MessageRole, PostMessageRequest, PutMemoryRequest, RegisterDeviceRequest,
    RotateKeyResponse, Task, TaskStatus, Thread, clamp_max_steps,
};
use weave::{ReadSignal, View, WriteSignal, el, signal, view};

use crate::bridge::{self, AuthUser, encode_uri_component};
use crate::reactive::reactive_slot;

/// Primary navigation tabs in the Ember workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Threads,
    Tasks,
    Agents,
    Memories,
}

/// Filter pills for the Tasks & Approvals view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskFilter {
    All,
    NeedsApproval,
    Queued,
    Running,
    Done,
}

impl TaskFilter {
    /// Returns `true` if `task` matches this filter pill.
    pub fn matches(self, task: &Task) -> bool {
        match self {
            Self::All => true,
            Self::NeedsApproval => task.status == TaskStatus::WaitingApproval,
            Self::Queued => task.status == TaskStatus::Queued,
            Self::Running => task.status == TaskStatus::Running,
            Self::Done => task.status.is_terminal(),
        }
    }
}

/// Scope filter for the Memories view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryScopeFilter {
    All,
    Shared,
}

/// Issued one-time API key displayed in the Agents banner until dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IssuedKeyBanner {
    agent_name: String,
    api_key: String,
}

type SignalPair<T> = (ReadSignal<T>, WriteSignal<T>);

/// Copyable bundle of reactive signals backing the Ember workspace.
#[derive(Clone, Copy)]
struct WorkspaceState {
    config: SignalPair<Option<ClientConfig>>,
    auth_user: SignalPair<Option<AuthUser>>,
    auth_ready: SignalPair<bool>,
    active_tab: SignalPair<Tab>,
    error_banner: SignalPair<Option<String>>,
    notice_banner: SignalPair<Option<String>>,
    push_enabled: SignalPair<bool>,

    // Auth gate manual/dev fallback inputs.
    manual_token: SignalPair<String>,
    manual_name: SignalPair<String>,

    // Threads & messages.
    threads: SignalPair<Vec<Thread>>,
    selected_thread_id: SignalPair<Option<String>>,
    messages: SignalPair<Vec<Message>>,
    new_thread_title: SignalPair<String>,
    new_thread_nonce: SignalPair<u64>,
    composer_text: SignalPair<String>,
    composer_nonce: SignalPair<u64>,
    dispatch_as_task: SignalPair<bool>,
    dispatch_max_steps: SignalPair<String>,
    dispatch_agent_id: SignalPair<String>,

    // Tasks & approvals.
    tasks: SignalPair<Vec<Task>>,
    task_filter: SignalPair<TaskFilter>,
    approval_comments: SignalPair<BTreeMap<String, String>>,

    // Agents.
    agents: SignalPair<Vec<AgentProfile>>,
    new_agent_name: SignalPair<String>,
    new_agent_desc: SignalPair<String>,
    new_agent_caps: SignalPair<String>,
    new_agent_nonce: SignalPair<u64>,
    issued_key: SignalPair<Option<IssuedKeyBanner>>,

    // Memories.
    memories: SignalPair<Vec<MemoryEntry>>,
    memory_query: SignalPair<String>,
    memory_scope: SignalPair<MemoryScopeFilter>,
    new_mem_title: SignalPair<String>,
    new_mem_summary: SignalPair<String>,
    new_mem_tags: SignalPair<String>,
    new_mem_nonce: SignalPair<u64>,
}

impl WorkspaceState {
    fn new() -> Self {
        Self {
            config: signal(None),
            auth_user: signal(None),
            auth_ready: signal(false),
            active_tab: signal(Tab::Threads),
            error_banner: signal(None),
            notice_banner: signal(None),
            push_enabled: signal(false),

            manual_token: signal(String::new()),
            manual_name: signal("Local Owner".to_owned()),

            threads: signal(Vec::new()),
            selected_thread_id: signal(None),
            messages: signal(Vec::new()),
            new_thread_title: signal(String::new()),
            new_thread_nonce: signal(0),
            composer_text: signal(String::new()),
            composer_nonce: signal(0),
            dispatch_as_task: signal(false),
            dispatch_max_steps: signal("15".to_owned()),
            dispatch_agent_id: signal(String::new()),

            tasks: signal(Vec::new()),
            task_filter: signal(TaskFilter::All),
            approval_comments: signal(BTreeMap::new()),

            agents: signal(Vec::new()),
            new_agent_name: signal(String::new()),
            new_agent_desc: signal(String::new()),
            new_agent_caps: signal(String::new()),
            new_agent_nonce: signal(0),
            issued_key: signal(None),

            memories: signal(Vec::new()),
            memory_query: signal(String::new()),
            memory_scope: signal(MemoryScopeFilter::All),
            new_mem_title: signal(String::new()),
            new_mem_summary: signal(String::new()),
            new_mem_tags: signal(String::new()),
            new_mem_nonce: signal(0),
        }
    }

    fn set_error(self, message: impl Into<String>) {
        self.error_banner.1.set(Some(message.into()));
    }

    fn clear_error(self) {
        self.error_banner.1.set(None);
    }

    fn set_notice(self, message: impl Into<String>) {
        self.notice_banner.1.set(Some(message.into()));
    }
}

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
        .child(reactive_slot("div", "ember-banners", move || {
            render_banners(state)
        }))
        .child(reactive_slot("div", "ember-body", move || {
            if !state.auth_ready.0.get() {
                return view! {
                    <div class="ember-loading-card">
                        <div class="ember-spinner"></div>
                        <p>"Connecting to Ember Hub..."</p>
                    </div>
                };
            }
            if state.auth_user.0.get().is_none() {
                render_auth_gate(state)
            } else {
                render_authenticated_layout(state)
            }
        }));

    shell.into()
}

fn bootstrap_workspace(state: WorkspaceState) {
    // Deep links from push notification clicks (`/?thread=...&task=...`).
    if let Some(task_id) = bridge::query_param("task")
        && !task_id.is_empty()
    {
        state.active_tab.1.set(Tab::Tasks);
    }
    if let Some(thread_id) = bridge::query_param("thread")
        && !thread_id.is_empty()
    {
        state.selected_thread_id.1.set(Some(thread_id));
        state.active_tab.1.set(Tab::Threads);
    }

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

        bridge::on_auth_change(move |user| {
            let signed_in = user.is_some();
            state.auth_user.1.set(user);
            if signed_in {
                state.clear_error();
                refresh_all(state);
                setup_collection_subscriptions(state);
            } else {
                state.threads.1.set(Vec::new());
                state.messages.1.set(Vec::new());
                state.tasks.1.set(Vec::new());
                state.agents.1.set(Vec::new());
                state.memories.1.set(Vec::new());
            }
        });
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
            let signed_in = state.auth_user.0.get().is_some();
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

fn setup_collection_subscriptions(state: WorkspaceState) {
    #[cfg(target_arch = "wasm32")]
    {
        // Keep handles alive for the workspace lifetime.
        let s1 = bridge::subscribe_collection("threads", move || load_threads(state));
        let s2 = bridge::subscribe_collection("tasks", move || load_tasks(state));
        let s3 = bridge::subscribe_collection("agents", move || load_agents(state));
        let s4 = bridge::subscribe_collection("memories", move || load_memories(state));
        std::mem::forget((s1, s2, s3, s4));
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = state;
}

fn refresh_all(state: WorkspaceState) {
    load_threads(state);
    load_tasks(state);
    load_agents(state);
    load_memories(state);
    if let Some(tid) = state.selected_thread_id.0.get_untracked() {
        load_messages(state, tid);
    }
}

fn load_threads(state: WorkspaceState) {
    bridge::spawn_local(async move {
        match bridge::api_get::<Vec<Thread>>("/api/v1/threads").await {
            Ok(list) => {
                let current_sel = state.selected_thread_id.0.get_untracked();
                if current_sel.is_none()
                    && let Some(first) = list.first()
                {
                    let first_id = first.id.clone();
                    state.selected_thread_id.1.set(Some(first_id.clone()));
                    load_messages(state, first_id);
                }
                state.threads.1.set(list);
            }
            Err(err) => state.set_error(format!("Failed to load threads: {err}")),
        }
    });
}

fn load_messages(state: WorkspaceState, thread_id: String) {
    bridge::spawn_local(async move {
        let path = format!("/api/v1/threads/{thread_id}/messages");
        match bridge::api_get::<Vec<Message>>(&path).await {
            Ok(list) => state.messages.1.set(list),
            Err(err) => state.set_error(format!("Failed to load messages: {err}")),
        }
    });
}

fn mark_thread_read(state: WorkspaceState, thread_id: String) {
    bridge::spawn_local(async move {
        let path = format!("/api/v1/threads/{thread_id}/read");
        if bridge::api_post_empty(&path).await.is_ok() {
            load_threads(state);
        }
    });
}

fn load_tasks(state: WorkspaceState) {
    bridge::spawn_local(async move {
        match bridge::api_get::<Vec<Task>>("/api/v1/tasks").await {
            Ok(list) => state.tasks.1.set(list),
            Err(err) => state.set_error(format!("Failed to load tasks: {err}")),
        }
    });
}

fn load_agents(state: WorkspaceState) {
    bridge::spawn_local(async move {
        match bridge::api_get::<Vec<AgentProfile>>("/api/v1/agents").await {
            Ok(list) => state.agents.1.set(list),
            Err(err) => state.set_error(format!("Failed to load agents: {err}")),
        }
    });
}

fn load_memories(state: WorkspaceState) {
    let query = state.memory_query.0.get_untracked();
    let scope = state.memory_scope.0.get_untracked();
    bridge::spawn_local(async move {
        let path = build_memories_url(&query, scope);
        match bridge::api_get::<Vec<MemoryEntry>>(&path).await {
            Ok(list) => state.memories.1.set(list),
            Err(err) => state.set_error(format!("Failed to load memories: {err}")),
        }
    });
}

fn build_memories_url(query: &str, scope: MemoryScopeFilter) -> String {
    let mut params = Vec::new();
    if scope == MemoryScopeFilter::Shared {
        params.push("scope=shared".to_owned());
    }
    let trimmed = query.trim();
    if !trimmed.is_empty() {
        params.push(format!("q={}", encode_uri_component(trimmed)));
    }
    if params.is_empty() {
        "/api/v1/memories".to_owned()
    } else {
        format!("/api/v1/memories?{}", params.join("&"))
    }
}

fn render_header(app_name: String, state: WorkspaceState) -> View {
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

fn render_banners(state: WorkspaceState) -> View {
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

fn render_auth_gate(state: WorkspaceState) -> View {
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

fn render_authenticated_layout(state: WorkspaceState) -> View {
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

fn render_threads_tab(state: WorkspaceState) -> View {
    view! {
        <div class="ember-threads-layout">
            <aside class="ember-thread-sidebar">
                <div class="ember-panel-header">
                    <h2>"Threads"</h2>
                    <button
                        type="button"
                        class="ember-btn ember-btn-ghost ember-btn-sm"
                        on:click=move |_| load_threads(state)
                    >
                        "Refresh"
                    </button>
                </div>

                {reactive_slot("div", "ember-new-thread-wrap", move || {
                    let _nonce = state.new_thread_nonce.0.get();
                    view! {
                        <div class="ember-new-thread-form">
                            <input
                                type="text"
                                class="ember-input"
                                placeholder="New thread title..."
                                on:input=move |ev| {
                                    if let Some(v) = ev.target_value() {
                                        state.new_thread_title.1.set(v);
                                    }
                                }
                            />
                            <button
                                type="button"
                                class="ember-btn ember-btn-primary ember-btn-sm"
                                on:click=move |_| create_thread(state)
                            >
                                "New"
                            </button>
                        </div>
                    }
                })}

                {reactive_slot("div", "ember-thread-list", move || {
                    render_thread_list(state)
                })}
            </aside>

            <section class="ember-thread-stage">
                {reactive_slot("div", "ember-thread-stage-inner", move || {
                    render_active_thread(state)
                })}
            </section>
        </div>
    }
}

fn create_thread(state: WorkspaceState) {
    let title = state.new_thread_title.0.get_untracked().trim().to_owned();
    if title.is_empty() {
        state.set_error("Thread title cannot be empty.");
        return;
    }
    state.clear_error();
    bridge::spawn_local(async move {
        let req = CreateThreadRequest {
            title,
            participants: Vec::new(),
            active_agent_id: None,
        };
        match bridge::api_post::<_, Thread>("/api/v1/threads", &req).await {
            Ok(thread) => {
                let tid = thread.id.clone();
                state.new_thread_title.1.set(String::new());
                state.new_thread_nonce.1.update(|n| *n += 1);
                state.selected_thread_id.1.set(Some(tid.clone()));
                load_threads(state);
                load_messages(state, tid);
            }
            Err(err) => state.set_error(format!("Create thread failed: {err}")),
        }
    });
}

fn render_thread_list(state: WorkspaceState) -> View {
    let threads = state.threads.0.get();
    let selected = state.selected_thread_id.0.get();
    let uid = state
        .auth_user
        .0
        .with(|u| u.as_ref().map(|x| x.uid.clone()))
        .unwrap_or_default();

    if threads.is_empty() {
        return view! {
            <div class="ember-empty-state">
                <p>"No threads yet. Create one to start collaborating with agents."</p>
            </div>
        };
    }

    let items: Vec<View> = threads
        .into_iter()
        .map(|thread| {
            let is_selected = selected.as_deref() == Some(thread.id.as_str());
            let is_unread = thread.unread_by.get(&uid).copied().unwrap_or(false);
            let cls = if is_selected {
                "ember-thread-item ember-thread-selected"
            } else {
                "ember-thread-item"
            };
            let tid = thread.id.clone();
            let title = thread.title.clone();
            let preview = thread
                .last_message_preview
                .clone()
                .unwrap_or_else(|| "No messages yet".to_owned());
            let time_str = format_timestamp(thread.last_message_at.unwrap_or(thread.updated_at));

            view! {
                <button
                    type="button"
                    class=cls
                    on:click=move |_| {
                        let id = tid.clone();
                        state.selected_thread_id.1.set(Some(id.clone()));
                        load_messages(state, id.clone());
                        mark_thread_read(state, id);
                    }
                >
                    <div class="ember-thread-item-top">
                        <span class="ember-thread-title">{title}</span>
                        {if is_unread {
                            view! { <span class="ember-unread-dot" aria-label="Unread"></span> }
                        } else {
                            View::Empty
                        }}
                    </div>
                    <p class="ember-thread-preview">{preview}</p>
                    <span class="ember-timestamp">{time_str}</span>
                </button>
            }
        })
        .collect();

    View::Fragment(items)
}

fn render_active_thread(state: WorkspaceState) -> View {
    let Some(thread_id) = state.selected_thread_id.0.get() else {
        return view! {
            <div class="ember-empty-stage">
                <h3>"Select a thread"</h3>
                <p class="ember-muted">"Choose an existing thread or create a new one from the sidebar."</p>
            </div>
        };
    };

    let thread_title = state
        .threads
        .0
        .with(|list| {
            list.iter()
                .find(|t| t.id == thread_id)
                .map(|t| t.title.clone())
        })
        .unwrap_or_else(|| thread_id.clone());

    let refresh_tid = thread_id.clone();
    let send_tid = thread_id.clone();

    view! {
        <div class="ember-stage-header">
            <div>
                <h2>{thread_title}</h2>
                <span class="ember-mono ember-muted">{thread_id.clone()}</span>
            </div>
            <button
                type="button"
                class="ember-btn ember-btn-ghost ember-btn-sm"
                on:click=move |_| load_messages(state, refresh_tid.clone())
            >
                "Reload Messages"
            </button>
        </div>

        {reactive_slot("div", "ember-message-stream", move || {
            render_message_stream(state)
        })}

        <div class="ember-composer-box">
            {reactive_slot("div", "ember-mention-chips", move || {
                render_agent_mention_chips(state)
            })}

            {reactive_slot("div", "ember-composer-input-wrap", move || {
                let _nonce = state.composer_nonce.0.get();
                let current_val = state.composer_text.0.get_untracked();
                view! {
                    <textarea
                        class="ember-textarea"
                        rows="3"
                        placeholder="Write a message... Use @agent-slug to mention an agent."
                        on:input=move |ev| {
                            if let Some(v) = ev.target_value() {
                                state.composer_text.1.set(v);
                            }
                        }
                    >{current_val}</textarea>
                }
            })}

            <div class="ember-composer-controls">
                <div class="ember-dispatch-controls">
                    <label class="ember-checkbox-label">
                        <input
                            type="checkbox"
                            checked=state.dispatch_as_task.0
                            on:change=move |_| {
                                state.dispatch_as_task.1.update(|v| *v = !*v);
                            }
                        />
                        <span>"Dispatch as Task"</span>
                    </label>

                    {reactive_slot("div", "ember-dispatch-options", move || {
                        if !state.dispatch_as_task.0.get() {
                            return View::Empty;
                        }
                        let active_agents: Vec<AgentProfile> = state
                            .agents
                            .0
                            .get()
                            .into_iter()
                            .filter(|a| a.status == AgentStatus::Active)
                            .collect();
                        let current_steps = state.dispatch_max_steps.0.get_untracked();

                        let mut agent_options = vec![view! {
                            <option value="">"Any available agent"</option>
                        }];
                        for agent in active_agents {
                            let val = agent.id.clone();
                            let label = format!("@{} ({})", agent.slug, agent.name);
                            agent_options.push(view! {
                                <option value=val>{label}</option>
                            });
                        }

                        view! {
                            <label class="ember-inline-field">
                                <span>"Max steps"</span>
                                <input
                                    type="number"
                                    min="1"
                                    max="100"
                                    class="ember-input ember-input-xs"
                                    value=current_steps
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.dispatch_max_steps.1.set(v);
                                        }
                                    }
                                />
                            </label>
                            <select
                                class="ember-select"
                                on:change=move |ev| {
                                    if let Some(v) = ev.target_value() {
                                        state.dispatch_agent_id.1.set(v);
                                    }
                                }
                            >
                                {agent_options}
                            </select>
                        }
                    })}
                </div>

                <button
                    type="button"
                    class="ember-btn ember-btn-primary"
                    on:click=move |_| send_message(state, send_tid.clone())
                >
                    "Send"
                </button>
            </div>
        </div>
    }
}

fn render_agent_mention_chips(state: WorkspaceState) -> View {
    let active_agents: Vec<AgentProfile> = state
        .agents
        .0
        .get()
        .into_iter()
        .filter(|a| a.status == AgentStatus::Active)
        .collect();

    if active_agents.is_empty() {
        return View::Empty;
    }

    let chips: Vec<View> = active_agents
        .into_iter()
        .map(|agent| {
            let slug = agent.slug.clone();
            let chip_label = format!("@{slug}");
            view! {
                <button
                    type="button"
                    class="ember-chip"
                    on:click=move |_| {
                        let insert = format!("@{slug} ");
                        state.composer_text.1.update(|text| {
                            if !text.is_empty() && !text.ends_with(' ') && !text.ends_with('\n') {
                                text.push(' ');
                            }
                            text.push_str(&insert);
                        });
                        state.composer_nonce.1.update(|n| *n += 1);
                    }
                >
                    {chip_label}
                </button>
            }
        })
        .collect();

    view! {
        <span class="ember-chips-label">"Mention:"</span>
        {chips}
    }
}

/// A button, not a link: the download needs an `Authorization` header.
fn render_attachment_button(
    state: WorkspaceState,
    artifact_id: String,
    fallback_name: String,
    label: String,
) -> View {
    view! {
        <button
            type="button"
            class="ember-attachment-link"
            on:click=move |_| download_artifact(state, artifact_id.clone(), fallback_name.clone())
        >
            {label}
        </button>
    }
}

fn download_artifact(state: WorkspaceState, artifact_id: String, fallback_name: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/artifacts/{}", encode_uri_component(&artifact_id));
        if let Err(err) = bridge::api_download(&path, &fallback_name).await {
            state.set_error(format!("Download failed: {err}"));
        }
    });
}

fn render_message_stream(state: WorkspaceState) -> View {
    let messages = state.messages.0.get();
    if messages.is_empty() {
        return view! {
            <div class="ember-empty-state">
                <p>"No messages in this thread yet. Say hello or @mention an agent below."</p>
            </div>
        };
    }

    let items: Vec<View> = messages
        .into_iter()
        .map(|msg| {
            let (role_label, role_cls) = match msg.role {
                MessageRole::Human => ("Human", "ember-msg ember-msg-human"),
                MessageRole::Agent => ("Agent", "ember-msg ember-msg-agent"),
                MessageRole::System => ("System", "ember-msg ember-msg-system"),
            };
            let ts = format_timestamp(msg.created_at);

            let mention_pills: Vec<View> = msg
                .mentions
                .iter()
                .map(|m| {
                    let text = format!("@{m}");
                    view! { <span class="ember-pill ember-pill-mention">{text}</span> }
                })
                .collect();

            let task_badge = msg.task_id.as_ref().map(|tid| {
                let label = format!("Task {tid}");
                view! {
                    <button
                        type="button"
                        class="ember-pill ember-pill-task"
                        on:click=move |_| state.active_tab.1.set(Tab::Tasks)
                    >
                        {label}
                    </button>
                }
            });

            let attachments_view = if msg.attachments.is_empty() {
                View::Empty
            } else {
                let links: Vec<View> = msg
                    .attachments
                    .iter()
                    .map(|att| {
                        let label = format!("{} ({})", att.filename, format_bytes(att.size_bytes));
                        render_attachment_button(
                            state,
                            att.artifact_id.clone(),
                            att.filename.clone(),
                            label,
                        )
                    })
                    .collect();
                view! { <div class="ember-attachments">{links}</div> }
            };

            view! {
                <article class=role_cls>
                    <div class="ember-msg-meta">
                        <span class="ember-msg-author">{msg.author_name}</span>
                        <span class="ember-pill ember-pill-role">{role_label}</span>
                        {task_badge}
                        <span class="ember-timestamp">{ts}</span>
                    </div>
                    <div class="ember-msg-body">{msg.content}</div>
                    {if mention_pills.is_empty() {
                        View::Empty
                    } else {
                        view! { <div class="ember-msg-mentions">{mention_pills}</div> }
                    }}
                    {attachments_view}
                </article>
            }
        })
        .collect();

    View::Fragment(items)
}

fn send_message(state: WorkspaceState, thread_id: String) {
    let content = state.composer_text.0.get_untracked().trim().to_owned();
    if content.is_empty() {
        state.set_error("Message cannot be empty.");
        return;
    }

    let dispatch_task = if state.dispatch_as_task.0.get_untracked() {
        let parsed_steps = state
            .dispatch_max_steps
            .0
            .get_untracked()
            .trim()
            .parse::<u32>()
            .ok();
        let max_steps = Some(clamp_max_steps(parsed_steps));
        let assigned_raw = state.dispatch_agent_id.0.get_untracked();
        let assigned_agent_id = if assigned_raw.trim().is_empty() {
            None
        } else {
            Some(assigned_raw)
        };
        let title = content.lines().next().map(|l| {
            let trimmed = l.trim();
            if trimmed.len() > 80 {
                format!("{}...", &trimmed[..77])
            } else {
                trimmed.to_owned()
            }
        });
        Some(DispatchTaskOptions {
            title,
            assigned_agent_id,
            max_steps,
            idempotency_key: None,
        })
    } else {
        None
    };

    state.clear_error();
    let req = PostMessageRequest {
        content,
        attachments: Vec::new(),
        task_id: None,
        dispatch_task,
    };

    bridge::spawn_local(async move {
        let path = format!("/api/v1/threads/{thread_id}/messages");
        match bridge::api_post::<_, Message>(&path, &req).await {
            Ok(_) => {
                state.composer_text.1.set(String::new());
                state.composer_nonce.1.update(|n| *n += 1);
                load_messages(state, thread_id);
                load_threads(state);
                if req.dispatch_task.is_some() {
                    load_tasks(state);
                    state.set_notice("Message posted and task dispatched.");
                }
            }
            Err(err) => state.set_error(format!("Failed to send message: {err}")),
        }
    });
}

fn render_tasks_tab(state: WorkspaceState) -> View {
    let filter_pill = move |filter: TaskFilter, label: &'static str| {
        let cls = move || {
            if state.task_filter.0.get() == filter {
                "ember-filter-pill ember-filter-active"
            } else {
                "ember-filter-pill"
            }
        };
        view! {
            <button
                type="button"
                class=cls
                on:click=move |_| state.task_filter.1.set(filter)
            >
                {label}
            </button>
        }
    };

    view! {
        <section class="ember-section">
            <div class="ember-section-header">
                <div>
                    <h2>"Tasks & Approvals"</h2>
                    <p class="ember-muted">"Track durable agent tasks, leases, step budgets, and approval gates."</p>
                </div>
                <button
                    type="button"
                    class="ember-btn ember-btn-ghost ember-btn-sm"
                    on:click=move |_| load_tasks(state)
                >
                    "Refresh"
                </button>
            </div>

            <div class="ember-filter-bar">
                {filter_pill(TaskFilter::All, "All")}
                {filter_pill(TaskFilter::NeedsApproval, "Needs Approval")}
                {filter_pill(TaskFilter::Queued, "Queued")}
                {filter_pill(TaskFilter::Running, "Running")}
                {filter_pill(TaskFilter::Done, "Done")}
            </div>

            {reactive_slot("div", "ember-card-grid", move || {
                render_task_cards(state)
            })}
        </section>
    }
}

fn render_task_cards(state: WorkspaceState) -> View {
    let filter = state.task_filter.0.get();
    let tasks: Vec<Task> = state
        .tasks
        .0
        .get()
        .into_iter()
        .filter(|t| filter.matches(t))
        .collect();

    if tasks.is_empty() {
        return view! {
            <div class="ember-empty-state">
                <p>"No tasks match the selected filter."</p>
            </div>
        };
    }

    let cards: Vec<View> = tasks
        .into_iter()
        .map(|task| render_single_task_card(state, task))
        .collect();

    View::Fragment(cards)
}

fn render_single_task_card(state: WorkspaceState, task: Task) -> View {
    let is_waiting = task.status == TaskStatus::WaitingApproval;
    let card_cls = if is_waiting {
        "ember-card ember-card-approval"
    } else {
        "ember-card"
    };
    let (status_label, status_cls) = task_status_badge(task.status);
    let step_text = format!("Steps: {} / {}", task.step_count, task.max_steps);
    let lease_text = format_lease_status(&task);
    let task_id_cancel = task.id.clone();
    let can_cancel = !task.status.is_terminal();

    let approval_box = if is_waiting && let Some(req) = task.approval_request.as_ref() {
        let payload_view = req.payload.as_ref().map(|p| {
            let pretty = serde_json::to_string_pretty(p).unwrap_or_else(|_| p.to_string());
            view! {
                <pre class="ember-code-block">{pretty}</pre>
            }
        });
        let tid_input = task.id.clone();
        let tid_approve = task.id.clone();
        let tid_reject = task.id.clone();
        let existing_comment = state
            .approval_comments
            .0
            .with_untracked(|map| map.get(&task.id).cloned().unwrap_or_default());

        view! {
            <div class="ember-approval-box">
                <div class="ember-approval-header">
                    <span class="ember-pill ember-pill-warn">"Approval Required"</span>
                    <span class="ember-mono ember-pill">{req.action_type.clone()}</span>
                </div>
                <p class="ember-approval-summary">{req.summary.clone()}</p>
                {payload_view}
                <div class="ember-approval-actions">
                    <input
                        type="text"
                        class="ember-input"
                        placeholder="Optional decision comment..."
                        value=existing_comment
                        on:input=move |ev| {
                            if let Some(val) = ev.target_value() {
                                let id = tid_input.clone();
                                state.approval_comments.1.update(|map| {
                                    map.insert(id, val);
                                });
                            }
                        }
                    />
                    <div class="ember-btn-row">
                        <button
                            type="button"
                            class="ember-btn ember-btn-approve"
                            on:click=move |_| decide_approval(state, tid_approve.clone(), true)
                        >
                            "Approve"
                        </button>
                        <button
                            type="button"
                            class="ember-btn ember-btn-danger"
                            on:click=move |_| decide_approval(state, tid_reject.clone(), false)
                        >
                            "Reject"
                        </button>
                    </div>
                </div>
            </div>
        }
    } else {
        View::Empty
    };

    let result_view = task.result_summary.as_ref().map(|summary| {
        view! {
            <div class="ember-task-result">
                <strong>"Result: "</strong>
                <span>{summary.clone()}</span>
            </div>
        }
    });

    let error_view = task.error_msg.as_ref().map(|err| {
        view! {
            <div class="ember-task-error">
                <strong>"Error: "</strong>
                <span>{err.clone()}</span>
            </div>
        }
    });

    let artifacts_view = if task.artifact_ids.is_empty() {
        View::Empty
    } else {
        let links: Vec<View> = task
            .artifact_ids
            .iter()
            .map(|aid| {
                let label = format!("Artifact {aid}");
                render_attachment_button(state, aid.clone(), label.clone(), label)
            })
            .collect();
        view! { <div class="ember-attachments">{links}</div> }
    };

    let cancel_btn = if can_cancel {
        view! {
            <button
                type="button"
                class="ember-btn ember-btn-ghost ember-btn-sm"
                on:click=move |_| cancel_task(state, task_id_cancel.clone())
            >
                "Cancel Task"
            </button>
        }
    } else {
        View::Empty
    };

    view! {
        <article class=card_cls>
            <div class="ember-card-top">
                <div>
                    <h3 class="ember-card-title">{task.title}</h3>
                    <span class="ember-mono ember-muted">{task.id}</span>
                </div>
                <span class=status_cls>{status_label}</span>
            </div>

            {if task.description.is_empty() {
                View::Empty
            } else {
                view! { <p class="ember-card-desc">{task.description}</p> }
            }}

            <div class="ember-meta-row">
                <span class="ember-pill">{step_text}</span>
                <span class="ember-pill">{lease_text}</span>
            </div>

            {approval_box}
            {result_view}
            {error_view}
            {artifacts_view}

            <div class="ember-card-footer">
                <span class="ember-timestamp">{format_timestamp(task.updated_at)}</span>
                {cancel_btn}
            </div>
        </article>
    }
}

fn decide_approval(state: WorkspaceState, task_id: String, approved: bool) {
    let comment = state.approval_comments.0.with_untracked(|map| {
        map.get(&task_id)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    });
    state.clear_error();
    let req = DecideApprovalRequest { approved, comment };
    bridge::spawn_local(async move {
        let path = format!("/api/v1/tasks/{task_id}/decide");
        match bridge::api_post::<_, Task>(&path, &req).await {
            Ok(_) => {
                state.approval_comments.1.update(|map| {
                    map.remove(&task_id);
                });
                load_tasks(state);
                state.set_notice(if approved {
                    "Approval granted. Task resumed."
                } else {
                    "Approval rejected."
                });
            }
            Err(err) => state.set_error(format!("Approval decision failed: {err}")),
        }
    });
}

fn cancel_task(state: WorkspaceState, task_id: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/tasks/{task_id}/cancel");
        match bridge::api_post_no_body::<Task>(&path).await {
            Ok(_) => {
                load_tasks(state);
                state.set_notice("Task cancelled.");
            }
            Err(err) => state.set_error(format!("Failed to cancel task: {err}")),
        }
    });
}

fn render_agents_tab(state: WorkspaceState) -> View {
    view! {
        <section class="ember-section">
            <div class="ember-section-header">
                <div>
                    <h2>"Agents"</h2>
                    <p class="ember-muted">"Register autonomous agents, inspect polling health, and rotate or revoke API keys."</p>
                </div>
                <button
                    type="button"
                    class="ember-btn ember-btn-ghost ember-btn-sm"
                    on:click=move |_| load_agents(state)
                >
                    "Refresh"
                </button>
            </div>

            {reactive_slot("div", "ember-issued-key-slot", move || {
                match state.issued_key.0.get() {
                    Some(banner) => view! {
                        <div class="ember-secret-banner" role="alert">
                            <div class="ember-secret-header">
                                <strong>"One-Time API Key for " {banner.agent_name}</strong>
                                <button
                                    type="button"
                                    class="ember-banner-close"
                                    on:click=move |_| state.issued_key.1.set(None)
                                >
                                    "I Saved It (Dismiss)"
                                </button>
                            </div>
                            <p class="ember-muted">
                                "Copy this key now. For security, Ember only stores a hash and will never display this key again."
                            </p>
                            <code class="ember-secret-value">{banner.api_key}</code>
                        </div>
                    },
                    None => View::Empty,
                }
            })}

            {reactive_slot("div", "ember-create-agent-wrap", move || {
                let _nonce = state.new_agent_nonce.0.get();
                view! {
                    <div class="ember-card ember-form-card">
                        <h3>"Register New Agent"</h3>
                        <div class="ember-form-grid">
                            <label class="ember-field">
                                <span>"Agent Name"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="Research Bot"
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_agent_name.1.set(v);
                                        }
                                    }
                                />
                            </label>
                            <label class="ember-field">
                                <span>"Capabilities (comma-separated)"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="search, summarize, code"
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_agent_caps.1.set(v);
                                        }
                                    }
                                />
                            </label>
                            <label class="ember-field ember-field-wide">
                                <span>"Description"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="What this agent is responsible for..."
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_agent_desc.1.set(v);
                                        }
                                    }
                                />
                            </label>
                        </div>
                        <button
                            type="button"
                            class="ember-btn ember-btn-primary"
                            on:click=move |_| create_agent(state)
                        >
                            "Create Agent & Issue Key"
                        </button>
                    </div>
                }
            })}

            {reactive_slot("div", "ember-card-grid", move || {
                render_agent_cards(state)
            })}
        </section>
    }
}

fn create_agent(state: WorkspaceState) {
    let name = state.new_agent_name.0.get_untracked().trim().to_owned();
    if name.is_empty() {
        state.set_error("Agent name is required.");
        return;
    }
    let description = state.new_agent_desc.0.get_untracked().trim().to_owned();
    let capabilities = parse_csv_list(&state.new_agent_caps.0.get_untracked());
    state.clear_error();

    let req = CreateAgentRequest {
        name,
        description,
        capabilities,
    };

    bridge::spawn_local(async move {
        match bridge::api_post::<_, CreateAgentResponse>("/api/v1/agents", &req).await {
            Ok(resp) => {
                state.issued_key.1.set(Some(IssuedKeyBanner {
                    agent_name: resp.agent.name.clone(),
                    api_key: resp.api_key,
                }));
                state.new_agent_name.1.set(String::new());
                state.new_agent_desc.1.set(String::new());
                state.new_agent_caps.1.set(String::new());
                state.new_agent_nonce.1.update(|n| *n += 1);
                load_agents(state);
            }
            Err(err) => state.set_error(format!("Create agent failed: {err}")),
        }
    });
}

fn render_agent_cards(state: WorkspaceState) -> View {
    let agents = state.agents.0.get();
    if agents.is_empty() {
        return view! {
            <div class="ember-empty-state">
                <p>"No agents registered yet."</p>
            </div>
        };
    }

    let cards: Vec<View> = agents
        .into_iter()
        .map(|agent| {
            let (status_label, status_cls) = match agent.status {
                AgentStatus::Active => ("Active", "ember-pill ember-pill-ok"),
                AgentStatus::Revoked => ("Revoked", "ember-pill ember-pill-danger"),
            };
            let slug_text = format!("@{}", agent.slug);
            let prefix_text = format!("Key: {}...", agent.key_prefix);
            let polled_text = agent
                .last_polled_at
                .map(|ts| format!("Last polled: {}", format_timestamp(ts)))
                .unwrap_or_else(|| "Never polled".to_owned());

            let caps: Vec<View> = agent
                .capabilities
                .iter()
                .map(|c| view! { <span class="ember-pill">{c.clone()}</span> })
                .collect();

            let is_active = agent.status == AgentStatus::Active;
            let rotate_id = agent.id.clone();
            let revoke_id = agent.id.clone();

            view! {
                <article class="ember-card">
                    <div class="ember-card-top">
                        <div>
                            <h3 class="ember-card-title">{agent.name}</h3>
                            <span class="ember-mono ember-accent">{slug_text}</span>
                        </div>
                        <span class=status_cls>{status_label}</span>
                    </div>

                    {if agent.description.is_empty() {
                        View::Empty
                    } else {
                        view! { <p class="ember-card-desc">{agent.description}</p> }
                    }}

                    <div class="ember-meta-row">
                        <span class="ember-mono ember-pill">{prefix_text}</span>
                        <span class="ember-pill">{polled_text}</span>
                    </div>

                    {if caps.is_empty() {
                        View::Empty
                    } else {
                        view! { <div class="ember-meta-row">{caps}</div> }
                    }}

                    <div class="ember-card-footer">
                        <span class="ember-timestamp">{format_timestamp(agent.created_at)}</span>
                        {if is_active {
                            view! {
                                <div class="ember-btn-row">
                                    <button
                                        type="button"
                                        class="ember-btn ember-btn-secondary ember-btn-sm"
                                        on:click=move |_| rotate_agent_key(state, rotate_id.clone())
                                    >
                                        "Rotate Key"
                                    </button>
                                    <button
                                        type="button"
                                        class="ember-btn ember-btn-danger ember-btn-sm"
                                        on:click=move |_| revoke_agent(state, revoke_id.clone())
                                    >
                                        "Revoke"
                                    </button>
                                </div>
                            }
                        } else {
                            View::Empty
                        }}
                    </div>
                </article>
            }
        })
        .collect();

    View::Fragment(cards)
}

fn rotate_agent_key(state: WorkspaceState, agent_id: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/agents/{agent_id}/rotate-key");
        match bridge::api_post_no_body::<RotateKeyResponse>(&path).await {
            Ok(resp) => {
                state.issued_key.1.set(Some(IssuedKeyBanner {
                    agent_name: resp.agent.name,
                    api_key: resp.api_key,
                }));
                load_agents(state);
            }
            Err(err) => state.set_error(format!("Key rotation failed: {err}")),
        }
    });
}

fn revoke_agent(state: WorkspaceState, agent_id: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/agents/{agent_id}/revoke");
        match bridge::api_post_no_body::<AgentProfile>(&path).await {
            Ok(_) => {
                load_agents(state);
                state.set_notice("Agent revoked.");
            }
            Err(err) => state.set_error(format!("Agent revocation failed: {err}")),
        }
    });
}

fn render_memories_tab(state: WorkspaceState) -> View {
    let scope_btn = move |scope: MemoryScopeFilter, label: &'static str| {
        let cls = move || {
            if state.memory_scope.0.get() == scope {
                "ember-filter-pill ember-filter-active"
            } else {
                "ember-filter-pill"
            }
        };
        view! {
            <button
                type="button"
                class=cls
                on:click=move |_| {
                    state.memory_scope.1.set(scope);
                    load_memories(state);
                }
            >
                {label}
            </button>
        }
    };

    view! {
        <section class="ember-section">
            <div class="ember-section-header">
                <div>
                    <h2>"Memories"</h2>
                    <p class="ember-muted">"Shared long-term knowledge and context accessible to humans and agents."</p>
                </div>
            </div>

            <div class="ember-search-bar">
                <input
                    type="search"
                    class="ember-input"
                    placeholder="Search memories by keyword..."
                    on:input=move |ev| {
                        if let Some(v) = ev.target_value() {
                            state.memory_query.1.set(v);
                        }
                    }
                />
                <div class="ember-filter-bar">
                    {scope_btn(MemoryScopeFilter::All, "All")}
                    {scope_btn(MemoryScopeFilter::Shared, "Shared")}
                </div>
                <button
                    type="button"
                    class="ember-btn ember-btn-secondary ember-btn-sm"
                    on:click=move |_| load_memories(state)
                >
                    "Search"
                </button>
            </div>

            {reactive_slot("div", "ember-create-memory-wrap", move || {
                let _nonce = state.new_mem_nonce.0.get();
                view! {
                    <div class="ember-card ember-form-card">
                        <h3>"Add Shared Memory"</h3>
                        <div class="ember-form-grid">
                            <label class="ember-field">
                                <span>"Title"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="Deployment convention"
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_mem_title.1.set(v);
                                        }
                                    }
                                />
                            </label>
                            <label class="ember-field">
                                <span>"Tags (comma-separated)"</span>
                                <input
                                    type="text"
                                    class="ember-input"
                                    placeholder="ops, deploy, prod"
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_mem_tags.1.set(v);
                                        }
                                    }
                                />
                            </label>
                            <label class="ember-field ember-field-wide">
                                <span>"Summary"</span>
                                <textarea
                                    class="ember-textarea"
                                    rows="2"
                                    placeholder="Concise fact, decision, or runbook note..."
                                    on:input=move |ev| {
                                        if let Some(v) = ev.target_value() {
                                            state.new_mem_summary.1.set(v);
                                        }
                                    }
                                ></textarea>
                            </label>
                        </div>
                        <button
                            type="button"
                            class="ember-btn ember-btn-primary"
                            on:click=move |_| create_memory(state)
                        >
                            "Save Memory"
                        </button>
                    </div>
                }
            })}

            {reactive_slot("div", "ember-card-grid", move || {
                render_memory_cards(state)
            })}
        </section>
    }
}

fn create_memory(state: WorkspaceState) {
    let title = state.new_mem_title.0.get_untracked().trim().to_owned();
    let summary = state.new_mem_summary.0.get_untracked().trim().to_owned();
    if title.is_empty() || summary.is_empty() {
        state.set_error("Memory title and summary are required.");
        return;
    }
    let tags = parse_csv_list(&state.new_mem_tags.0.get_untracked());
    state.clear_error();

    let req = PutMemoryRequest {
        id: None,
        scope: MemoryScope::Shared,
        title,
        summary,
        tags,
        source_thread_id: state.selected_thread_id.0.get_untracked(),
        embedding: None,
    };

    bridge::spawn_local(async move {
        match bridge::api_post::<_, MemoryEntry>("/api/v1/memories", &req).await {
            Ok(_) => {
                state.new_mem_title.1.set(String::new());
                state.new_mem_summary.1.set(String::new());
                state.new_mem_tags.1.set(String::new());
                state.new_mem_nonce.1.update(|n| *n += 1);
                load_memories(state);
                state.set_notice("Memory saved.");
            }
            Err(err) => state.set_error(format!("Failed to save memory: {err}")),
        }
    });
}

fn render_memory_cards(state: WorkspaceState) -> View {
    let memories = state.memories.0.get();
    if memories.is_empty() {
        return view! {
            <div class="ember-empty-state">
                <p>"No memories found."</p>
            </div>
        };
    }

    let cards: Vec<View> = memories
        .into_iter()
        .map(|mem| {
            let scope_label = match &mem.scope {
                MemoryScope::Shared => "Shared".to_owned(),
                MemoryScope::Agent(id) => format!("Agent: {id}"),
            };
            let tags: Vec<View> = mem
                .tags
                .iter()
                .map(|t| view! { <span class="ember-pill">{format!("#{t}")}</span> })
                .collect();
            let delete_id = mem.id.clone();

            view! {
                <article class="ember-card">
                    <div class="ember-card-top">
                        <h3 class="ember-card-title">{mem.title}</h3>
                        <span class="ember-pill ember-pill-accent">{scope_label}</span>
                    </div>
                    <p class="ember-card-desc">{mem.summary}</p>
                    {if tags.is_empty() {
                        View::Empty
                    } else {
                        view! { <div class="ember-meta-row">{tags}</div> }
                    }}
                    <div class="ember-card-footer">
                        <span class="ember-timestamp">
                            {format!("{} · {}", mem.created_by, format_timestamp(mem.updated_at))}
                        </span>
                        <button
                            type="button"
                            class="ember-btn ember-btn-danger ember-btn-sm"
                            on:click=move |_| delete_memory(state, delete_id.clone())
                        >
                            "Delete"
                        </button>
                    </div>
                </article>
            }
        })
        .collect();

    View::Fragment(cards)
}

fn delete_memory(state: WorkspaceState, id: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/memories/{id}");
        match bridge::api_delete(&path).await {
            Ok(()) => {
                load_memories(state);
                state.set_notice("Memory deleted.");
            }
            Err(err) => state.set_error(format!("Failed to delete memory: {err}")),
        }
    });
}

/// Parses a comma-separated string into trimmed, non-empty items.
pub fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Formats a byte count into a human-readable size string.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

fn format_timestamp(ts: DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn task_status_badge(status: TaskStatus) -> (&'static str, &'static str) {
    match status {
        TaskStatus::Queued => ("Queued", "ember-pill ember-pill-neutral"),
        TaskStatus::Running => ("Running", "ember-pill ember-pill-accent"),
        TaskStatus::WaitingApproval => ("Needs Approval", "ember-pill ember-pill-warn"),
        TaskStatus::Completed => ("Completed", "ember-pill ember-pill-ok"),
        TaskStatus::Failed => ("Failed", "ember-pill ember-pill-danger"),
        TaskStatus::Cancelled => ("Cancelled", "ember-pill ember-pill-neutral"),
    }
}

fn format_lease_status(task: &Task) -> String {
    match (&task.claimed_by_agent_id, task.lease_expires_at) {
        (Some(agent), Some(exp)) => {
            format!("Leased by {agent} until {}", exp.format("%H:%M UTC"))
        }
        (Some(agent), None) => format!("Claimed by {agent}"),
        (None, _) => "Unclaimed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task(status: TaskStatus) -> Task {
        let now = Utc::now();
        Task {
            id: "task-1".into(),
            thread_id: "thread-1".into(),
            title: "Deploy release".into(),
            description: "Push image".into(),
            assigned_agent_id: None,
            idempotency_key: None,
            status,
            step_count: 2,
            max_steps: 15,
            checkpoint_state: None,
            approval_request: None,
            approval_decision: None,
            claimed_by_agent_id: None,
            lease_expires_at: None,
            result_summary: None,
            artifact_ids: Vec::new(),
            error_msg: None,
            created_by: "user-a".into(),
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn workspace_view_renders_shell_on_ssr() {
        let html = weave::render(workspace_view("Ember Hub".into())).html;
        assert!(html.contains("ember-shell"));
        assert!(html.contains("Ember Hub"));
        assert!(html.contains("ember-header"));
        assert!(html.contains("ember-body"));
    }

    #[test]
    fn task_filter_matches_expected_statuses() {
        let queued = sample_task(TaskStatus::Queued);
        let running = sample_task(TaskStatus::Running);
        let waiting = sample_task(TaskStatus::WaitingApproval);
        let done = sample_task(TaskStatus::Completed);
        let failed = sample_task(TaskStatus::Failed);

        assert!(TaskFilter::All.matches(&queued));
        assert!(TaskFilter::NeedsApproval.matches(&waiting));
        assert!(!TaskFilter::NeedsApproval.matches(&running));
        assert!(TaskFilter::Queued.matches(&queued));
        assert!(TaskFilter::Running.matches(&running));
        assert!(TaskFilter::Done.matches(&done));
        assert!(TaskFilter::Done.matches(&failed));
        assert!(!TaskFilter::Done.matches(&waiting));
    }

    #[test]
    fn helper_parsers_and_formatters_work() {
        assert_eq!(
            parse_csv_list(" search, , code , summarize "),
            vec!["search", "code", "summarize"]
        );
        assert!(parse_csv_list("  ,  ").is_empty());

        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(1024 * 1024 * 3), "3.0 MiB");

        assert_eq!(
            build_memories_url("", MemoryScopeFilter::All),
            "/api/v1/memories"
        );
        assert_eq!(
            build_memories_url("deploy plan", MemoryScopeFilter::Shared),
            "/api/v1/memories?scope=shared&q=deploy%20plan"
        );
    }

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

    fn assert_download_button(html: &str, label: &str) {
        assert!(html.contains(label), "{html}");
        assert!(
            html.contains("<button type=\"button\" class=\"ember-attachment-link\""),
            "{html}"
        );
        assert!(!html.contains("/api/v1/artifacts"), "{html}");
        assert!(!html.contains("<a "), "{html}");
    }

    #[test]
    fn message_attachments_are_download_buttons_not_links() {
        let state = WorkspaceState::new();
        state.messages.1.set(vec![Message {
            id: "m1".into(),
            thread_id: "thread-1".into(),
            role: MessageRole::Human,
            author_id: "user-a".into(),
            author_name: "Alice".into(),
            content: "see file".into(),
            mentions: Vec::new(),
            task_id: None,
            attachments: vec![ember_domain::AttachmentRef {
                artifact_id: "a1".into(),
                filename: "報告.txt".into(),
                content_type: "text/plain".into(),
                size_bytes: 512,
                gcs_uri: None,
            }],
            content_offloaded: false,
            created_at: Utc::now(),
        }]);
        let html = weave::render(render_message_stream(state)).html;
        assert_download_button(&html, "報告.txt (512 B)");
    }

    #[test]
    fn task_artifacts_are_download_buttons_not_links() {
        let mut task = sample_task(TaskStatus::Completed);
        task.artifact_ids = vec!["a1".into()];
        let view = render_single_task_card(WorkspaceState::new(), task);
        assert_download_button(&weave::render(view).html, "Artifact a1");
    }
}
