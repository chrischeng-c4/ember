//! Tasks and approvals screen.

use ember_domain::{DecideApprovalRequest, Task, TaskStatus};
use weave::{View, view};

use super::shared::{format_timestamp, render_attachment_button};
use super::state::{TaskFilter, WorkspaceState};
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

    #[test]
    fn task_artifacts_are_download_buttons_not_links() {
        let mut task = sample_task(TaskStatus::Completed);
        task.artifact_ids = vec!["a1".into()];
        let view = render_single_task_card(WorkspaceState::new(), task);
        assert_download_button(&weave::render(view).html, "Artifact a1");
    }
}
