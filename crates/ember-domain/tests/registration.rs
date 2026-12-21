//! The fields that came with registration (agent enrollment, section 14.1).

use ember_domain::enrollment::{AuditEvent, Machine};
use ember_domain::{AgentProfile, Task};
use serde_json::{Value, json};

fn agent(extra: Value) -> Value {
    let mut record = json!({
        "id": "a", "name": "n", "slug": "n", "status": "active", "key_prefix": "emb_",
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    });
    record
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    record
}

/// What was stored before E3 has none of the new fields.
#[test]
fn an_older_document_is_read_without_the_new_fields() {
    let old: AgentProfile = serde_json::from_value(agent(json!({}))).unwrap();
    assert_eq!(old.project_id, "default");
    assert!(!old.registration.holds_place && old.registration.accepts_tasks.is_none());
    let text = serde_json::to_value(&old).unwrap();
    for field in [
        "holds_place",
        "dormant_at",
        "key_set_by",
        "revoked_by",
        "accepts_tasks",
    ] {
        assert!(text.get(field).is_none(), "{field}");
    }
    let task: Task = serde_json::from_value(json!({
        "id": "t", "thread_id": "th", "title": "t", "status": "queued", "max_steps": 5,
        "created_by": "uid", "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap();
    assert!(task.started_by_uid.is_none());
    let machine: Machine = serde_json::from_value(json!({
        "id": "m", "name": "n", "owner_uid": "u", "credential_hash": "h",
        "approved_at": "2026-01-01T00:00:00Z", "expires_at": "2026-02-01T00:00:00Z",
        "max_agents": 1,
    }))
    .unwrap();
    assert!(!machine.agents_disabled && machine.agents_total == 0 && machine.today.is_none());
    let event: AuditEvent = serde_json::from_value(json!({
        "id": "e", "at": "2026-01-01T00:00:00Z", "action": "machine_approved",
        "actor": {"kind": "user", "id": "u"}, "machine_id": "m", "credential_prefix": "emm_",
    }))
    .unwrap();
    assert!(event.agent_id.is_none());
}

/// A missing project of a registered agent stays missing.
#[test]
fn a_registered_agent_without_a_project_is_not_in_general() {
    for extra in [
        json!({"machine_id": "m"}),
        json!({"machine_id": "m", "project_id": null}),
    ] {
        let agent: AgentProfile = serde_json::from_value(agent(extra)).unwrap();
        assert_eq!(agent.project_id, "");
    }
}

/// What the server sends, the types of the web UI and the CLI accept.
#[test]
fn the_clients_read_an_agent_and_a_task_with_the_new_fields() {
    let sent = agent(json!({
        "project_id": "p", "machine_id": "m", "created_by": "u", "key_version": 2,
        "accepts_tasks": false, "holds_place": true, "dormant_at": "2026-01-01T00:00:00Z",
        "key_set_by": "owner", "revoked_by": "person", "turned_off": true,
    }));
    let read: AgentProfile = serde_json::from_value(sent).unwrap();
    assert_eq!(read.registration.accepts_tasks, Some(false));
    let again: AgentProfile = serde_json::from_value(serde_json::to_value(&read).unwrap()).unwrap();
    assert_eq!(read, again);
}
