//! Tasks and approvals screen.

#[cfg(test)]
use ember_domain::{AgentStatus, ApprovalRequest};

use chrono::{DateTime, Utc};
use ember_domain::{
    AgentProfile, CANCEL_REASON_PROJECT_ARCHIVED, DecideApprovalRequest, Task, TaskStatus,
};
use weave::{View, el, memo, view};
use weave_surface::{TextFieldOptions, WeaveHandler, text_field};

use super::icons::{self, outline};
use super::manage::archive_notice_action;
use super::projects::{empty_text, name_of, name_tag, project_tag, resolve_link, shows};
use super::shared::render_attachment_button;
use super::state::{TaskAction, TaskFilter, WorkspaceState};
use super::threads::{empty_state, load_failure, skeleton};
use super::time::time_view;
use crate::bridge;
use crate::reactive::reactive_slot;

pub(super) fn load_tasks(state: WorkspaceState) {
    let seq = begin_load(state);
    bridge::spawn_local(async move {
        let reply = bridge::api_get::<Vec<Task>>("/api/v1/tasks").await;
        apply_tasks(state, seq, reply);
    });
}

pub(super) fn begin_load(state: WorkspaceState) -> u64 {
    let seq = state.tasks_requested.0.get_untracked() + 1;
    state.tasks_requested.1.set(seq);
    seq
}

pub(super) fn apply_tasks(
    state: WorkspaceState,
    seq: u64,
    reply: Result<Vec<Task>, bridge::ApiError>,
) {
    // A slow reply must not undo a newer one.
    if seq <= state.tasks_applied.0.get_untracked() {
        return;
    }
    state.tasks_applied.1.set(seq);
    let failed = reply.is_err();
    let loaded = !failed;
    // The skeleton or the failure message coming or going moves the cards too.
    let mut moved =
        !state.tasks_loaded.0.get_untracked() || state.tasks_failed.0.get_untracked() != failed;
    match reply {
        Ok(list) => {
            moved |= state
                .tasks
                .0
                .with_untracked(|old| places_differ(old, &list));
            if state.tasks.0.with_untracked(|old| *old != list) {
                if moved {
                    note_move(state);
                }
                state.tasks.1.set(list);
            }
        }
        Err(err) => state.set_error(format!("Failed to load tasks: {err}")),
    }
    // Before the cards are drawn again, so no click slips in between.
    if moved {
        note_move(state);
    }
    if state.tasks_failed.0.get_untracked() != failed {
        state.tasks_failed.1.set(failed);
    }
    if !state.tasks_loaded.0.get_untracked() {
        state.tasks_loaded.1.set(true);
    }
    if loaded {
        resolve_link(state);
    }
}

/// Forgets what belongs to the user who signs out.
pub(super) fn reset_tasks(state: WorkspaceState) {
    state
        .tasks_applied
        .1
        .set(state.tasks_requested.0.get_untracked());
    state.tasks_loaded.1.set(false);
    state.tasks_failed.1.set(false);
    state.task_pending.1.update(|pending| pending.clear());
    state
        .approval_comments
        .1
        .update(|comments| comments.clear());
}

fn refresh_tasks(state: WorkspaceState) {
    state.clear_error();
    state.tasks_failed.1.set(false);
    state.tasks_loaded.1.set(false);
    load_tasks(state);
}

fn retry_tasks(state: WorkspaceState) {
    state.clear_error();
    state.tasks_failed.1.set(false);
    if state.tasks.0.with_untracked(Vec::is_empty) {
        state.tasks_loaded.1.set(false);
    }
    load_tasks(state);
}

pub(super) fn render_tasks_tab(state: WorkspaceState) -> View {
    // The slot of the screen draws it again when a linked task comes or goes.
    match state.linked_task.0.get() {
        Some(task) => render_archived_task(state, task),
        None => render_task_list(state),
    }
}

/// A task of an archived project, opened from a link: nothing can be changed.
fn render_archived_task(state: WorkspaceState, task: Task) -> View {
    let text = format!(
        "{} is archived. You can read this task but not change it.",
        name_of(state, &task.project_id)
    );
    view! {
        <section class="ember-tasks">
            <h2 id="ember-screen-title" tabindex="-1">"Tasks & Approvals"</h2>
            <div class="ember-archive-row">
                <p class="ember-archive-notice" role="status">{text}</p>
                {archive_notice_action(state, &task.project_id)}
            </div>
            <div class="ember-task-grid">{task_card(state, task, true)}</div>
        </section>
    }
}

fn render_task_list(state: WorkspaceState) -> View {
    // Only a change to the waiting tasks draws their cards again, so progress
    // elsewhere does not disturb a comment that is being typed.
    let waiting = memo(move || visible(state, true));

    view! {
        <section class="ember-tasks">
            <div class="ember-tasks-header">
                <div>
                    <h2 id="ember-screen-title" tabindex="-1">"Tasks & Approvals"</h2>
                    <p>"Track durable agent tasks, leases, step budgets, and approval gates."</p>
                </div>
                <button
                    type="button"
                    id="ember-tasks-refresh"
                    class="ember-task-refresh"
                    aria-label="Refresh tasks"
                    title="Refresh tasks"
                    on:click=move |_| refresh_tasks(state)
                >
                    {outline(icons::REFRESH)}
                </button>
            </div>

            {render_task_filters(state)}
            {reactive_slot("div", "ember-task-status", move || render_task_status(state))}
            {reactive_slot("div", "ember-task-approvals", move || {
                render_approvals(state, waiting.get())
            })}
            {reactive_slot("div", "ember-task-grid", move || render_others(state))}
        </section>
    }
}

fn render_task_filters(state: WorkspaceState) -> View {
    let chip = move |filter: TaskFilter, label: &'static str, count: View| {
        let pressed = move || {
            if state.task_filter.0.get() == filter {
                "true"
            } else {
                "false"
            }
        };
        view! {
            <button
                type="button"
                class="ember-chip"
                aria-pressed=pressed
                on:click=move |_| state.task_filter.1.set(filter)
            >
                <span>{label}</span>
                {count}
            </button>
        }
    };
    let waiting = move || {
        let mut tasks = state.tasks.0.get();
        tasks.retain(|t| t.status == TaskStatus::WaitingApproval && shows(state, &t.project_id));
        tasks.len()
    };
    let count = view! {
        <span class="ember-chip-count" hidden=move || waiting() == 0>
            {move || waiting().to_string()}
        </span>
    };

    view! {
        <div class="ember-chips" role="group" aria-label="Task filters">
            {chip(TaskFilter::All, "All", View::Empty)}
            {chip(TaskFilter::NeedsApproval, "Needs Approval", count)}
            {chip(TaskFilter::Queued, "Queued", View::Empty)}
            {chip(TaskFilter::Running, "Running", View::Empty)}
            {chip(TaskFilter::Done, "Done", View::Empty)}
        </div>
    }
}

/// The tasks to draw: those waiting for a person, or all the others.
fn visible(state: WorkspaceState, waiting: bool) -> Vec<Task> {
    if !state.tasks_loaded.0.get() {
        return Vec::new();
    }
    let filter = state.task_filter.0.get();
    let mut tasks = state.tasks.0.get();
    tasks.retain(|t| {
        filter.matches(t)
            && (t.status == TaskStatus::WaitingApproval) == waiting
            && shows(state, &t.project_id)
    });
    if waiting {
        // Oldest first: a new request goes to the bottom and moves no card.
        tasks.sort_by(|a, b| (requested_at(a), &a.id).cmp(&(requested_at(b), &b.id)));
    }
    tasks
}

fn requested_at(task: &Task) -> DateTime<Utc> {
    task.approval_request
        .as_ref()
        .map_or(task.updated_at, |request| request.requested_at)
}

/// Loading, failure or nothing to show.
fn render_task_status(state: WorkspaceState) -> View {
    bridge::keep_focus_in_place();
    if !state.tasks_loaded.0.get() {
        return skeleton("Loading tasks");
    }
    if state.tasks_failed.0.get() {
        return load_failure("ember-tasks-retry", "Could not load tasks.", move || {
            retry_tasks(state);
        });
    }
    let filter = state.task_filter.0.get();
    let mut tasks = state.tasks.0.get();
    tasks.retain(|t| shows(state, &t.project_id));
    if tasks.iter().any(|t| filter.matches(t)) {
        View::Empty
    } else if let Some(text) = empty_text(state, "has no tasks yet.").filter(|_| tasks.is_empty()) {
        empty_state(icons::TASKS, None, text)
    } else {
        empty_state(icons::TASKS, None, "No tasks match the selected filter.")
    }
}

fn render_approvals(state: WorkspaceState, waiting: Vec<Task>) -> View {
    bridge::keep_focus_in_place();
    render_cards(state, waiting)
}

fn render_others(state: WorkspaceState) -> View {
    bridge::keep_focus_in_place();
    render_cards(state, visible(state, false))
}

fn render_cards(state: WorkspaceState, tasks: Vec<Task>) -> View {
    View::Fragment(
        tasks
            .into_iter()
            .map(|task| render_task_card(state, task))
            .collect(),
    )
}

/// How long pointer clicks are ignored after the cards change places.
const SETTLE_MS: f64 = 800.0;

/// Whether a click on a task button is meant for that task. A pointer may have
/// been aimed at the card that was there a moment ago. `detail` is the click
/// count, which is 0 for the keyboard and assistive technology.
fn accepts_click(detail: i32, now: f64, moved_at: f64) -> bool {
    detail == 0 || now - moved_at >= SETTLE_MS
}

fn note_move(state: WorkspaceState) {
    state.tasks_moved_at.1.set(bridge::now_ms());
}

/// Whether `new` puts other cards, or the same ones elsewhere, than `old`.
fn places_differ(old: &[Task], new: &[Task]) -> bool {
    let places = |list: &[Task]| -> Vec<(String, TaskStatus)> {
        list.iter().map(|t| (t.id.clone(), t.status)).collect()
    };
    places(old) != places(new)
}

/// The first eight characters, as much of an id as people are shown.
pub(super) fn short_id(id: &str) -> &str {
    id.char_indices().nth(8).map_or(id, |(end, _)| &id[..end])
}

/// The task's title with its id, for names that must tell tasks apart.
fn task_name(task: &Task) -> String {
    format!("{} ({})", task.title, task.id)
}

/// A button for a task action. It stays focusable while the action is on its
/// way, and `aria-disabled` says it does nothing until then.
fn action_button(
    state: WorkspaceState,
    task: &Task,
    action: TaskAction,
    class: &'static str,
) -> View {
    let (kind, label, icon) = match action {
        TaskAction::Approve => ("approve", "Approve", Some(icons::CHECK)),
        TaskAction::Reject => ("reject", "Reject", Some(icons::CLOSE)),
        TaskAction::Cancel => ("cancel", "Cancel Task", None),
    };
    let spoken = match action {
        TaskAction::Cancel => "Cancel task",
        _ => label,
    };
    let task_id = task.id.clone();
    let pending_id = task.id.clone();
    let disabled = move || {
        if state
            .task_pending
            .0
            .with(|pending| pending.contains_key(&pending_id))
        {
            "true"
        } else {
            "false"
        }
    };
    el("button")
        .attr("type", "button")
        .attr("id", format!("task-{kind}-{}", task.id))
        .attr("class", class)
        .attr("aria-label", format!("{spoken}: {}", task_name(task)))
        .attr("aria-disabled", disabled)
        .on("click", move |ev: weave::Event| {
            let moved_at = state.tasks_moved_at.0.get_untracked();
            if !accepts_click(bridge::click_count(&ev), bridge::now_ms(), moved_at) {
                return;
            }
            match action {
                TaskAction::Approve => decide_approval(state, task_id.clone(), true),
                TaskAction::Reject => decide_approval(state, task_id.clone(), false),
                TaskAction::Cancel => cancel_task(state, task_id.clone()),
            }
        })
        .child(icon.map_or(View::Empty, outline))
        .child(label)
        .into()
}

fn render_approval_box(state: WorkspaceState, task: &Task) -> View {
    if task.status != TaskStatus::WaitingApproval {
        return View::Empty;
    }
    let Some(request) = task.approval_request.as_ref() else {
        return View::Empty;
    };
    let payload = request.payload.as_ref().map(|p| {
        let pretty = serde_json::to_string_pretty(p).unwrap_or_else(|_| p.to_string());
        view! { <pre class="ember-task-payload" tabindex="0">{pretty}</pre> }
    });
    let field_id = format!("ember-task-comment-{}", task.id);
    let value = state
        .approval_comments
        .0
        .with_untracked(|map| map.get(&task.id).cloned().unwrap_or_default());
    let task_id = task.id.clone();
    let field = text_field(
        TextFieldOptions::new(&field_id, "comment", "Decision comment")
            .value(&value)
            .placeholder("Optional decision comment...")
            .on_input(WeaveHandler::new(move |ev: weave::Event| {
                if let Some(text) = ev.target_value() {
                    let id = task_id.clone();
                    state.approval_comments.1.update(|map| {
                        map.insert(id, text);
                    });
                }
            })),
    );
    let field_name = format!("Decision comment for {}", task_name(task));
    let box_name = format!("Approval for {}", task_name(task));

    view! {
        <div class="ember-approval" role="group" aria-label=box_name>
            <div class="ember-approval-detail">
                <div class="ember-approval-tags">
                    <span class="ember-status ember-status-waiting">
                        {outline(icons::WARNING)}
                        "Approval Required"
                    </span>
                    <span class="ember-approval-action">{request.action_type.clone()}</span>
                </div>
                <p>{request.summary.clone()}</p>
                {payload}
            </div>
            <div class="ember-approval-decision">
                <div role="group" aria-label=field_name>{field}</div>
                <div class="ember-approval-buttons">
                    {action_button(state, task, TaskAction::Approve, "ember-task-btn ember-task-approve")}
                    {action_button(state, task, TaskAction::Reject, "ember-task-btn ember-task-reject")}
                </div>
            </div>
        </div>
    }
}

fn render_task_card(state: WorkspaceState, task: Task) -> View {
    task_card(state, task, false)
}

/// `read_only`: a task of an archived project.
fn task_card(state: WorkspaceState, task: Task, read_only: bool) -> View {
    let waiting = task.status == TaskStatus::WaitingApproval;
    let card_class = if waiting {
        "ember-task ember-task-waiting"
    } else {
        "ember-task"
    };
    let (status_label, status_class) = task_status_badge(task.status);
    let step_text = format!("Steps: {} / {}", task.step_count, task.max_steps);
    // The agents may arrive after the tasks.
    let lease_of = task.clone();
    let lease_text = move || {
        state
            .agents
            .0
            .with(|agents| lease_status(&lease_of, agents))
    };
    let lease_end = match (&task.claimed_by_agent_id, task.lease_expires_at) {
        (Some(_), Some(end)) => time_view(end),
        _ => View::Empty,
    };
    let title_id = format!("task-title-{}", task.id);
    let full_id = task.id.clone();
    let approval = if read_only {
        View::Empty
    } else {
        render_approval_box(state, &task)
    };
    // Before the approve button, on every width.
    let tag = |state| {
        if read_only {
            name_tag(state, &task.project_id)
        } else {
            project_tag(state, &task.project_id)
        }
    };
    let (head_tag, meta_tag) = if waiting {
        (tag(state), View::Empty)
    } else {
        (View::Empty, tag(state))
    };
    let archived = (task.cancel_reason.as_deref() == Some(CANCEL_REASON_PROJECT_ARCHIVED)).then(|| {
        let text = if task.cancelled_while_running {
            "Cancelled because the project was archived. It was running, so the work may have continued."
        } else {
            "Cancelled because the project was archived."
        };
        view! { <p class="ember-task-desc">{text}</p> }
    });
    let cancel = if read_only || task.status.is_terminal() {
        View::Empty
    } else {
        action_button(
            state,
            &task,
            TaskAction::Cancel,
            "ember-task-btn ember-task-cancel",
        )
    };
    let attachments = if task.artifact_ids.is_empty() {
        View::Empty
    } else {
        let links: Vec<View> = task
            .artifact_ids
            .iter()
            .map(|id| {
                let label = format!("Artifact {id}");
                render_attachment_button(state, id.clone(), label.clone(), label)
            })
            .collect();
        view! { <div class="ember-attachments">{links}</div> }
    };
    let result = task.result_summary.map(|summary| {
        view! {
            <p class="ember-task-result">
                <strong>"Result: "</strong>
                <span>{summary}</span>
            </p>
        }
    });
    let error = task.error_msg.map(|message| {
        view! {
            <p class="ember-task-error">
                <strong>"Error: "</strong>
                <span>{message}</span>
            </p>
        }
    });
    let description = if task.description.is_empty() {
        View::Empty
    } else {
        view! { <p class="ember-task-desc">{task.description}</p> }
    };

    view! {
        <article class=card_class>
            <div class="ember-task-head">
                <div class="ember-task-top">
                    <div>
                        <h3 id=title_id tabindex="-1">{task.title}</h3>
                        <span class="ember-task-id" title=full_id>{task.id}</span>
                    </div>
                    <span class=status_class>{status_label}</span>
                </div>
                {description}
                {archived}
                {head_tag}
            </div>
            {approval}
            <div class="ember-task-rest">
                {result}
                {error}
                {attachments}
                <div class="ember-task-meta">
                    {meta_tag}
                    <span>{step_text}</span>
                    <span>{lease_text}{lease_end}</span>
                </div>
                <div class="ember-task-foot">
                    <span class="ember-timestamp">{time_view(task.updated_at)}</span>
                    {cancel}
                </div>
            </div>
        </article>
    }
}

/// Marks the task as busy. `false` if something is already on its way.
fn begin_action(state: WorkspaceState, task_id: &str, action: TaskAction) -> bool {
    if state
        .task_pending
        .0
        .with_untracked(|pending| pending.contains_key(task_id))
    {
        return false;
    }
    state.clear_error();
    state.task_pending.1.update(|pending| {
        pending.insert(task_id.to_owned(), action);
    });
    true
}

fn apply_action(
    state: WorkspaceState,
    task_id: &str,
    action: TaskAction,
    reply: Result<Task, bridge::ApiError>,
) {
    // Signing out clears the pending actions, and their replies with them.
    let expected = state
        .task_pending
        .0
        .with_untracked(|pending| pending.get(task_id) == Some(&action));
    if !expected {
        return;
    }
    let name = state.tasks.0.with_untracked(|list| {
        let short = short_id(task_id);
        list.iter()
            .find(|t| t.id == task_id)
            .map_or_else(|| short.to_owned(), |t| format!("{} ({short})", t.title))
    });
    // The button that was pressed may be gone when the card is drawn again.
    let had_focus = bridge::focused_id().is_some_and(|id| {
        ["approve", "reject", "cancel"]
            .iter()
            .any(|kind| id == format!("task-{kind}-{task_id}"))
    });
    state.task_pending.1.update(|pending| {
        pending.remove(task_id);
    });

    // The card moves, or a message above the list pushes it.
    note_move(state);
    match reply {
        Ok(task) => {
            // Lists asked for before this reply do not know about it.
            state
                .tasks_applied
                .1
                .set(state.tasks_requested.0.get_untracked());
            state.tasks.1.update(|list| {
                if let Some(old) = list.iter_mut().find(|t| t.id == task.id) {
                    *old = task;
                }
            });
            if action != TaskAction::Cancel {
                state.approval_comments.1.update(|map| {
                    map.remove(task_id);
                });
            }
            let done = match action {
                TaskAction::Approve => "Approval granted. Task resumed.",
                TaskAction::Reject => "Approval rejected.",
                TaskAction::Cancel => "Task cancelled.",
            };
            state.set_notice(format!("{done} {name}"));
            load_tasks(state);
            if had_focus {
                bridge::focus(&format!("task-title-{task_id}"));
            }
        }
        Err(err) => {
            let what = match action {
                TaskAction::Approve => "Approval",
                TaskAction::Reject => "Rejection",
                TaskAction::Cancel => "Cancellation",
            };
            // Someone else changed the task first: show where it stands.
            if matches!(err.status, 404 | 409) {
                load_tasks(state);
            }
            state.set_error(format!("{what} failed for {name}: {err}"));
        }
    }
}

fn decide_approval(state: WorkspaceState, task_id: String, approved: bool) {
    let action = if approved {
        TaskAction::Approve
    } else {
        TaskAction::Reject
    };
    if !begin_action(state, &task_id, action) {
        return;
    }
    let comment = state.approval_comments.0.with_untracked(|map| {
        map.get(&task_id)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    });
    let request = DecideApprovalRequest { approved, comment };
    bridge::spawn_local(async move {
        let path = format!("/api/v1/tasks/{task_id}/decide");
        let reply = bridge::api_post::<_, Task>(&path, &request).await;
        apply_action(state, &task_id, action, reply);
    });
}

fn cancel_task(state: WorkspaceState, task_id: String) {
    if !begin_action(state, &task_id, TaskAction::Cancel) {
        return;
    }
    bridge::spawn_local(async move {
        let path = format!("/api/v1/tasks/{task_id}/cancel");
        let reply = bridge::api_post_no_body::<Task>(&path).await;
        apply_action(state, &task_id, TaskAction::Cancel, reply);
    });
}

fn task_status_badge(status: TaskStatus) -> (&'static str, &'static str) {
    match status {
        TaskStatus::Queued => ("Queued", "ember-status ember-status-queued"),
        TaskStatus::Running => ("Running", "ember-status ember-status-running"),
        TaskStatus::WaitingApproval => ("Needs Approval", "ember-status ember-status-waiting"),
        TaskStatus::Completed => ("Completed", "ember-status ember-status-completed"),
        TaskStatus::Failed => ("Failed", "ember-status ember-status-failed"),
        TaskStatus::Cancelled => ("Cancelled", "ember-status ember-status-cancelled"),
    }
}

/// Who holds the task. With a lease, its end follows as a time.
fn lease_status(task: &Task, agents: &[AgentProfile]) -> String {
    let agent = task.claimed_by_agent_id.as_ref().map(|id| {
        agents
            .iter()
            .find(|a| &a.id == id)
            .map_or(id.as_str(), |a| a.slug.as_str())
    });
    match (agent, task.lease_expires_at) {
        (Some(agent), Some(_)) => format!("Leased by {agent} until "),
        (Some(agent), None) => format!("Claimed by {agent}"),
        (None, _) => "Unclaimed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{assert_download_button, sample_task};
    use super::*;
    use crate::bridge::ApiError;

    fn html(view: View) -> String {
        weave::render(view).html
    }

    fn task(id: &str, title: &str, status: TaskStatus) -> Task {
        let mut task = sample_task(status);
        task.id = id.into();
        task.title = title.into();
        if status == TaskStatus::WaitingApproval {
            task.approval_request = Some(ApprovalRequest {
                summary: format!("Approve {title}?"),
                action_type: "deploy.production".into(),
                payload: Some(serde_json::json!({ "build": "1.8.0" })),
                requested_at: task.updated_at,
            });
        }
        task
    }

    fn offline() -> ApiError {
        ApiError {
            status: 0,
            code: "NETWORK".into(),
            message: "request timed out".into(),
        }
    }

    fn loaded(tasks: Vec<Task>) -> WorkspaceState {
        let state = WorkspaceState::new();
        let seq = begin_load(state);
        apply_tasks(state, seq, Ok(tasks));
        state
    }

    /// Everything under the filter bar.
    fn list(state: WorkspaceState) -> String {
        let waiting: Vec<Task> = state
            .tasks
            .0
            .get_untracked()
            .into_iter()
            .filter(|t| t.status == TaskStatus::WaitingApproval)
            .collect();
        [
            html(render_task_status(state)),
            html(render_approvals(state, waiting)),
            html(render_others(state)),
        ]
        .concat()
    }

    /// The opening tag of the element with this id.
    fn tag<'a>(out: &'a str, id: &str) -> &'a str {
        let at = out
            .find(&format!("id=\"{id}\""))
            .unwrap_or_else(|| panic!("no #{id} in {out}"));
        let start = out[..at].rfind('<').unwrap();
        let end = at + out[at..].find('>').unwrap();
        &out[start..end]
    }

    #[test]
    fn the_list_is_a_skeleton_until_the_first_reply() {
        let out = list(WorkspaceState::new());
        assert!(out.contains("ember-skeleton"), "{out}");
        assert!(out.contains("aria-label=\"Loading tasks\""), "{out}");
        assert!(!out.contains("No tasks match"), "{out}");
    }

    #[test]
    fn a_failed_first_load_offers_retry_and_is_not_an_empty_list() {
        let state = WorkspaceState::new();
        let seq = begin_load(state);
        apply_tasks(state, seq, Err(offline()));
        let out = list(state);
        assert!(out.contains("Could not load tasks."), "{out}");
        assert!(out.contains("Retry"), "{out}");
        assert!(!out.contains("No tasks match"), "{out}");
        assert!(!out.contains("ember-skeleton"), "{out}");
        assert!(state.error_banner.0.get_untracked().is_some());
    }

    #[test]
    fn a_failed_reload_keeps_the_loaded_tasks() {
        let state = loaded(vec![task("t1", "Lint branch", TaskStatus::Queued)]);
        let seq = begin_load(state);
        apply_tasks(state, seq, Err(offline()));
        let out = list(state);
        assert!(out.contains("Lint branch"), "{out}");
        assert!(out.contains("Could not load tasks."), "{out}");

        let seq = begin_load(state);
        apply_tasks(state, seq, Ok(Vec::new()));
        let out = list(state);
        assert!(!out.contains("Could not load tasks."), "{out}");
        assert!(out.contains("No tasks match the selected filter."), "{out}");
    }

    #[test]
    fn an_older_reply_does_not_replace_a_newer_one() {
        let state = WorkspaceState::new();
        let old = begin_load(state);
        let new = begin_load(state);
        apply_tasks(state, new, Ok(vec![task("t1", "New", TaskStatus::Running)]));
        apply_tasks(state, old, Ok(vec![task("t1", "Old", TaskStatus::Queued)]));
        apply_tasks(state, old, Err(offline()));
        assert_eq!(state.tasks.0.get_untracked()[0].title, "New");
        assert!(state.error_banner.0.get_untracked().is_none());
        assert!(!list(state).contains("Could not load tasks."));
    }

    #[test]
    fn a_reply_is_used_while_a_newer_load_is_on_its_way() {
        let state = WorkspaceState::new();
        let first = begin_load(state);
        let _second = begin_load(state);
        apply_tasks(state, first, Ok(vec![task("t1", "A", TaskStatus::Queued)]));
        assert!(list(state).contains("task-title-t1"));
    }

    #[test]
    fn approvals_are_separate_from_the_grid_and_follow_the_filter() {
        let state = loaded(vec![
            task("t1", "Running one", TaskStatus::Running),
            task("t2", "Waiting one", TaskStatus::WaitingApproval),
        ]);
        let others = html(render_others(state));
        assert!(others.contains("Running one"), "{others}");
        assert!(!others.contains("Waiting one"), "{others}");

        state.task_filter.1.set(TaskFilter::NeedsApproval);
        assert_eq!(html(render_others(state)), "");
        assert_eq!(html(render_task_status(state)), "");

        state.task_filter.1.set(TaskFilter::Queued);
        let out = html(render_task_status(state));
        assert!(out.contains("No tasks match the selected filter."), "{out}");
    }

    #[test]
    fn filters_show_which_is_on_and_how_many_wait() {
        let state = loaded(vec![task("t1", "Deploy", TaskStatus::WaitingApproval)]);
        state.task_filter.1.set(TaskFilter::Running);
        let out = html(render_task_filters(state));
        assert_eq!(out.matches("aria-pressed=\"true\"").count(), 1, "{out}");
        assert_eq!(out.matches("aria-pressed=\"false\"").count(), 4, "{out}");
        assert!(out.contains("ember-chip-count"), "{out}");
    }

    #[test]
    fn decisions_name_their_task_and_text_stays_text() {
        let mut waiting = task("t1", "<b>Deploy</b>", TaskStatus::WaitingApproval);
        waiting.description = "<img src=x>".into();
        let request = waiting.approval_request.as_mut().unwrap();
        request.summary = "<script>1</script>".into();
        request.payload = Some(serde_json::json!({ "note": "<i>x</i>" }));
        let out = list(loaded(vec![waiting]));
        for tag in ["<b>", "<img", "<script", "<i>"] {
            assert!(!out.contains(tag), "{tag}: {out}");
        }
        for label in ["Approve", "Reject", "Cancel task", "Decision comment for"] {
            let want = format!("aria-label=\"{label}: &lt;b&gt;Deploy&lt;/b&gt; (t1)\"");
            let found = out.contains(&want)
                || out.contains(&format!("{label} &lt;b&gt;Deploy&lt;/b&gt; (t1)"));
            assert!(found, "{label}: {out}");
        }
        assert!(out.contains("Decision comment"), "{out}");
        assert!(out.contains("deploy.production"), "{out}");
    }

    #[test]
    fn finished_tasks_show_their_outcome_and_cannot_be_cancelled() {
        let mut done = task("t1", "Report", TaskStatus::Completed);
        done.result_summary = Some("Three vendors".into());
        done.artifact_ids = vec!["a1".into()];
        let mut failed = task("t2", "Rotate", TaskStatus::Failed);
        failed.error_msg = Some("403".into());
        let out = list(loaded(vec![done, failed]));
        assert!(out.contains("Three vendors"), "{out}");
        assert!(out.contains("ember-task-error"), "{out}");
        assert!(out.contains("Steps: 2 / 15"), "{out}");
        assert!(out.contains("ember-status-completed"), "{out}");
        assert!(out.contains("ember-status-failed"), "{out}");
        assert!(!out.contains("Cancel Task"), "{out}");
        assert_download_button(&out, "Artifact a1");
    }

    #[test]
    fn a_task_takes_one_action_at_a_time() {
        let state = loaded(vec![
            task("t1", "One", TaskStatus::WaitingApproval),
            task("t2", "Two", TaskStatus::WaitingApproval),
        ]);
        assert!(begin_action(state, "t1", TaskAction::Approve));
        assert!(!begin_action(state, "t1", TaskAction::Approve));
        assert!(!begin_action(state, "t1", TaskAction::Reject));
        assert!(!begin_action(state, "t1", TaskAction::Cancel));
        let out = list(state);
        for id in ["task-approve-t1", "task-reject-t1", "task-cancel-t1"] {
            assert!(tag(&out, id).contains("aria-disabled=\"true\""), "{id}");
        }
        for id in ["task-approve-t2", "task-reject-t2", "task-cancel-t2"] {
            assert!(tag(&out, id).contains("aria-disabled=\"false\""), "{id}");
        }
        assert!(begin_action(state, "t2", TaskAction::Cancel));
    }

    #[test]
    fn a_failed_action_leaves_the_task_and_can_be_tried_again() {
        let state = loaded(vec![task("t1", "Deploy", TaskStatus::WaitingApproval)]);
        state
            .approval_comments
            .1
            .update(|m| drop(m.insert("t1".into(), "looks fine".into())));
        assert!(begin_action(state, "t1", TaskAction::Approve));
        apply_action(state, "t1", TaskAction::Approve, Err(offline()));

        assert_eq!(
            state.tasks.0.get_untracked()[0].status,
            TaskStatus::WaitingApproval
        );
        assert!(list(state).contains("value=\"looks fine\""));
        let error = state.error_banner.0.get_untracked().unwrap_or_default();
        assert!(error.contains("Deploy"), "{error}");
        assert!(begin_action(state, "t1", TaskAction::Approve));
    }

    #[test]
    fn a_decision_shows_at_once_and_older_lists_do_not_undo_it() {
        let waiting = task("t1", "Deploy", TaskStatus::WaitingApproval);
        let state = loaded(vec![waiting.clone()]);
        let before = begin_load(state);
        assert!(begin_action(state, "t1", TaskAction::Reject));
        let mut failed = waiting.clone();
        failed.status = TaskStatus::Failed;
        apply_action(state, "t1", TaskAction::Reject, Ok(failed));
        apply_tasks(state, before, Ok(vec![waiting]));

        assert_eq!(state.tasks.0.get_untracked()[0].status, TaskStatus::Failed);
        let notice = state.notice_banner.0.get_untracked().unwrap_or_default();
        assert!(notice.contains("Approval rejected."), "{notice}");
        assert!(notice.contains("Deploy"), "{notice}");
        assert!(state.task_pending.0.get_untracked().is_empty());
    }

    #[test]
    fn approve_and_cancel_say_what_happened() {
        for (action, text) in [
            (TaskAction::Approve, "Approval granted. Task resumed."),
            (TaskAction::Cancel, "Task cancelled."),
        ] {
            let waiting = task("t1", "Deploy", TaskStatus::WaitingApproval);
            let state = loaded(vec![waiting.clone()]);
            assert!(begin_action(state, "t1", action));
            apply_action(state, "t1", action, Ok(waiting));
            let notice = state.notice_banner.0.get_untracked().unwrap_or_default();
            assert!(notice.contains(text), "{notice}");
        }
    }

    #[test]
    fn signing_out_drops_replies_that_are_still_on_their_way() {
        let waiting = task("t1", "Deploy", TaskStatus::WaitingApproval);
        let state = loaded(vec![waiting.clone()]);
        let before = begin_load(state);
        assert!(begin_action(state, "t1", TaskAction::Approve));
        state.tasks.1.set(Vec::new());
        reset_tasks(state);
        apply_tasks(state, before, Ok(vec![waiting.clone()]));
        apply_action(state, "t1", TaskAction::Approve, Ok(waiting));

        assert!(state.tasks.0.get_untracked().is_empty());
        assert!(state.notice_banner.0.get_untracked().is_none());
        assert!(list(state).contains("ember-skeleton"));
    }

    #[test]
    fn the_screen_has_a_labelled_refresh_and_the_filters() {
        let out = html(render_tasks_tab(WorkspaceState::new()));
        assert!(out.contains("aria-label=\"Refresh tasks\""), "{out}");
        assert!(out.contains("aria-label=\"Task filters\""), "{out}");
    }

    #[test]
    fn refresh_shows_the_skeleton_and_retry_keeps_the_list() {
        let state = loaded(vec![task("t1", "Deploy", TaskStatus::Queued)]);
        retry_tasks(state);
        assert!(list(state).contains("Deploy"));
        refresh_tasks(state);
        assert!(list(state).contains("ember-skeleton"));

        let empty = WorkspaceState::new();
        let seq = begin_load(empty);
        apply_tasks(empty, seq, Err(offline()));
        retry_tasks(empty);
        assert!(list(empty).contains("ember-skeleton"));
    }

    #[test]
    fn pressing_a_button_marks_the_task_once() {
        let state = loaded(vec![
            task("t1", "One", TaskStatus::WaitingApproval),
            task("t2", "Two", TaskStatus::Running),
        ]);
        state.set_error("old");
        decide_approval(state, "t1".into(), false);
        cancel_task(state, "t1".into());
        cancel_task(state, "t2".into());
        let pending = state.task_pending.0.get_untracked();
        assert_eq!(pending.get("t1"), Some(&TaskAction::Reject));
        assert_eq!(pending.get("t2"), Some(&TaskAction::Cancel));
        assert!(state.error_banner.0.get_untracked().is_none());
    }

    #[test]
    fn a_conflict_reloads_the_list() {
        let state = loaded(vec![task("t1", "Deploy", TaskStatus::Running)]);
        assert!(begin_action(state, "t1", TaskAction::Cancel));
        let before = state.tasks_requested.0.get_untracked();
        let conflict = ApiError {
            status: 409,
            code: "CONFLICT".into(),
            message: "already finished".into(),
        };
        apply_action(state, "t1", TaskAction::Cancel, Err(conflict));
        assert_eq!(state.tasks_requested.0.get_untracked(), before + 1);
    }

    #[test]
    fn a_lease_names_the_agent_when_it_is_known() {
        let mut claimed = task("t1", "Deploy", TaskStatus::Running);
        claimed.claimed_by_agent_id = Some("id-1".into());
        let state = loaded(vec![claimed]);
        assert!(list(state).contains("Claimed by id-1"));

        state.agents.1.set(vec![AgentProfile {
            id: "id-1".into(),
            project_id: "default".into(),
            name: "Deploy Helper".into(),
            slug: "deploy-helper".into(),
            description: String::new(),
            capabilities: Vec::new(),
            status: AgentStatus::Active,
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
        }]);
        assert!(list(state).contains("Claimed by deploy-helper"));
    }

    #[test]
    fn waiting_tasks_are_oldest_first_so_new_ones_go_to_the_bottom() {
        let at = |id: &str, seconds: i64| {
            let mut t = task(id, id, TaskStatus::WaitingApproval);
            t.approval_request.as_mut().unwrap().requested_at =
                chrono::DateTime::from_timestamp(seconds, 0).unwrap();
            t
        };
        let state = loaded(vec![at("new", 30), at("b", 10), at("a", 10), at("mid", 20)]);
        let ids: Vec<String> = visible(state, true).into_iter().map(|t| t.id).collect();
        assert_eq!(ids, ["a", "b", "mid", "new"]);
    }

    #[test]
    fn pointer_clicks_wait_for_cards_that_just_moved_but_keys_do_not() {
        assert!(!accepts_click(1, 10_500.0, 10_000.0));
        assert!(!accepts_click(2, 10_000.0, 10_000.0));
        assert!(accepts_click(1, 11_000.0, 10_000.0));
        // Enter, Space and assistive technology have no click count.
        assert!(accepts_click(0, 10_000.0, 10_000.0));
    }

    #[test]
    fn cards_that_change_places_are_noted_and_progress_is_not() {
        let one = task("t1", "One", TaskStatus::WaitingApproval);
        let mut two = task("t2", "Two", TaskStatus::Running);
        let state = loaded(vec![one.clone(), two.clone()]);
        let moved = || state.tasks_moved_at.0.get_untracked();
        let apply = |list: Vec<Task>| {
            state.tasks_moved_at.1.set(0.0);
            let seq = begin_load(state);
            apply_tasks(state, seq, Ok(list));
        };

        two.step_count += 1;
        apply(vec![one.clone(), two.clone()]);
        assert!(moved() == 0.0, "progress moves nothing");
        apply(vec![two.clone()]);
        assert!(moved() > 0.0, "a card left");
        apply(vec![two.clone(), one]);
        assert!(moved() > 0.0, "a card arrived");

        state.tasks_moved_at.1.set(0.0);
        assert!(begin_action(state, "t2", TaskAction::Cancel));
        two.status = TaskStatus::Cancelled;
        apply_action(state, "t2", TaskAction::Cancel, Ok(two));
        assert!(moved() > 0.0, "a decision");
    }

    #[test]
    fn the_id_is_shown_short_and_kept_whole_for_readers_and_copying() {
        let id = "834f357e-6230-4c00-b409-8970bb986cbb";
        assert_eq!(short_id(id), "834f357e");
        assert_eq!(short_id("task-1"), "task-1");
        assert_eq!(short_id("任務編號很長很長的一個"), "任務編號很長很長");

        let out = list(loaded(vec![task(id, "Deploy", TaskStatus::Queued)]));
        // The text is the whole id; the stylesheet cuts what is seen.
        let want = format!("<span class=\"ember-task-id\" title=\"{id}\">{id}</span>");
        assert!(out.contains(&want), "{out}");
    }

    #[test]
    fn messages_name_the_task_by_title_and_short_id() {
        let id = "834f357e-6230-4c00-b409-8970bb986cbb";
        let waiting = task(id, "Deploy", TaskStatus::WaitingApproval);
        let state = loaded(vec![waiting.clone()]);
        assert!(begin_action(state, id, TaskAction::Approve));
        apply_action(state, id, TaskAction::Approve, Err(offline()));
        let error = state.error_banner.0.get_untracked().unwrap_or_default();
        assert!(error.contains("Deploy (834f357e)"), "{error}");
        assert!(!error.contains(id), "{error}");

        assert!(begin_action(state, id, TaskAction::Approve));
        apply_action(state, id, TaskAction::Approve, Ok(waiting));
        let notice = state.notice_banner.0.get_untracked().unwrap_or_default();
        assert!(notice.ends_with("Deploy (834f357e)"), "{notice}");
    }

    #[test]
    fn task_and_lease_times_are_time_elements() {
        let state = WorkspaceState::new();
        let mut leased = task("t1", "Deploy", TaskStatus::Running);
        leased.claimed_by_agent_id = Some("bot".into());
        leased.lease_expires_at = Some(leased.updated_at);
        let out = html(render_task_card(state, leased));
        assert!(out.contains("Leased by bot until <time "), "{out}");
        assert_eq!(out.matches("<time ").count(), 2, "{out}");
        assert!(!out.contains("UTC"), "{out}");
    }
}
