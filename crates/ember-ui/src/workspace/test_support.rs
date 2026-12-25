//! Fixtures shared by the screen tests.

use chrono::Utc;
use ember_domain::{AgentProfile, AgentStatus, Task, TaskStatus};

pub(super) fn sample_task(status: TaskStatus) -> Task {
    let now = Utc::now();
    Task {
        id: "task-1".into(),
        project_id: "default".into(),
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
        cancel_reason: None,
        cancelled_while_running: false,
        started_by_uid: None,
        created_by: "user-a".into(),
        created_at: now,
        updated_at: now,
    }
}

pub(super) fn assert_download_button(html: &str, label: &str) {
    assert!(html.contains(label), "{html}");
    assert!(
        html.contains("<button type=\"button\" class=\"ember-attachment-link\""),
        "{html}"
    );
    assert!(!html.contains("/api/v1/artifacts"), "{html}");
    assert!(!html.contains("<a "), "{html}");
}

/// An agent with nothing but what every agent has; set the rest with `..`.
pub(super) fn sample_agent() -> AgentProfile {
    let now = Utc::now();
    AgentProfile {
        id: "agent-1".into(),
        project_id: "default".into(),
        name: "Research Bot".into(),
        slug: "research-bot".into(),
        description: String::new(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        key_prefix: "emb_abc".into(),
        last_polled_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
        mentions_read_at: None,
        machine_id: None,
        created_by: None,
        key_version: None,
        registration: Default::default(),
    }
}
