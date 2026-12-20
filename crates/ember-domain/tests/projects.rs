//! Project type, name rules and `project_id`. See `docs/design/projects.md`.

use chrono::Utc;
use ember_domain::{
    AgentProfile, ArtifactMeta, DEFAULT_PROJECT_ID, DomainError, MemoryActor, MemoryEntry, Project,
    ProjectStatus, Task, Thread, authorize_memory_put, clean_name,
};
use serde_json::{Value, json};

fn cleaned(raw: &str) -> String {
    clean_name(raw).unwrap_or_else(|err| panic!("{raw:?}: {err}"))
}

fn refused(raw: &str) {
    let result = clean_name(raw);
    assert!(
        matches!(result, Err(DomainError::InvalidInput(_))),
        "{raw:?}: {result:?}"
    );
}

#[test]
fn ordinary_chinese_and_emoji_names_are_kept() {
    for name in ["Atlas website", "行銷網站 🚀", "👨‍👩‍👧‍👦 家庭", "a"] {
        assert_eq!(cleaned(name), name);
    }
}

#[test]
fn spaces_at_both_ends_are_removed() {
    assert_eq!(cleaned("  Atlas  web  "), "Atlas  web");
    assert_eq!(cleaned("\u{3000}行銷\u{3000}"), "行銷");
    // What is removed may hide more spaces.
    assert_eq!(cleaned("\u{202E} Atlas \u{202C}"), "Atlas");
}

#[test]
fn control_characters_are_removed() {
    assert_eq!(cleaned("A\u{0}t\tl\na\u{7f}s\u{85}\r"), "Atlas");
}

#[test]
fn characters_that_change_the_text_direction_are_removed() {
    let marks = [
        '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
        '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    ];
    for mark in marks {
        assert_eq!(cleaned(&format!("{mark}At{mark}las{mark}")), "Atlas");
    }
}

#[test]
fn names_are_normalized_to_nfc() {
    assert_eq!(cleaned("Cafe\u{301}"), "Caf\u{e9}");
    // A removed character must not keep two parts apart.
    assert_eq!(cleaned("Cafe\u{0}\u{301}"), "Caf\u{e9}");
}

#[test]
fn length_is_1_to_64_scalar_values_after_cleaning() {
    for empty in ["", "   ", "\u{202E}\u{7}", " \u{2066} "] {
        refused(empty);
    }
    for unit in ["a", "中", "🚀"] {
        assert_eq!(cleaned(&unit.repeat(64)).chars().count(), 64);
        refused(&unit.repeat(65));
    }
    // 128 scalar values that become 64.
    assert_eq!(cleaned(&"e\u{301}".repeat(64)), "\u{e9}".repeat(64));
    // Spaces at the ends do not count.
    cleaned(&format!("  {}  ", "a".repeat(64)));
}

#[test]
fn a_project_record_round_trips() {
    let now = Utc::now();
    let project = Project {
        id: "p-atlas".into(),
        name: "Atlas".into(),
        slug: "atlas".into(),
        status: ProjectStatus::Active,
        created_by: "uid".into(),
        created_at: now,
        updated_at: now,
        archived_at: None,
        archived_by: None,
        cleanup_pending: false,
        archive_seq: 0,
    };
    let stored = serde_json::to_value(&project).expect("serialize");
    assert_eq!(stored["status"], "active");
    let read: Project = serde_json::from_value(stored).expect("deserialize");
    assert_eq!(read, project);
    assert_eq!(DEFAULT_PROJECT_ID, "default");
}

/// Reads a document stored before projects, then one of another project.
fn check_stored<T>(mut old: Value, project_id: impl Fn(&T) -> &str)
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let read: T = serde_json::from_value(old.clone()).expect("an old document");
    assert_eq!(project_id(&read), "default");

    old["project_id"] = json!("p-atlas");
    let read: T = serde_json::from_value(old).expect("a new document");
    assert_eq!(project_id(&read), "p-atlas");
    let written = serde_json::to_value(&read).expect("serialize");
    assert_eq!(written["project_id"], "p-atlas");
}

#[test]
fn documents_without_a_project_read_as_default() {
    let at = "2026-01-02T03:04:05Z";
    check_stored::<Thread>(
        json!({"id": "t", "title": "t", "status": "open", "created_by": "u",
               "created_at": at, "updated_at": at}),
        |t| &t.project_id,
    );
    check_stored::<Task>(
        json!({"id": "k", "thread_id": "t", "title": "k", "status": "queued", "max_steps": 1,
               "created_by": "u", "created_at": at, "updated_at": at}),
        |t| &t.project_id,
    );
    check_stored::<AgentProfile>(
        json!({"id": "a", "name": "a", "slug": "a", "status": "active", "key_prefix": "emb_",
               "created_at": at, "updated_at": at}),
        |a| &a.project_id,
    );
    check_stored::<MemoryEntry>(
        json!({"id": "m", "scope": "shared", "title": "m", "summary": "m",
               "created_by": "u", "created_at": at, "updated_at": at}),
        |m| &m.project_id,
    );
    check_stored::<ArtifactMeta>(
        json!({"id": "f", "filename": "f", "content_type": "text/plain", "size_bytes": 1,
               "created_by": "u", "created_at": at}),
        |f| &f.project_id,
    );
}

#[test]
fn changing_a_memory_keeps_its_project() {
    let at = "2026-01-02T03:04:05Z";
    let existing: MemoryEntry = serde_json::from_value(json!({
        "id": "m", "project_id": "p-atlas", "scope": "shared", "title": "old", "summary": "old",
        "created_by": "u", "created_at": at, "updated_at": at,
    }))
    .expect("memory");
    let mut change = existing.clone();
    change.project_id = DEFAULT_PROJECT_ID.into();
    change.title = "new".into();

    let stored = authorize_memory_put(&MemoryActor::Human, Some(&existing), change).expect("put");
    assert_eq!(
        (stored.title.as_str(), stored.project_id.as_str()),
        ("new", "p-atlas")
    );
}
