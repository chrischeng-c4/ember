//! Tasks and approvals screen.

use ember_domain::{DecideApprovalRequest, Task, TaskStatus};
#[cfg(test)]
use ember_domain::ApprovalRequest;
use weave::{View, view};

use super::shared::{format_timestamp, render_attachment_button};
use super::state::{TaskAction, TaskFilter, WorkspaceState};
use crate::bridge;
use crate::reactive::reactive_slot;

pub(super) fn load_tasks(state: WorkspaceState) {
    bridge::spawn_local(async move {
        match bridge::api_get::<Vec<Task>>("/api/v1/tasks").await {
            Ok(list) => state.tasks.1.set(list),
            Err(err) => state.set_error(format!("Failed to load tasks: {err}")),
        }
    });
}

// Stubs for the tests: the behaviour is not written yet.
fn begin_load(_state: WorkspaceState) -> u64 {
    0
}

fn apply_tasks(state: WorkspaceState, _seq: u64, reply: Result<Vec<Task>, bridge::ApiError>) {
    match reply {
        Ok(list) => state.tasks.1.set(list),
        Err(err) => state.set_error(format!("Failed to load tasks: {err}")),
    }
}

fn begin_action(_state: WorkspaceState, _task_id: &str, _action: TaskAction) -> bool {
    true
}

fn apply_action(
    _state: WorkspaceState,
    _task_id: &str,
    _action: TaskAction,
    _reply: Result<Task, bridge::ApiError>,
) {
}

pub(super) fn reset_tasks(_state: WorkspaceState) {}

fn render_task_status(_state: WorkspaceState) -> View {
    View::Empty
}

fn render_approvals(state: WorkspaceState, waiting: Vec<Task>) -> View {
    View::Fragment(
        waiting
            .into_iter()
            .map(|t| render_single_task_card(state, t))
            .collect(),
    )
}

fn render_others(state: WorkspaceState) -> View {
    render_task_cards(state)
}

fn render_task_filters(_state: WorkspaceState) -> View {
    View::Empty
}

pub(super) fn render_tasks_tab(state: WorkspaceState) -> View {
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
}
