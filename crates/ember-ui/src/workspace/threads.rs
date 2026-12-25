//! Threads screen: thread list, messages and composer.

use ember_domain::{
    AgentProfile, AgentStatus, AttachmentRef, CreateThreadRequest, DispatchTaskOptions, Message,
    MessageRole, PostMessageRequest, Thread, clamp_max_steps,
};
use weave::{View, memo, view};
use weave_surface::{
    ButtonAction, ButtonAppearance, ButtonOptions, CheckboxOptions, MaterialSymbol,
    ProgressIndicatorOptions, SelectOptions, TextFieldKind, TextFieldOptions, WeaveHandler, button,
    checkbox, circular_progress, linear_progress, select, text_field,
};

use super::composer::{
    self, MentionKey, MentionQuery, Staged, UploadStatus, attachments_of, byte_offset,
    mention_matches,
};
use super::icons::{self, outline};
use super::manage::archive_notice_action;
use super::projects::{
    NoProject, agents_here, chosen, chosen_name, is_archived, multi, name_of, project_field,
    project_for_new, project_tag, reconcile, resolve_link, shows, strangers, thread_project,
};
use super::shared::{format_bytes, render_attachment_button};
use super::shell::render_inline_banners;
use super::state::{Tab, WorkspaceState};
use super::tasks::{load_tasks, short_id};
use super::time::{full_time, time_view};
use crate::bridge;
use crate::reactive::reactive_slot;

pub(super) const COMPOSER_ID: &str = "ember-composer";
const FILE_INPUT_ID: &str = "ember-file-input";
pub(super) const BACK_ID: &str = "ember-back";
const MENTION_LIST_ID: &str = "ember-mention-list";

pub(super) fn load_threads(state: WorkspaceState) {
    let seq = begin_threads_load(state);
    bridge::spawn_local(async move {
        let reply = bridge::api_get::<Vec<Thread>>("/api/v1/threads").await;
        apply_threads(state, seq, reply);
    });
}

/// Number of a new load of the thread list.
pub(super) fn begin_threads_load(state: WorkspaceState) -> u64 {
    let seq = state.threads_requested.0.get_untracked() + 1;
    state.threads_requested.1.set(seq);
    seq
}

pub(super) fn apply_threads(
    state: WorkspaceState,
    seq: u64,
    reply: Result<Vec<Thread>, bridge::ApiError>,
) {
    // A slow reply must not undo a newer one.
    if seq <= state.threads_applied.0.get_untracked() {
        return;
    }
    state.threads_applied.1.set(seq);
    let loaded = reply.is_ok();
    match reply {
        Ok(list) => {
            state.threads.1.set(list);
            reconcile(state);
            if state.threads_failed.0.get_untracked() {
                state.threads_failed.1.set(false);
            }
        }
        Err(err) => {
            state.threads_failed.1.set(true);
            state.set_error(format!("Failed to load threads: {err}"));
        }
    }
    if !state.threads_loaded.0.get_untracked() {
        state.threads_loaded.1.set(true);
    }
    if loaded {
        resolve_link(state);
    }
}

pub(super) fn load_messages(state: WorkspaceState, thread_id: String) {
    let seq = begin_messages_load(state);
    bridge::spawn_local(async move {
        let path = format!("/api/v1/threads/{thread_id}/messages");
        let reply = bridge::api_get::<Vec<Message>>(&path).await;
        apply_messages(state, seq, thread_id, reply);
    });
}

/// Number of a new load of messages, of any thread.
pub(super) fn begin_messages_load(state: WorkspaceState) -> u64 {
    let seq = state.messages_requested.0.get_untracked() + 1;
    state.messages_requested.1.set(seq);
    seq
}

pub(super) fn apply_messages(
    state: WorkspaceState,
    seq: u64,
    thread_id: String,
    reply: Result<Vec<Message>, bridge::ApiError>,
) {
    // A slow reply must not replace the thread the user has moved to.
    if state.selected_thread_id.0.get_untracked().as_ref() != Some(&thread_id) {
        return;
    }
    // Nor an older one a newer one. After the check above, so that a reply for
    // another thread does not count.
    if seq <= state.messages_applied.0.get_untracked() {
        return;
    }
    state.messages_applied.1.set(seq);
    let shown = state.messages_for.0.get_untracked().as_ref() == Some(&thread_id);
    match reply {
        Ok(list) => {
            if state.messages_failed.0.get_untracked().is_some() {
                state.messages_failed.1.set(None);
            }
            state.messages.1.set(list);
        }
        Err(err) => {
            if !shown {
                state.messages.1.set(Vec::new());
            }
            state.messages_failed.1.set(Some(thread_id.clone()));
            state.set_error(format!("Failed to load messages: {err}"));
        }
    }
    if !shown {
        state.messages_for.1.set(Some(thread_id));
    }
}

fn mark_thread_read(state: WorkspaceState, thread_id: String) {
    let session = state.session.0.get_untracked();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/threads/{thread_id}/read");
        let reply = bridge::api_post_empty(&path).await;
        apply_marked_read(state, session, reply);
    });
}

/// The list says which threads are unread, so it is loaded again.
fn apply_marked_read(state: WorkspaceState, session: u64, reply: Result<(), bridge::ApiError>) {
    if session != state.session.0.get_untracked() {
        return;
    }
    if reply.is_ok() {
        load_threads(state);
    }
}

pub(super) fn select_thread(state: WorkspaceState, thread_id: String) {
    if state.selected_thread_id.0.get_untracked().as_ref() != Some(&thread_id) {
        // Where the caret was and what to dispatch belong to the thread being left.
        state.composer_caret.1.set(0);
        state.mention_index.1.set(0);
        state.mention_dismissed.1.set(None);
        state.dispatch_as_task.1.set(false);
        state.dispatch_max_steps.1.set("15".to_owned());
        state.dispatch_agent_id.1.set(String::new());
        state.linked_thread.1.set(None);
    }
    state.selected_thread_id.1.set(Some(thread_id));
}

fn selected_untracked(state: WorkspaceState) -> String {
    state
        .selected_thread_id
        .0
        .get_untracked()
        .unwrap_or_default()
}

/// Reads without subscribing: the composer must not be drawn again for each key.
fn draft_text(state: WorkspaceState, thread_id: &str) -> String {
    state
        .composer_texts
        .0
        .with_untracked(|texts| texts.get(thread_id).cloned())
        .unwrap_or_default()
}

pub(super) fn set_draft_text(state: WorkspaceState, thread_id: &str, text: String) {
    state.composer_texts.1.update(|texts| {
        if text.is_empty() {
            texts.remove(thread_id);
        } else {
            texts.insert(thread_id.to_owned(), text);
        }
    });
}

/// The files in one thread's draft.
fn staged_of(state: WorkspaceState, thread_id: &str) -> Vec<Staged> {
    let mut list = state.staged.0.get();
    list.retain(|s| s.thread_id == thread_id);
    list
}

fn set_sending(state: WorkspaceState, thread_id: &str, sending: bool) {
    state.sending.1.update(|threads| {
        if sending {
            threads.insert(thread_id.to_owned());
        } else {
            threads.remove(thread_id);
        }
    });
}

/// What a post that succeeded leaves of the draft.
fn apply_sent(state: WorkspaceState, thread_id: &str, raw: &str, sent_keys: &[u64]) {
    let current = draft_text(state, thread_id);
    let rest = composer::text_after_send(&current, raw);
    let end = rest.encode_utf16().count();
    if selected_untracked(state) == thread_id {
        bridge::set_textarea(COMPOSER_ID, &rest, end);
        state.composer_caret.1.set(end);
    }
    set_draft_text(state, thread_id, rest);
    for key in sent_keys {
        bridge::drop_file(*key);
    }
    state
        .staged
        .1
        .update(|list| list.retain(|s| !sent_keys.contains(&s.key)));
}

fn open_thread(state: WorkspaceState, thread_id: String) {
    select_thread(state, thread_id.clone());
    state.conversation_open.1.set(true);
    // Phones hide the list, so move the focus along; hidden on desktop.
    bridge::focus(BACK_ID);
    load_messages(state, thread_id.clone());
    mark_thread_read(state, thread_id);
}

fn close_conversation(state: WorkspaceState) {
    state.conversation_open.1.set(false);
    if let Some(tid) = state.selected_thread_id.0.get_untracked() {
        bridge::focus(&format!("ember-thread-{tid}"));
    }
}

/// Forgets the draft when the user signs out.
pub(super) fn reset_composer(state: WorkspaceState) {
    for item in state.staged.0.get_untracked() {
        bridge::drop_file(item.key);
    }
    state.staged.1.set(Vec::new());
    state.composer_texts.1.update(|texts| texts.clear());
    state.sending.1.update(|threads| threads.clear());
    state.conversation_open.1.set(false);
    state.messages_for.1.set(None);
    state.messages_failed.1.set(None);
    state.threads_failed.1.set(false);
    state.threads_loaded.1.set(false);
    state
        .threads_applied
        .1
        .set(state.threads_requested.0.get_untracked());
    state
        .messages_applied
        .1
        .set(state.messages_requested.0.get_untracked());
}

fn icon_only(
    id: &'static str,
    class: &'static str,
    label: &'static str,
    icon: &'static str,
    on_click: impl Fn() + 'static,
) -> View {
    view! {
        <button type="button" id=id class=class aria-label=label title=label on:click=move |_| on_click()>
            {outline(icon)}
        </button>
    }
}

pub(super) fn render_threads_tab(state: WorkspaceState) -> View {
    let layout = move || {
        if state.conversation_open.0.get() {
            "ember-threads-layout ember-conversation-open"
        } else {
            "ember-threads-layout"
        }
    };
    let title = state.new_thread_title;
    view! {
        <div class=layout>
            <aside class="ember-thread-sidebar" aria-label="Thread list">
                <div class="ember-panel-header">
                    <h2 id="ember-screen-title" tabindex="-1">"Threads"</h2>
                    {icon_only("ember-refresh", "ember-icon-btn", "Refresh threads", icons::REFRESH, move || {
                        state.threads_loaded.1.set(false);
                        load_threads(state);
                    })}
                </div>

                {reactive_slot("div", "ember-new-thread-wrap", move || {
                    bridge::keep_focus();
                    let _nonce = state.new_thread_nonce.0.get();
                    // With a chosen project the thread goes there, without a field.
                    let project = if multi(state) && chosen(state).is_none() {
                        let error = state.thread_project_error.0.get();
                        project_field(
                            state,
                            "ember-new-thread-project",
                            state.new_thread_project,
                            error.as_deref(),
                        )
                    } else {
                        View::Empty
                    };
                    let value = title.0.get_untracked();
                    let field = text_field(
                        TextFieldOptions::new("ember-new-thread", "title", "New thread")
                            .value(&value)
                            .placeholder("New thread title...")
                            .on_input(WeaveHandler::new(move |ev: weave::Event| {
                                if let Some(v) = ev.target_value() {
                                    title.1.set(v);
                                }
                            })),
                    );
                    let new = button(
                        ButtonOptions::new(
                            "ember-new-thread-button",
                            "New",
                            ButtonAction::Command(WeaveHandler::new(move |_| create_thread(state))),
                        )
                        .leading_icon(MaterialSymbol::Add),
                    );
                    view! { <div class="ember-new-thread-form">{field}{project}{new}</div> }
                })}

                {reactive_slot("div", "ember-thread-list", move || render_thread_list(state))}
            </aside>

            <section class="ember-thread-stage" aria-label="Conversation">
                {reactive_slot("div", "ember-thread-stage-inner", move || render_active_thread(state))}
            </section>
        </div>
    }
}

/// The request for a new thread. `None` if nothing is to be sent.
pub(super) fn new_thread_request(
    state: WorkspaceState,
    title: String,
) -> Option<CreateThreadRequest> {
    let picked = match chosen(state) {
        Some(_) => String::new(),
        None => state.new_thread_project.0.get_untracked(),
    };
    let project_id = match project_for_new(state, &picked) {
        Ok(project_id) => Some(project_id),
        Err(NoProject::NotChosen) => {
            state
                .thread_project_error
                .1
                .set(Some("Choose a project for this thread.".to_owned()));
            bridge::focus("ember-new-thread-project");
            return None;
        }
        Err(unknown) => {
            state.set_error(unknown.message());
            return None;
        }
    };
    Some(CreateThreadRequest {
        project_id,
        title,
        participants: Vec::new(),
        active_agent_id: None,
    })
}

pub(super) fn create_thread(state: WorkspaceState) {
    let title = state.new_thread_title.0.get_untracked().trim().to_owned();
    if title.is_empty() {
        state.set_error("Thread title cannot be empty.");
        return;
    }
    state.clear_error();
    let session = state.session.0.get_untracked();
    let Some(req) = new_thread_request(state, title) else {
        return;
    };
    bridge::spawn_local(async move {
        let reply = bridge::api_post::<_, Thread>("/api/v1/threads", &req).await;
        apply_new_thread(state, session, reply);
    });
}

pub(super) fn apply_new_thread(
    state: WorkspaceState,
    session: u64,
    reply: Result<Thread, bridge::ApiError>,
) {
    if session != state.session.0.get_untracked() {
        return;
    }
    match reply {
        Ok(thread) => {
            state.new_thread_title.1.set(String::new());
            state.new_thread_project.1.set(String::new());
            state.new_thread_nonce.1.update(|n| *n += 1);
            // Known until the list has it, for what is added to it at once.
            state.created_threads.1.update(|created| {
                created.insert(thread.id.clone(), thread.project_id.clone());
            });
            load_threads(state);
            // Another project may have been chosen in the meantime.
            if shows(state, &thread.project_id) {
                open_thread(state, thread.id);
            } else {
                state.set_notice(format!(
                    "Thread created in {}.",
                    name_of(state, &thread.project_id)
                ));
            }
        }
        Err(err) => state.set_error(format!("Create thread failed: {err}")),
    }
}

pub(super) fn skeleton(label: &'static str) -> View {
    let rows: Vec<View> = (0..3)
        .map(|_| {
            view! {
                <div class="ember-skeleton" aria-hidden="true">
                    <span></span><span></span><span></span>
                </div>
            }
        })
        .collect();
    view! {
        <div class="ember-skeleton-list" role="status" aria-label=label>{rows}</div>
    }
}

pub(super) fn empty_state(
    icon: &'static str,
    title: Option<&'static str>,
    text: impl Into<String>,
) -> View {
    let title = title.map_or(View::Empty, |t| view! { <h3>{t}</h3> });
    let text = text.into();
    view! {
        <div class="ember-thread-empty">
            <span class="ember-empty-icon">{outline(icon)}</span>
            {title}
            <p>{text}</p>
        </div>
    }
}

fn render_thread_list(state: WorkspaceState) -> View {
    bridge::keep_focus();
    if !state.threads_loaded.0.get() {
        return skeleton("Loading threads");
    }
    let mut threads = state.threads.0.get();
    threads.retain(|t| shows(state, &t.project_id));
    let uid = current_uid(state);
    let failure = if state.threads_failed.0.get() {
        load_failure(
            "ember-threads-retry",
            "Could not load threads.",
            move || {
                retry_threads(state);
            },
        )
    } else {
        View::Empty
    };

    if threads.is_empty() {
        if state.threads_failed.0.get() {
            return failure;
        }
        if let Some(name) = chosen_name(state) {
            return empty_project(state, &name);
        }
        return empty_state(
            icons::THREADS,
            None,
            "No threads yet. Create one to start collaborating with agents.",
        );
    }

    let items: Vec<View> = threads
        .into_iter()
        .map(|thread| {
            let is_unread = thread.unread_by.get(&uid).copied().unwrap_or(false);
            let cls = if is_unread {
                "ember-thread-item ember-thread-unread"
            } else {
                "ember-thread-item"
            };
            let tid = thread.id.clone();
            let current_id = thread.id.clone();
            let current = move || {
                if state.selected_thread_id.0.get().as_ref() == Some(&current_id) {
                    "true"
                } else {
                    "false"
                }
            };
            let element_id = format!("ember-thread-{}", thread.id);
            let preview = thread
                .last_message_preview
                .clone()
                .unwrap_or_else(|| "No messages yet".to_owned());
            let time = time_view(thread.last_message_at.unwrap_or(thread.updated_at));
            let project = project_tag(state, &thread.project_id);

            view! {
                <button
                    type="button"
                    id=element_id
                    class=cls
                    aria-current=current
                    on:click=move |_| open_thread(state, tid.clone())
                >
                    <span class="ember-thread-item-top">
                        <span class="ember-thread-title">{thread.title}</span>
                        {if is_unread {
                            view! { <span class="ember-unread-dot" role="img" aria-label="Unread"></span> }
                        } else {
                            View::Empty
                        }}
                    </span>
                    <span class="ember-thread-preview">{preview}</span>
                    <span class="ember-thread-item-foot">
                        {project}
                        <span class="ember-timestamp">{time}</span>
                    </span>
                </button>
            }
        })
        .collect();

    view! { <>{failure}{items}</> }
}

/// A chosen project that has no thread yet.
fn empty_project(state: WorkspaceState, name: &str) -> View {
    let new = button(
        ButtonOptions::new(
            "ember-empty-new-thread",
            "New thread",
            ButtonAction::Command(WeaveHandler::new(move |_| {
                bridge::focus("ember-new-thread")
            })),
        )
        .leading_icon(MaterialSymbol::Add),
    )
    .unwrap_or(View::Empty);
    let title = format!("{name} is empty");
    view! {
        <div class="ember-thread-empty">
            <span class="ember-empty-icon">{outline(icons::FOLDER)}</span>
            <h3>{title}</h3>
            <p>"Start a thread here, or register an agent for this project."</p>
            <div class="ember-empty-actions">
                {new}
                {register_button(state, "ember-empty-register")}
            </div>
        </div>
    }
}

/// Opens the Agents screen with its form.
fn register_button(state: WorkspaceState, id: &'static str) -> View {
    button(
        ButtonOptions::new(
            id,
            "Register agent",
            ButtonAction::Command(WeaveHandler::new(move |_| {
                state.show_tab(Tab::Agents);
                super::agents::open_agent_form();
            })),
        )
        .appearance(ButtonAppearance::Outlined),
    )
    .unwrap_or(View::Empty)
}

fn retry_threads(state: WorkspaceState) {
    state.clear_error();
    state.threads_failed.1.set(false);
    if state.threads.0.with(Vec::is_empty) {
        state.threads_loaded.1.set(false);
    }
    load_threads(state);
}

fn retry_messages(state: WorkspaceState) {
    state.clear_error();
    let Some(thread_id) = state.selected_thread_id.0.get_untracked() else {
        return;
    };
    state.messages_failed.1.set(None);
    if state.messages.0.with(Vec::is_empty) {
        state.messages_for.1.set(None);
    }
    load_messages(state, thread_id);
}

/// Says that a list did not load, with a way to try again.
pub(super) fn load_failure(
    id: &'static str,
    text: &'static str,
    retry: impl Fn() + 'static,
) -> View {
    let button = button(
        ButtonOptions::new(
            id,
            "Retry",
            ButtonAction::Command(WeaveHandler::new(move |_| retry())),
        )
        .appearance(ButtonAppearance::Tonal),
    )
    .unwrap_or(View::Empty);
    view! {
        <div class="ember-load-failure" role="alert">
            <span>{text}</span>
            {button}
        </div>
    }
}

fn current_uid(state: WorkspaceState) -> String {
    state
        .auth_user
        .0
        .with(|u| u.as_ref().map(|x| x.uid.clone()))
        .unwrap_or_default()
}

fn render_active_thread(state: WorkspaceState) -> View {
    let Some(thread_id) = state.selected_thread_id.0.get() else {
        return empty_state(
            icons::THREADS,
            Some("Select a thread"),
            "Choose an existing thread or create a new one from the sidebar.",
        );
    };

    let title_id = thread_id.clone();
    let reload_id = thread_id.clone();
    let copy_id = thread_id.clone();
    let archive_id = thread_id.clone();
    let tag_id = thread_id.clone();
    // A memo, so a change of the lists does not draw the composer again.
    let archived =
        memo(move || thread_project(state, &archive_id).filter(|id| is_archived(state, id)));

    view! {
        <div class="ember-stage-header">
            {icon_only(BACK_ID, "ember-icon-btn ember-back", "Back to threads", icons::BACK, move || {
                close_conversation(state);
            })}
            <div class="ember-stage-title">
                {reactive_slot("h2", "ember-stage-name", move || {
                    let title = state.threads.0.with(|list| {
                        list.iter().find(|t| t.id == title_id).map(|t| t.title.clone())
                    });
                    let linked = state.linked_thread.0.with(|linked| {
                        linked
                            .as_ref()
                            .filter(|t| t.id == title_id)
                            .map(|t| t.title.clone())
                    });
                    let title = title.or(linked).unwrap_or_else(|| title_id.clone());
                    view! { <span>{title}</span> }
                })}
                {reactive_slot("div", "ember-stage-project", move || stage_tag(state, &tag_id))}
            </div>
            <button
                type="button"
                class="ember-reload ember-copy-id"
                aria-label="Copy thread ID"
                on:click=move |_| copy_thread_id(state, copy_id.clone())
            >
                {outline(icons::COPY)}
                <span>"Copy ID"</span>
            </button>
            <button
                type="button"
                class="ember-reload"
                aria-label="Reload messages"
                on:click=move |_| load_messages(state, reload_id.clone())
            >
                {outline(icons::REFRESH)}
                <span>"Reload Messages"</span>
            </button>
        </div>

        <div class="ember-message-stream">
            {reactive_slot("div", "ember-message-list", move || render_message_stream(state))}
        </div>

        {render_inline_banners(state)}
        {render_composer_or_archive(state, archived.get())}
    }
}

/// An archived project is read only: its notice in place of the composer.
fn render_composer_or_archive(state: WorkspaceState, archived: Option<String>) -> View {
    let Some(project) = archived else {
        return render_composer(state);
    };
    let text = format!(
        "{} is archived. You can read this thread but not reply.",
        name_of(state, &project)
    );
    view! {
        <div class="ember-archive-row">
            <p class="ember-archive-notice" role="status">{text}</p>
            {archive_notice_action(state, &project)}
        </div>
    }
}

/// The project of the open thread, next to its title and not cut off with it.
fn stage_tag(state: WorkspaceState, thread_id: &str) -> View {
    thread_project(state, thread_id).map_or(View::Empty, |id| {
        if is_archived(state, &id) {
            super::projects::name_tag(state, &id)
        } else {
            project_tag(state, &id)
        }
    })
}

fn render_message_stream(state: WorkspaceState) -> View {
    let selected = state.selected_thread_id.0.get();
    if state.messages_for.0.get() != selected {
        return skeleton("Loading messages");
    }
    let messages = state.messages.0.get();
    let failed = state.messages_failed.0.get() == selected;
    let failure = if failed {
        load_failure(
            "ember-messages-retry",
            "Could not load messages.",
            move || {
                retry_messages(state);
            },
        )
    } else {
        View::Empty
    };
    if messages.is_empty() {
        if failed {
            return failure;
        }
        return empty_state(
            icons::THREADS,
            None,
            "No messages in this thread yet. Say hello or @mention an agent below.",
        );
    }
    let uid = current_uid(state);
    let items: Vec<View> = messages
        .into_iter()
        .map(|msg| render_message(state, msg, &uid))
        .collect();
    // Under the newest message, where the view is.
    view! { <>{items}{failure}</> }
}

/// The task of a message, by its title once the tasks are loaded.
fn task_chip(state: WorkspaceState, task_id: String, agent: bool) -> View {
    let id = task_id.clone();
    let title = move || {
        state.tasks.0.with(|tasks| {
            tasks
                .iter()
                .find(|t| t.id == id && !t.title.trim().is_empty())
                .map(|t| t.title.clone())
        })
    };
    let kind = if agent {
        "ember-task-chip ember-task-chip-agent"
    } else {
        "ember-task-chip"
    };
    let class = {
        let title = title.clone();
        move || match title() {
            Some(_) => kind.to_owned(),
            None => format!("{kind} ember-task-chip-unknown"),
        }
    };
    let hint = {
        let (title, id) = (title.clone(), task_id.clone());
        move || match title() {
            Some(title) => format!("{title} ({id})"),
            None => format!("Task {id}"),
        }
    };
    let spoken = {
        let (title, id) = (title.clone(), task_id.clone());
        move || {
            let name = title().unwrap_or_else(|| short_id(&id).to_owned());
            format!("Task: {name}")
        }
    };
    let text = move || title().unwrap_or_else(|| format!("Task {}", short_id(&task_id)));
    view! {
        <button
            type="button"
            class=class
            title=hint
            aria-label=spoken
            on:click=move |_| state.show_tab(Tab::Tasks)
        >
            {outline(icons::TASKS)}
            <span>{text}</span>
        </button>
    }
}

fn render_message(state: WorkspaceState, msg: Message, uid: &str) -> View {
    let agent_task = msg.role != MessageRole::Human;
    let task_badge = msg
        .task_id
        .clone()
        .map_or(View::Empty, |tid| task_chip(state, tid, agent_task));
    let attachments = if msg.attachments.is_empty() {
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

    if msg.role == MessageRole::System {
        return view! {
            <div class="ember-msg-system" title=full_time(msg.created_at)>
                <span>{msg.content}</span>
                <span class="ember-sr-only">{full_time(msg.created_at)}</span>
                {task_badge}
                {attachments}
            </div>
        };
    }

    let (role_label, role_cls) = if msg.role == MessageRole::Agent {
        ("Agent", "ember-msg ember-msg-agent")
    } else if msg.author_id == uid {
        ("Human", "ember-msg ember-msg-human ember-msg-mine")
    } else {
        ("Human", "ember-msg ember-msg-human")
    };
    let mentions: Vec<View> = msg
        .mentions
        .iter()
        .map(|m| {
            let text = format!("@{m}");
            view! { <span class="ember-mention">{text}</span> }
        })
        .collect();
    let mentions = if mentions.is_empty() {
        View::Empty
    } else {
        view! { <div class="ember-msg-mentions">{mentions}</div> }
    };

    view! {
        <article class=role_cls>
            <div class="ember-msg-meta">
                <span class="ember-msg-author">{msg.author_name}</span>
                <span class="ember-role">{role_label}</span>
                {task_badge}
                <span class="ember-timestamp">{time_view(msg.created_at)}</span>
            </div>
            <div class="ember-bubble">
                <div class="ember-msg-body">{msg.content}</div>
                {mentions}
                {attachments}
            </div>
        </article>
    }
}

// -----------------------------------------------------------------------------
// Composer
// -----------------------------------------------------------------------------

/// What the copy button says afterwards.
fn report_copy(state: WorkspaceState, worked: bool) {
    state.clear_error();
    state.clear_notice();
    if worked {
        state.set_notice("Thread ID copied.");
    } else {
        state.set_error("Could not copy the thread ID.");
    }
}

fn copy_thread_id(state: WorkspaceState, thread_id: String) {
    let session = state.session.0.get_untracked();
    bridge::spawn_local(async move {
        let worked = bridge::copy_text(&thread_id).await.is_ok();
        if session == state.session.0.get_untracked() {
            report_copy(state, worked);
        }
    });
}

fn composer_placeholder(phone: bool) -> &'static str {
    if phone {
        "Write a message... Use @agent-slug"
    } else {
        "Write a message... Use @agent-slug to mention an agent."
    }
}

fn render_composer(state: WorkspaceState) -> View {
    let text = draft_text(state, &selected_untracked(state));
    let expanded = move || {
        if open_mentions(state).is_some() {
            "true"
        } else {
            "false"
        }
    };
    let active = move || {
        open_mentions(state).map_or(String::new(), |(_, agents)| {
            let index = state.mention_index.0.get().min(agents.len() - 1);
            format!("ember-mention-{index}")
        })
    };
    let dispatch = checkbox(
        CheckboxOptions::new("ember-dispatch", "dispatch", "Dispatch as Task")
            .checked(state.dispatch_as_task.0.get_untracked())
            .on_change(WeaveHandler::new(move |_| {
                state.dispatch_as_task.1.update(|v| *v = !*v);
            })),
    );

    view! {
        <div class="ember-composer-box">
            {reactive_slot("div", "ember-mention-chips", move || render_agent_mention_chips(state))}
            {reactive_slot("div", "ember-staged", move || render_staged(state))}

            <div class="ember-composer-field">
                {reactive_slot("div", "ember-mention-popup", move || render_mention_list(state))}
                <label for=COMPOSER_ID>"Message"</label>
                <textarea
                    id=COMPOSER_ID
                    rows="3"
                    role="combobox"
                    aria-autocomplete="list"
                    aria-controls=MENTION_LIST_ID
                    aria-expanded=expanded
                    aria-activedescendant=active
                    placeholder=composer_placeholder(bridge::is_phone())
                    on:input=move |ev| on_composer_input(state, &ev)
                    on:keydown=move |ev| on_composer_key(state, &ev)
                    on:keyup=move |ev| track_caret(state, &ev)
                    on:click=move |ev| track_caret(state, &ev)
                    on:focus=move |_| state.mention_dismissed.1.set(None)
                    on:blur=move |_| close_mentions(state)
                >{text}</textarea>
            </div>
            {reactive_slot("div", "ember-strangers", move || render_strangers(state))}

            <div class="ember-composer-controls">
                <input
                    type="file"
                    id=FILE_INPUT_ID
                    multiple=true
                    hidden=true
                    on:change=move |_| stage_picked_files(state)
                />
                {icon_only("ember-attach", "ember-icon-btn", "Attach a file", icons::ATTACH, || {
                    bridge::click(FILE_INPUT_ID);
                })}
                <div class="ember-dispatch">{dispatch}</div>
                {reactive_slot("div", "ember-dispatch-options", move || render_dispatch_options(state))}
                {reactive_slot("div", "ember-send", move || {
                    let thread_id = state.selected_thread_id.0.get().unwrap_or_default();
                    render_send_row(state, thread_id)
                })}
            </div>
        </div>
    }
}

fn render_agent_mention_chips(state: WorkspaceState) -> View {
    let agents = mention_matches(&agents_here(state), "");
    if agents.is_empty() {
        return View::Empty;
    }
    let chips: Vec<View> = agents
        .into_iter()
        .map(|agent| {
            let slug = agent.slug;
            let label = format!("@{slug}");
            view! {
                <button
                    type="button"
                    class="ember-chip"
                    on:click=move |_| {
                        let mut text = draft_text(state, &selected_untracked(state));
                        if !text.is_empty() && !text.ends_with(' ') && !text.ends_with('\n') {
                            text.push(' ');
                        }
                        text.push_str(&format!("@{slug} "));
                        let end = text.len();
                        replace_composer(state, text, end);
                    }
                >
                    {label}
                </button>
            }
        })
        .collect();

    view! {
        <span class="ember-chips-label">"Mention:"</span>
        {chips}
    }
}

/// Says which typed agents will not be called.
fn render_strangers(state: WorkspaceState) -> View {
    let thread_id = state.selected_thread_id.0.get().unwrap_or_default();
    let text = state
        .composer_texts
        .0
        .get()
        .remove(&thread_id)
        .unwrap_or_default();
    let lines: Vec<View> = strangers(state, &text)
        .into_iter()
        .map(|slug| {
            let line = format!("@{slug} is in another project and will not see this.");
            view! { <p class="ember-stranger" role="status">{line}</p> }
        })
        .collect();
    View::Fragment(lines)
}

/// Puts `text` in the field with the caret at byte offset `caret`.
fn replace_composer(state: WorkspaceState, text: String, caret: usize) {
    let utf16 = text[..caret].encode_utf16().count();
    bridge::set_textarea(COMPOSER_ID, &text, utf16);
    state.composer_caret.1.set(utf16);
    set_draft_text(state, &selected_untracked(state), text);
    bridge::focus(COMPOSER_ID);
}

/// The `@word` at the caret, whether or not its list was closed.
fn caret_query(state: WorkspaceState) -> Option<MentionQuery> {
    let thread_id = state.selected_thread_id.0.get()?;
    let text = state
        .composer_texts
        .0
        .get()
        .remove(&thread_id)
        .unwrap_or_default();
    let caret = byte_offset(&text, state.composer_caret.0.get());
    composer::mention_query(&text, caret)
}

/// The open `@` list: its query and at least one agent.
fn open_mentions(state: WorkspaceState) -> Option<(MentionQuery, Vec<AgentProfile>)> {
    let query = caret_query(state)?;
    if state.mention_dismissed.0.get() == Some(query.start) {
        return None;
    }
    let agents = mention_matches(&agents_here(state), &query.query);
    (!agents.is_empty()).then_some((query, agents))
}

fn render_mention_list(state: WorkspaceState) -> View {
    let Some((query, agents)) = open_mentions(state) else {
        return view! {
            <ul id=MENTION_LIST_ID class="ember-mention-list" role="listbox" aria-label="Agents" hidden=true></ul>
        };
    };
    let selected = state.mention_index.0.get().min(agents.len() - 1);
    // Measured once the list is on the page.
    bridge::after(0, fit_mentions);
    let options: Vec<View> = agents
        .into_iter()
        .enumerate()
        .map(|(index, agent)| {
            let id = format!("ember-mention-{index}");
            let chosen = if index == selected { "true" } else { "false" };
            let slug = format!("@{}", agent.slug);
            let query = query.clone();
            view! {
                <li
                    id=id
                    role="option"
                    aria-selected=chosen
                    on:mousedown=move |ev| ev.prevent_default()
                    on:click=move |_| pick_mention(state, &query, &agent.slug)
                >
                    <span class="ember-mention-slug">{slug}</span>
                    <span class="ember-mention-name">{agent.name.clone()}</span>
                </li>
            }
        })
        .collect();
    view! {
        <ul id=MENTION_LIST_ID class="ember-mention-list" role="listbox" aria-label="Agents">
            {options}
        </ul>
    }
}

/// Keeps an open `@` list inside the window.
pub(super) fn fit_mentions() {
    bridge::fit_above(MENTION_LIST_ID, COMPOSER_ID);
}

fn pick_mention(state: WorkspaceState, query: &MentionQuery, slug: &str) {
    let text = draft_text(state, &selected_untracked(state));
    let (text, caret) = composer::insert_mention(&text, query, slug);
    replace_composer(state, text, caret);
}

fn close_mentions(state: WorkspaceState) {
    if let Some(query) = caret_query(state) {
        state.mention_dismissed.1.set(Some(query.start));
    }
}

fn track_caret(state: WorkspaceState, ev: &weave::Event) {
    if let Some(caret) = bridge::caret_of(ev)
        && caret != state.composer_caret.0.get_untracked()
    {
        state.composer_caret.1.set(caret);
        state.mention_index.1.set(0);
    }
}

fn on_composer_input(state: WorkspaceState, ev: &weave::Event) {
    if let Some(v) = ev.target_value() {
        set_draft_text(state, &selected_untracked(state), v);
        state.mention_index.1.set(0);
        track_caret(state, ev);
    }
}

fn on_composer_key(state: WorkspaceState, ev: &weave::Event) {
    let press = bridge::key_press(ev);
    let Some((query, agents)) = open_mentions(state) else {
        return;
    };
    // Shift+Tab leaves the field.
    if press.shift && press.key == "Tab" {
        return;
    }
    let active = state.mention_index.0.get_untracked();
    match composer::mention_key(
        &press.key,
        press.composing,
        press.code,
        agents.len(),
        active,
    ) {
        MentionKey::Ignore => return,
        MentionKey::Move(index) => state.mention_index.1.set(index),
        MentionKey::Select(index) => pick_mention(state, &query, &agents[index].slug),
        MentionKey::Close => state.mention_dismissed.1.set(Some(query.start)),
    }
    ev.prevent_default();
}

// -----------------------------------------------------------------------------
// Attachments
// -----------------------------------------------------------------------------

fn stage_picked_files(state: WorkspaceState) {
    let first = state.next_staged_key.0.get_untracked();
    let picked = bridge::take_files(FILE_INPUT_ID, first);
    stage_files(state, picked);
}

/// Adds picked files to the draft of the open thread and uploads them.
pub(super) fn stage_files(state: WorkspaceState, picked: Vec<bridge::PickedFile>) {
    let first = state.next_staged_key.0.get_untracked();
    state.next_staged_key.1.set(first + picked.len() as u64);
    for file in picked {
        let item = Staged {
            key: file.key,
            thread_id: selected_untracked(state),
            project_id: weave::untrack(|| thread_project(state, &selected_untracked(state))),
            name: file.name,
            size_bytes: file.size_bytes,
            status: composer::initial_status(file.size_bytes),
        };
        let start = matches!(item.status, UploadStatus::Uploading(_)).then(|| item.clone());
        state.staged.1.update(|list| list.push(item));
        if let Some(item) = start {
            upload(state, item.key, item.name);
        }
    }
}

/// Changes one staged file, if it is still there.
fn set_status(state: WorkspaceState, key: u64, status: UploadStatus) {
    if state.staged.0.with(|l| l.iter().any(|s| s.key == key)) {
        state.staged.1.update(|list| {
            if let Some(item) = list.iter_mut().find(|s| s.key == key) {
                item.status = status;
            }
        });
    }
}

fn upload(state: WorkspaceState, key: u64, name: String) {
    // Of the draft's thread, whatever is chosen in the switcher by now.
    let project = state
        .staged
        .0
        .with_untracked(|list| {
            list.iter()
                .find(|s| s.key == key)
                .and_then(|s| s.project_id.clone())
        })
        .unwrap_or_default();
    set_status(state, key, UploadStatus::Uploading(0));
    let header = composer::filename_header(&name);
    let mut shown = 0;
    let progress = move |percent: u8| {
        // Whole steps only: each change draws the list again.
        let step = percent / 10 * 10;
        if step > shown {
            shown = step;
            set_status(state, key, UploadStatus::Uploading(step));
        }
    };
    let request = bridge::upload_file(key, header, project, progress);
    bridge::spawn_local(async move {
        let status = match request.await {
            Ok(meta) => UploadStatus::Done(AttachmentRef {
                artifact_id: meta.id,
                filename: meta.filename,
                content_type: meta.content_type,
                size_bytes: meta.size_bytes,
                gcs_uri: meta.gcs_uri,
            }),
            Err(err) => UploadStatus::Failed(format!("Upload failed: {err}")),
        };
        set_status(state, key, status);
    });
}

fn remove_staged(state: WorkspaceState, key: u64) {
    bridge::drop_file(key);
    state.staged.1.update(|list| list.retain(|s| s.key != key));
    bridge::focus("ember-attach");
}

fn render_staged(state: WorkspaceState) -> View {
    bridge::keep_focus();
    let thread_id = state.selected_thread_id.0.get().unwrap_or_default();
    let items: Vec<View> = staged_of(state, &thread_id)
        .into_iter()
        .map(|item| render_staged_file(state, item))
        .collect();
    View::Fragment(items)
}

fn render_staged_file(state: WorkspaceState, item: Staged) -> View {
    let key = item.key;
    let size = format!("({})", format_bytes(item.size_bytes));
    let (cls, verb) = match item.status {
        UploadStatus::Uploading(_) => ("ember-file ember-file-uploading", "Cancel upload of"),
        UploadStatus::Done(_) => ("ember-file", "Remove"),
        UploadStatus::Failed(_) => ("ember-file ember-file-failed", "Remove"),
    };
    let remove_label = format!("{verb} {}", item.name);
    let remove_id = format!("ember-file-remove-{key}");
    let detail = match &item.status {
        UploadStatus::Uploading(percent) => {
            let id = format!("ember-file-progress-{key}");
            let name = format!("Uploading {}", item.name);
            let mut options = ProgressIndicatorOptions::linear(&id, &name);
            options.value = Some(f32::from(*percent) / 100.0);
            linear_progress(options).unwrap_or(View::Empty)
        }
        UploadStatus::Done(_) => View::Empty,
        UploadStatus::Failed(why) => {
            let why = why.clone();
            let retry = if composer::can_retry(&item) {
                let id = format!("ember-file-retry-{key}");
                let name = item.name.clone();
                button(
                    ButtonOptions::new(
                        &id,
                        "Retry",
                        ButtonAction::Command(WeaveHandler::new(move |_| {
                            upload(state, key, name.clone());
                        })),
                    )
                    .appearance(ButtonAppearance::Text),
                )
                .unwrap_or(View::Empty)
            } else {
                View::Empty
            };
            view! { <div class="ember-file-error"><span role="alert">{why}</span>{retry}</div> }
        }
    };
    view! {
        <div class=cls>
            <div class="ember-file-row">
                {outline(icons::FILE)}
                <span class="ember-file-name">{item.name.clone()}</span>
                <span class="ember-file-size">{size}</span>
                <button
                    type="button"
                    id=remove_id
                    class="ember-icon-btn"
                    aria-label=remove_label
                    on:click=move |_| remove_staged(state, key)
                >
                    {outline(icons::CLOSE)}
                </button>
            </div>
            {detail}
        </div>
    }
}

// -----------------------------------------------------------------------------
// Sending
// -----------------------------------------------------------------------------

fn render_dispatch_options(state: WorkspaceState) -> View {
    if !state.dispatch_as_task.0.get() {
        return View::Empty;
    }
    let agents = mention_matches(&agents_here(state), "");
    let labels: Vec<(String, String)> = agents
        .iter()
        .filter(|a| a.status == AgentStatus::Active)
        .map(|a| (a.id.clone(), format!("@{} ({})", a.slug, a.name)))
        .collect();
    let chosen = state.dispatch_agent_id.0.get_untracked();
    let steps = state.dispatch_max_steps.0.get_untracked();

    let mut assignee = SelectOptions::new("ember-assignee", "assignee", "Assign to")
        .option("", "Any available agent")
        .selected_value(&chosen)
        .on_change(WeaveHandler::new(move |ev: weave::Event| {
            if let Some(v) = ev.target_value() {
                state.dispatch_agent_id.1.set(v);
            }
        }));
    for (id, label) in &labels {
        assignee = assignee.option(id, label);
    }
    let max_steps = text_field(
        TextFieldOptions::new("ember-max-steps", "max_steps", "Max steps")
            .kind(TextFieldKind::Number)
            .value(&steps)
            .on_input(WeaveHandler::new(move |ev: weave::Event| {
                if let Some(v) = ev.target_value() {
                    state.dispatch_max_steps.1.set(v);
                }
            })),
    );
    let assignee = if multi(state) && labels.is_empty() {
        no_agents(state)
    } else {
        select(assignee).unwrap_or(View::Empty)
    };
    View::Fragment(vec![assignee, max_steps.unwrap_or(View::Empty)])
}

/// Assign to, in a project without agents.
fn no_agents(state: WorkspaceState) -> View {
    let project = state
        .selected_thread_id
        .0
        .get()
        .and_then(|id| thread_project(state, &id))
        .map_or_else(|| "this project".to_owned(), |id| name_of(state, &id));
    let text = format!("Register an agent for {project} to dispatch tasks here.");
    view! {
        <div class="ember-no-agents">
            <select id="ember-assignee" aria-label="Assign to" disabled=true>
                <option>"No agents in this project"</option>
            </select>
            <p>{text}</p>
            {register_button(state, "ember-assign-register")}
        </div>
    }
}

fn render_send_row(state: WorkspaceState, thread_id: String) -> View {
    bridge::keep_focus();
    if state.sending.0.get().contains(&thread_id) {
        let spinner = circular_progress(ProgressIndicatorOptions::circular(
            "ember-sending",
            "Posting message",
        ));
        return view! {
            <span class="ember-send-status" role="status">"Posting message..."</span>
            <button type="button" id="ember-send-button" class="ember-send-button" disabled=true>
                {spinner}
                "Sending"
            </button>
        };
    }
    // Only the attachments can hold a message back before the user tries.
    let waiting = composer::send_blocker("-", &staged_of(state, &thread_id), false);
    let held = if waiting.is_some() { "true" } else { "false" };
    let reason = waiting.unwrap_or_default();
    view! {
        <span id="ember-send-reason" class="ember-send-status" role="status">{reason}</span>
        <button
            type="button"
            id="ember-send-button"
            class="ember-send-button"
            aria-disabled=held
            aria-describedby="ember-send-reason"
            on:click=move |_| send_message(state, thread_id.clone())
        >
            {outline(icons::SEND)}
            "Send"
        </button>
    }
}

fn send_message(state: WorkspaceState, thread_id: String) {
    if state.sending.0.get_untracked().contains(&thread_id) {
        return;
    }
    let raw = draft_text(state, &thread_id);
    let mut staged = state.staged.0.get_untracked();
    staged.retain(|s| s.thread_id == thread_id);
    let as_task = state.dispatch_as_task.0.get_untracked();
    if let Some(reason) = composer::send_blocker(&raw, &staged, as_task) {
        // A reason about the files already shows next to the button.
        if composer::send_blocker("-", &staged, false).is_none() {
            state.set_error(reason);
        }
        return;
    }
    let content = raw.trim().to_owned();

    let dispatch_task = as_task.then(|| {
        let parsed_steps = state
            .dispatch_max_steps
            .0
            .get_untracked()
            .trim()
            .parse::<u32>()
            .ok();
        let assigned = state.dispatch_agent_id.0.get_untracked();
        DispatchTaskOptions {
            title: composer::task_title(&content),
            assigned_agent_id: (!assigned.trim().is_empty()).then_some(assigned),
            max_steps: Some(clamp_max_steps(parsed_steps)),
            idempotency_key: None,
        }
    });

    state.clear_error();
    let sent_keys: Vec<u64> = staged.iter().map(|s| s.key).collect();
    let req = PostMessageRequest {
        content,
        attachments: attachments_of(&staged),
        task_id: None,
        dispatch_task,
    };
    set_sending(state, &thread_id, true);
    bridge::focus(COMPOSER_ID);

    let session = state.session.0.get_untracked();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/threads/{thread_id}/messages");
        let reply = bridge::api_post::<_, Message>(&path, &req).await;
        let as_task = req.dispatch_task.is_some();
        let sent = Sent {
            thread_id,
            raw,
            keys: sent_keys,
            as_task,
        };
        apply_send_reply(state, session, sent, reply.map(drop));
    });
}

/// What was posted, kept until the server answers.
struct Sent {
    thread_id: String,
    raw: String,
    keys: Vec<u64>,
    as_task: bool,
}

fn apply_send_reply(
    state: WorkspaceState,
    session: u64,
    sent: Sent,
    reply: Result<(), bridge::ApiError>,
) {
    if session != state.session.0.get_untracked() {
        return;
    }
    set_sending(state, &sent.thread_id, false);
    match reply {
        Ok(()) => {
            apply_sent(state, &sent.thread_id, &sent.raw, &sent.keys);
            load_messages(state, sent.thread_id);
            load_threads(state);
            if sent.as_task {
                load_tasks(state);
                state.set_notice("Message posted and task dispatched.");
            }
        }
        Err(err) => state.set_error(format!("Failed to send message: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use ember_domain::{AttachmentRef, ThreadStatus};

    use super::super::composer::{Staged, UploadStatus};
    use super::super::test_support::{assert_download_button, sample_task};
    use super::*;
    use crate::bridge::AuthUser;
    use ember_domain::TaskStatus;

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
            token_sign_in: None,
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
            project_id: "default".into(),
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
            project_id: "default".into(),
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
            mentions_read_at: None,
            machine_id: None,
            created_by: None,
            key_version: None,
            registration: Default::default(),
        }
    }

    fn staged(key: u64, name: &str, status: UploadStatus) -> Staged {
        Staged {
            key,
            thread_id: "t1".into(),
            project_id: None,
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

    fn task_message() -> Message {
        let mut msg = message("m1", MessageRole::Agent, "bot", "done");
        msg.task_id = Some("9f3c2a7e-5b41-4d8e".into());
        msg
    }

    #[test]
    fn a_task_chip_names_the_task_and_keeps_the_full_id_at_hand() {
        let state = signed_in();
        let mut task = sample_task(TaskStatus::Running);
        task.id = "9f3c2a7e-5b41-4d8e".into();
        state.tasks.1.set(vec![task]);
        show_messages(state, vec![task_message()]);
        let out = html(render_message_stream(state));
        assert!(out.contains(">Deploy release</span>"), "{out}");
        assert!(
            out.contains("title=\"Deploy release (9f3c2a7e-5b41-4d8e)\""),
            "{out}"
        );
        assert!(out.contains("aria-label=\"Task: Deploy release\""), "{out}");
        assert!(!out.contains("ember-task-chip-unknown"), "{out}");
    }

    #[test]
    fn a_task_chip_without_its_task_shows_the_short_id() {
        let state = signed_in();
        show_messages(state, vec![task_message()]);
        let out = html(render_message_stream(state));
        assert!(out.contains(">Task 9f3c2a7e</span>"), "{out}");
        assert!(out.contains("title=\"Task 9f3c2a7e-5b41-4d8e\""), "{out}");
        assert!(out.contains("aria-label=\"Task: 9f3c2a7e\""), "{out}");
        assert!(out.contains("ember-task-chip-unknown"), "{out}");
    }

    #[test]
    fn the_conversation_has_a_place_for_messages_above_the_composer() {
        let state = signed_in();
        state.selected_thread_id.1.set(Some("thread-1".into()));
        let out = html(render_active_thread(state));
        let slot = out.find("ember-banners-inline").expect(&out);
        assert!(
            slot > out.find("ember-message-stream").expect(&out),
            "{out}"
        );
        assert!(slot < out.find("ember-composer-box").expect(&out), "{out}");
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
        select_thread(state, "t1".into());
        set_draft_text(state, "t1", "@".into());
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
        select_thread(state, "t1".into());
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

        set_sending(state, "t1", true);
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

    #[test]
    fn sending_too_early_raises_a_banner_only_when_no_reason_is_on_screen() {
        let state = signed_in();
        state
            .staged
            .1
            .set(vec![staged(1, "up.bin", UploadStatus::Uploading(1))]);
        send_message(state, "t1".into());
        assert_eq!(state.error_banner.0.get_untracked(), None);

        state.staged.1.set(Vec::new());
        send_message(state, "t1".into());
        assert_eq!(
            state.error_banner.0.get_untracked().as_deref(),
            Some("Message cannot be empty.")
        );
    }

    fn typed_and_picked(state: WorkspaceState) {
        select_thread(state, "t1".into());
        set_draft_text(state, "t1", "for one".into());
        state
            .staged
            .1
            .set(vec![staged(1, "one.bin", UploadStatus::Uploading(10))]);
    }

    #[test]
    fn each_thread_keeps_its_own_text_and_files() {
        let state = signed_in();
        typed_and_picked(state);
        select_thread(state, "t2".into());
        assert_eq!(draft_text(state, "t2"), "");
        assert!(!html(render_staged(state)).contains("one.bin"));
        assert!(!html(render_composer(state)).contains("for one"));
        send_message(state, "t2".into());
        assert_eq!(
            state.error_banner.0.get_untracked().as_deref(),
            Some("Message cannot be empty.")
        );

        // The upload finishes while the other thread is open.
        set_status(state, 1, UploadStatus::Failed("network".into()));
        select_thread(state, "t1".into());
        assert_eq!(draft_text(state, "t1"), "for one");
        let out = html(render_staged(state));
        assert!(out.contains("one.bin") && out.contains("network"), "{out}");
    }

    #[test]
    fn a_send_only_touches_the_draft_it_came_from() {
        let state = signed_in();
        typed_and_picked(state);
        set_sending(state, "t1", true);
        select_thread(state, "t2".into());
        assert!(!html(render_send_row(state, "t2".into())).contains("Sending"));
        set_draft_text(state, "t2", "for two".into());

        apply_sent(state, "t1", "for one", &[1]);
        assert_eq!(draft_text(state, "t2"), "for two");
        assert_eq!(draft_text(state, "t1"), "");
        assert!(state.staged.0.get_untracked().is_empty());
    }

    #[test]
    fn switching_threads_resets_the_dispatch_options() {
        let state = signed_in();
        select_thread(state, "t1".into());
        state.dispatch_as_task.1.set(true);
        state.dispatch_max_steps.1.set("40".into());
        state.dispatch_agent_id.1.set("id-alpha".into());
        select_thread(state, "t2".into());
        assert!(!state.dispatch_as_task.0.get_untracked());
        assert_eq!(state.dispatch_max_steps.0.get_untracked(), "15");
        assert_eq!(state.dispatch_agent_id.0.get_untracked(), "");
    }

    #[test]
    fn signing_out_forgets_every_draft() {
        let state = signed_in();
        typed_and_picked(state);
        select_thread(state, "t2".into());
        set_draft_text(state, "t2", "for two".into());
        reset_composer(state);
        assert_eq!(draft_text(state, "t1"), "");
        assert_eq!(draft_text(state, "t2"), "");
        assert!(state.staged.0.get_untracked().is_empty());
    }

    fn offline() -> bridge::ApiError {
        bridge::ApiError {
            status: 0,
            code: "NETWORK_ERROR".into(),
            message: "offline".into(),
        }
    }

    /// A load of the list that is answered at once.
    fn list_reply(state: WorkspaceState, reply: Result<Vec<Thread>, bridge::ApiError>) {
        let seq = begin_threads_load(state);
        apply_threads(state, seq, reply);
    }

    /// A load of the messages of `thread-1` that is answered at once.
    fn messages_reply(state: WorkspaceState, reply: Result<Vec<Message>, bridge::ApiError>) {
        let seq = begin_messages_load(state);
        apply_messages(state, seq, "thread-1".into(), reply);
    }

    #[test]
    fn a_failed_thread_list_says_so_and_keeps_what_it_had() {
        let state = signed_in();
        list_reply(state, Err(offline()));
        let out = html(render_thread_list(state));
        assert!(!out.contains("No threads yet"), "{out}");
        assert!(out.contains("Could not load threads."), "{out}");
        assert!(out.contains("Retry"), "{out}");

        list_reply(state, Ok(vec![thread("t1", false)]));
        assert!(!html(render_thread_list(state)).contains("Retry"));
        list_reply(state, Err(offline()));
        let out = html(render_thread_list(state));
        assert!(out.contains("Title t1"), "{out}");
        assert!(out.contains("Could not load threads."), "{out}");
    }

    #[test]
    fn failed_messages_say_so_and_keep_what_was_loaded() {
        let state = signed_in();
        select_thread(state, "thread-1".into());
        messages_reply(state, Err(offline()));
        let out = html(render_message_stream(state));
        assert!(!out.contains("No messages in this thread yet"), "{out}");
        assert!(out.contains("Could not load messages."), "{out}");
        assert!(out.contains("Retry"), "{out}");

        let msg = message("m1", MessageRole::Agent, "bot", "kept text");
        messages_reply(state, Ok(vec![msg]));
        assert!(!html(render_message_stream(state)).contains("Retry"));
        messages_reply(state, Err(offline()));
        let out = html(render_message_stream(state));
        assert!(out.contains("kept text"), "{out}");
        assert!(out.contains("Could not load messages."), "{out}");
    }

    #[test]
    fn reading_the_draft_does_not_subscribe_to_typing() {
        // `render_composer` reads the draft: a subscription there would draw
        // the whole conversation again for each key and drop the focus.
        let state = signed_in();
        let runs = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = runs.clone();
        weave::effect(move || {
            let _ = draft_text(state, "t1");
            count.set(count.get() + 1);
        });
        set_draft_text(state, "t1", "a".into());
        set_draft_text(state, "t1", "ab".into());
        assert_eq!(runs.get(), 1);
    }

    #[test]
    fn replies_for_the_last_account_are_dropped() {
        let state = signed_in();
        let old = state.session.0.get_untracked();
        let old_list = begin_threads_load(state);
        let old_messages = begin_messages_load(state);
        // What signing out does to what is on its way.
        reset_composer(state);
        state.session.1.update(|n| *n += 1);

        apply_threads(state, old_list, Ok(vec![thread("t1", false)]));
        assert!(state.threads.0.get_untracked().is_empty());
        assert!(state.selected_thread_id.0.get_untracked().is_none());

        state.selected_thread_id.1.set(Some("thread-1".into()));
        apply_messages(state, old_messages, "thread-1".into(), Err(offline()));
        apply_new_thread(state, old, Err(offline()));
        for as_task in [false, true] {
            let sent = Sent {
                thread_id: "thread-1".into(),
                raw: "hi".into(),
                keys: Vec::new(),
                as_task,
            };
            apply_send_reply(state, old, sent, Ok(()));
        }
        apply_threads(state, old_list, Err(offline()));
        assert!(state.error_banner.0.get_untracked().is_none());
        assert!(state.notice_banner.0.get_untracked().is_none());
        assert!(state.messages_for.0.get_untracked().is_none());
    }

    fn assert_local_time(out: &str) {
        assert!(out.contains("<time "), "{out}");
        assert!(!out.contains("UTC"), "{out}");
    }

    #[test]
    fn thread_and_message_times_are_time_elements() {
        let state = signed_in();
        state.threads.1.set(vec![thread("t1", false)]);
        state.threads_loaded.1.set(true);
        assert_local_time(&html(render_thread_list(state)));
        let msg = message("m1", MessageRole::Human, "user-a", "hi");
        assert_local_time(&html(render_message(state, msg, "user-a")));
    }

    #[test]
    fn thread_id_is_copied_by_a_button_and_not_shown() {
        let state = signed_in();
        state.threads.1.set(vec![thread("thread-9", false)]);
        state.selected_thread_id.1.set(Some("thread-9".into()));
        let out = html(render_active_thread(state));
        assert!(out.contains("aria-label=\"Copy thread ID\""), "{out}");
        assert!(out.contains("Copy ID"), "{out}");
        assert!(!out.contains("ember-mono"), "{out}");
    }

    #[test]
    fn copying_the_thread_id_says_whether_it_worked() {
        let state = signed_in();
        report_copy(state, true);
        let notice = state.notice_banner.0.get_untracked();
        assert_eq!(notice.as_deref(), Some("Thread ID copied."));
        report_copy(state, false);
        let error = state.error_banner.0.get_untracked();
        assert_eq!(error.as_deref(), Some("Could not copy the thread ID."));
        assert!(state.notice_banner.0.get_untracked().is_none());
        report_copy(state, true);
        assert!(state.error_banner.0.get_untracked().is_none());
    }

    #[test]
    fn phones_get_a_placeholder_that_fits_one_line() {
        assert_eq!(
            composer_placeholder(true),
            "Write a message... Use @agent-slug"
        );
        assert_eq!(
            composer_placeholder(false),
            "Write a message... Use @agent-slug to mention an agent."
        );
    }

    fn titles(state: WorkspaceState) -> Vec<String> {
        state
            .threads
            .0
            .get_untracked()
            .into_iter()
            .map(|t| t.title)
            .collect()
    }

    fn texts(state: WorkspaceState) -> Vec<String> {
        state
            .messages
            .0
            .get_untracked()
            .into_iter()
            .map(|m| m.content)
            .collect()
    }

    fn said(content: &str) -> Vec<Message> {
        vec![message(content, MessageRole::Agent, "bot", content)]
    }

    #[test]
    fn an_older_thread_list_does_not_replace_a_newer_one() {
        let state = signed_in();
        let old = begin_threads_load(state);
        let new = begin_threads_load(state);
        apply_threads(state, new, Ok(vec![thread("t-new", false)]));
        apply_threads(state, old, Ok(vec![thread("t-old", false)]));
        assert_eq!(titles(state), ["Title t-new"]);
    }

    #[test]
    fn an_older_failed_thread_list_shows_no_error() {
        let state = signed_in();
        let old = begin_threads_load(state);
        list_reply(state, Ok(vec![thread("t-new", false)]));
        apply_threads(state, old, Err(offline()));
        assert!(state.error_banner.0.get_untracked().is_none());
        assert!(!state.threads_failed.0.get_untracked());
        assert_eq!(titles(state), ["Title t-new"]);
    }

    #[test]
    fn an_older_thread_list_does_not_undo_a_newer_failure() {
        let state = signed_in();
        list_reply(state, Ok(vec![thread("t-kept", false)]));
        let old = begin_threads_load(state);
        list_reply(state, Err(offline()));
        apply_threads(state, old, Ok(vec![thread("t-old", false)]));
        assert!(state.threads_failed.0.get_untracked());
        assert_eq!(titles(state), ["Title t-kept"]);
    }

    #[test]
    fn a_thread_list_is_used_while_a_newer_load_is_on_its_way() {
        let state = signed_in();
        let first = begin_threads_load(state);
        let second = begin_threads_load(state);
        apply_threads(state, first, Ok(vec![thread("t-first", false)]));
        assert_eq!(titles(state), ["Title t-first"]);
        apply_threads(state, second, Ok(vec![thread("t-second", false)]));
        assert_eq!(titles(state), ["Title t-second"]);
    }

    #[test]
    fn older_messages_do_not_replace_newer_ones() {
        let state = signed_in();
        select_thread(state, "thread-1".into());
        let old = begin_messages_load(state);
        let new = begin_messages_load(state);
        apply_messages(state, new, "thread-1".into(), Ok(said("new")));
        apply_messages(state, old, "thread-1".into(), Ok(said("old")));
        assert_eq!(texts(state), ["new"]);
    }

    #[test]
    fn older_failed_messages_show_no_error() {
        let state = signed_in();
        select_thread(state, "thread-1".into());
        let old = begin_messages_load(state);
        messages_reply(state, Ok(said("new")));
        apply_messages(state, old, "thread-1".into(), Err(offline()));
        assert!(state.error_banner.0.get_untracked().is_none());
        assert!(state.messages_failed.0.get_untracked().is_none());
        assert_eq!(texts(state), ["new"]);
    }

    #[test]
    fn older_messages_do_not_undo_a_newer_failure() {
        let state = signed_in();
        select_thread(state, "thread-1".into());
        messages_reply(state, Ok(said("kept")));
        let old = begin_messages_load(state);
        messages_reply(state, Err(offline()));
        apply_messages(state, old, "thread-1".into(), Ok(said("old")));
        assert!(state.messages_failed.0.get_untracked().is_some());
        assert_eq!(texts(state), ["kept"]);
    }

    #[test]
    fn messages_are_used_while_a_newer_load_is_on_its_way() {
        let state = signed_in();
        select_thread(state, "thread-1".into());
        let first = begin_messages_load(state);
        let second = begin_messages_load(state);
        apply_messages(state, first, "thread-1".into(), Ok(said("first")));
        assert_eq!(texts(state), ["first"]);
        apply_messages(state, second, "thread-1".into(), Ok(said("second")));
        assert_eq!(texts(state), ["second"]);
    }

    /// The reload after a send is for the thread it was sent to, which may not
    /// be the open one any more.
    #[test]
    fn a_reply_for_a_left_thread_does_not_make_the_open_one_stale() {
        let state = signed_in();
        select_thread(state, "thread-1".into());
        let open = begin_messages_load(state);
        let left = begin_messages_load(state);
        apply_messages(state, left, "thread-2".into(), Ok(said("left")));
        apply_messages(state, open, "thread-1".into(), Ok(said("open")));
        assert_eq!(texts(state), ["open"]);
    }

    #[test]
    fn coming_back_to_a_thread_does_not_show_what_was_asked_before_leaving() {
        let state = signed_in();
        select_thread(state, "thread-1".into());
        let before = begin_messages_load(state);
        select_thread(state, "thread-2".into());
        let other = begin_messages_load(state);
        apply_messages(state, other, "thread-2".into(), Ok(said("other")));
        select_thread(state, "thread-1".into());
        let again = begin_messages_load(state);
        apply_messages(state, before, "thread-1".into(), Ok(said("before")));
        assert_eq!(texts(state), ["other"]);
        // The skeleton stays until the newer reply.
        let out = html(render_message_stream(state));
        assert!(out.contains("Loading messages"), "{out}");
        apply_messages(state, again, "thread-1".into(), Ok(said("again")));
        assert_eq!(texts(state), ["again"]);
    }

    #[test]
    fn loads_of_the_next_account_are_used() {
        let state = signed_in();
        list_reply(state, Ok(vec![thread("t-last", false)]));
        reset_composer(state);
        select_thread(state, "thread-1".into());
        list_reply(state, Ok(vec![thread("t-next", false)]));
        messages_reply(state, Ok(said("next")));
        assert_eq!(titles(state), ["Title t-next"]);
        assert_eq!(texts(state), ["next"]);
    }

    /// Signing out and changing account go through the workspace, which must
    /// still reach the reset of the threads.
    #[test]
    fn replies_on_their_way_are_dropped_when_the_account_leaves() {
        let user = |uid: &str| AuthUser {
            uid: uid.into(),
            email: String::new(),
            display_name: String::new(),
            is_demo: false,
            token_sign_in: None,
        };
        for next in [None, Some("user-b")] {
            let state = WorkspaceState::new();
            super::super::adopt_user(state, user("user-a"));
            let list = begin_threads_load(state);
            let messages = begin_messages_load(state);
            match next {
                Some(uid) => super::super::adopt_user(state, user(uid)),
                None => super::super::forget_user(state),
            }
            state.selected_thread_id.1.set(Some("thread-1".into()));
            apply_threads(state, list, Ok(vec![thread("t-old", false)]));
            apply_messages(state, messages, "thread-1".into(), Ok(said("old")));
            assert!(titles(state).is_empty(), "{next:?}");
            assert!(texts(state).is_empty(), "{next:?}");
        }
    }

    /// A number taken when the reply arrives would put the replies in the order
    /// they arrive in.
    #[test]
    fn a_load_takes_its_number_when_it_is_asked_for() {
        let state = signed_in();
        load_threads(state);
        load_messages(state, "thread-1".into());
        assert_eq!(state.threads_requested.0.get_untracked(), 1);
        assert_eq!(state.messages_requested.0.get_untracked(), 1);
    }

    #[test]
    fn marking_a_thread_read_reloads_the_list_only_for_the_same_account() {
        let state = signed_in();
        state.account.1.set(Some("user-a".into()));
        let session = state.session.0.get_untracked();
        let requested = || state.threads_requested.0.get_untracked();

        apply_marked_read(state, session, Err(offline()));
        assert_eq!(requested(), 0);
        apply_marked_read(state, session, Ok(()));
        assert_eq!(requested(), 1);

        super::super::forget_user(state);
        apply_marked_read(state, session, Ok(()));
        assert_eq!(requested(), 1);
    }
}
