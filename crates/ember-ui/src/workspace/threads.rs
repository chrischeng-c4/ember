//! Threads screen: thread list, messages and composer.

use ember_domain::{
    AgentProfile, AgentStatus, CreateThreadRequest, DispatchTaskOptions, Message, MessageRole,
    PostMessageRequest, Thread, clamp_max_steps,
};
use weave::{View, view};

use super::shared::{format_bytes, format_timestamp, render_attachment_button};
use super::state::{Tab, WorkspaceState};
use super::tasks::load_tasks;
use crate::bridge;
use crate::reactive::reactive_slot;

pub(super) fn load_threads(state: WorkspaceState) {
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

pub(super) fn load_messages(state: WorkspaceState, thread_id: String) {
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

pub(super) fn render_threads_tab(state: WorkspaceState) -> View {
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

fn render_composer(_state: WorkspaceState) -> View {
    View::Empty
}

fn render_staged(_state: WorkspaceState) -> View {
    View::Empty
}

fn render_mention_list(_state: WorkspaceState) -> View {
    View::Empty
}

fn render_dispatch_options(_state: WorkspaceState) -> View {
    View::Empty
}

fn render_send_row(_state: WorkspaceState, _thread_id: String) -> View {
    View::Empty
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

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use ember_domain::{AttachmentRef, ThreadStatus};

    use super::super::composer::{Staged, UploadStatus};
    use super::super::test_support::assert_download_button;
    use super::*;
    use crate::bridge::AuthUser;

    fn html(view: View) -> String {
        weave::render(view).html
    }

    fn signed_in() -> WorkspaceState {
        let state = WorkspaceState::new();
        state.auth_user.1.set(Some(AuthUser {
            uid: "user-a".into(),
            email: "a@example.test".into(),
            display_name: "Alice".into(),
            is_demo: false,
        }));
        state
    }

    fn message(id: &str, role: MessageRole, author: &str, content: &str) -> Message {
        Message {
            id: id.into(),
            thread_id: "thread-1".into(),
            role,
            author_id: author.into(),
            author_name: author.into(),
            content: content.into(),
            mentions: Vec::new(),
            task_id: None,
            attachments: Vec::new(),
            content_offloaded: false,
            created_at: Utc::now(),
        }
    }

    fn show_messages(state: WorkspaceState, messages: Vec<Message>) {
        state.selected_thread_id.1.set(Some("thread-1".into()));
        state.messages_for.1.set(Some("thread-1".into()));
        state.messages.1.set(messages);
    }

    fn thread(id: &str, unread: bool) -> Thread {
        Thread {
            id: id.into(),
            title: format!("Title {id}"),
            participants: Vec::new(),
            active_agent_id: None,
            status: ThreadStatus::Open,
            last_message_at: None,
            last_message_preview: None,
            unread_by: [("user-a".to_owned(), unread)].into(),
            created_by: "user-a".into(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn agent(slug: &str, status: AgentStatus) -> AgentProfile {
        AgentProfile {
            id: format!("id-{slug}"),
            name: slug.into(),
            slug: slug.into(),
            description: String::new(),
            capabilities: Vec::new(),
            status,
            key_prefix: String::new(),
            last_polled_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revoked_at: None,
        }
    }

    fn staged(key: u64, name: &str, status: UploadStatus) -> Staged {
        Staged {
            key,
            name: name.into(),
            size_bytes: 2048,
            status,
        }
    }

    #[test]
    fn message_attachments_are_download_buttons_not_links() {
        let state = WorkspaceState::new();
        let mut msg = message("m1", MessageRole::Human, "user-a", "see file");
        msg.attachments = vec![AttachmentRef {
            artifact_id: "a1".into(),
            filename: "報告.txt".into(),
            content_type: "text/plain".into(),
            size_bytes: 512,
            gcs_uri: None,
        }];
        show_messages(state, vec![msg]);
        let out = html(render_message_stream(state));
        assert_download_button(&out, "報告.txt (512 B)");
    }

    #[test]
    fn message_text_stays_text_and_own_messages_are_marked() {
        let state = signed_in();
        show_messages(
            state,
            vec![
                message("m1", MessageRole::Human, "user-a", "<img src=x>"),
                message("m2", MessageRole::Agent, "bot", "done"),
                message("m3", MessageRole::System, "system", "Task dispatched."),
            ],
        );
        let out = html(render_message_stream(state));
        assert!(out.contains("&lt;img src=x&gt;"), "{out}");
        assert!(!out.contains("<img"), "{out}");
        assert_eq!(out.matches("ember-msg-mine").count(), 1, "{out}");
        assert!(out.contains("ember-msg-system"), "{out}");
    }

    #[test]
    fn lists_show_skeletons_until_they_are_loaded() {
        let state = signed_in();
        let list = html(render_thread_list(state));
        assert!(list.contains("ember-skeleton"), "{list}");
        assert!(!list.contains("No threads yet"), "{list}");
        state.threads_loaded.1.set(true);
        assert!(html(render_thread_list(state)).contains("No threads yet"));

        show_messages(state, vec![message("m1", MessageRole::Agent, "bot", "old")]);
        state.selected_thread_id.1.set(Some("thread-2".into()));
        let stream = html(render_message_stream(state));
        assert!(stream.contains("ember-skeleton"), "{stream}");
        assert!(!stream.contains("old"), "{stream}");
    }

    #[test]
    fn thread_rows_mark_the_selection_and_unread() {
        let state = signed_in();
        state.threads_loaded.1.set(true);
        state
            .threads
            .1
            .set(vec![thread("t1", false), thread("t2", true)]);
        state.selected_thread_id.1.set(Some("t1".into()));
        let out = html(render_thread_list(state));
        assert_eq!(out.matches("aria-current=\"true\"").count(), 1, "{out}");
        assert_eq!(out.matches("aria-label=\"Unread\"").count(), 1, "{out}");
        assert!(out.contains("id=\"ember-thread-t2\""), "{out}");
    }

    #[test]
    fn the_message_field_is_a_combobox_for_the_mention_list() {
        let out = html(render_composer(signed_in()));
        assert!(out.contains("role=\"combobox\""), "{out}");
        assert!(
            out.contains("aria-controls=\"ember-mention-list\""),
            "{out}"
        );
        assert!(out.contains("aria-autocomplete=\"list\""), "{out}");
        assert!(out.contains("for=\"ember-composer\""), "{out}");
    }

    #[test]
    fn mention_list_offers_active_agents_with_one_selected() {
        let state = signed_in();
        state.agents.1.set(vec![
            agent("alpha", AgentStatus::Active),
            agent("gone", AgentStatus::Revoked),
            agent("beta", AgentStatus::Active),
        ]);
        state.composer_text.1.set("@".into());
        state.composer_caret.1.set(1);
        state.mention_index.1.set(1);
        let out = html(render_mention_list(state));
        assert_eq!(out.matches("role=\"option\"").count(), 2, "{out}");
        assert_eq!(out.matches("aria-selected=\"true\"").count(), 1, "{out}");
        assert!(!out.contains("gone"), "{out}");

        state.mention_dismissed.1.set(Some(0));
        assert!(!html(render_mention_list(state)).contains("role=\"option\""));
    }

    #[test]
    fn staged_files_show_progress_failure_and_removal() {
        let state = signed_in();
        state.staged.1.set(vec![
            staged(1, "up.bin", UploadStatus::Uploading(60)),
            staged(2, "bad.bin", UploadStatus::Failed("network error".into())),
        ]);
        let out = html(render_staged(state));
        assert!(out.contains("role=\"progressbar\""), "{out}");
        assert!(
            out.contains("aria-label=\"Cancel upload of up.bin\""),
            "{out}"
        );
        assert!(out.contains("network error"), "{out}");
        assert!(out.contains("Retry"), "{out}");
        assert!(out.contains("aria-label=\"Remove bad.bin\""), "{out}");
        assert!(out.contains("2.0 KiB"), "{out}");
    }

    #[test]
    fn send_row_shows_progress_and_why_it_waits() {
        let state = signed_in();
        state
            .staged
            .1
            .set(vec![staged(1, "up.bin", UploadStatus::Uploading(1))]);
        let waiting = html(render_send_row(state, "t1".into()));
        assert!(
            waiting.contains("Waiting for the upload to finish."),
            "{waiting}"
        );
        assert!(waiting.contains("aria-disabled=\"true\""), "{waiting}");

        state.sending.1.set(true);
        let busy = html(render_send_row(state, "t1".into()));
        assert!(busy.contains("Sending"), "{busy}");
        assert!(busy.contains("Posting message..."), "{busy}");
    }

    #[test]
    fn dispatch_options_offer_assignee_and_steps() {
        let state = signed_in();
        state.agents.1.set(vec![
            agent("alpha", AgentStatus::Active),
            agent("gone", AgentStatus::Revoked),
        ]);
        assert_eq!(html(render_dispatch_options(state)), "");
        state.dispatch_as_task.1.set(true);
        let out = html(render_dispatch_options(state));
        assert!(out.contains("Assign to"), "{out}");
        assert!(out.contains("Max steps"), "{out}");
        assert!(out.contains("@alpha"), "{out}");
        assert!(!out.contains("@gone"), "{out}");
    }
}
