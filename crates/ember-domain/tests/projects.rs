//! Project type, name rules and `project_id`. See `docs/design/projects.md`.

use chrono::Utc;
use ember_domain::{
    AgentProfile, AgentStatus, ArtifactMeta, DEFAULT_PROJECT_ID, DomainError, MemoryActor,
    MemoryEntry, Project, ProjectStatus, RESERVED_AGENT_SLUGS, Task, Thread, authorize_memory_put,
    clean_name, mention_candidates, mentioned_in_project, project_slug_candidates, same_project,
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
        backfilled_at: None,
        backfill_failed_at: None,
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

#[test]
fn a_name_needs_a_visible_character() {
    for invisible in [
        "\u{200B}",
        "\u{2060}",
        "\u{3164}",
        "\u{FEFF}",
        "\u{00AD}",
        "\u{200D}",
        "\u{FE0F}",
        "\u{115F}",
        "\u{FFA0}",
        "\u{2800}",
        "\u{E0041}",
        "\u{FFF9}",
        "\u{200B} \u{2060}\u{3000}",
    ] {
        refused(invisible);
    }
}

#[test]
fn invisible_parts_of_a_visible_name_are_kept() {
    for name in ["❤️", "👍🏽", "👨‍👩‍👧‍👦", "A\u{200B}B"] {
        assert_eq!(cleaned(name), name);
    }
}

#[test]
fn slugs_come_from_the_name_and_then_the_id() {
    let id = "9c04d1ee-1111-4222-8333-444455556666";
    assert_eq!(
        project_slug_candidates("Atlas website", id),
        [
            "atlas-website",
            "atlas-website-9c04",
            "atlas-website-9c04d1ee"
        ]
    );
    assert_eq!(
        project_slug_candidates("行銷網站 🚀", id),
        [
            "project-9c04d1ee",
            "project-9c04d1ee-9c04",
            "project-9c04d1ee-9c04d1ee"
        ]
    );
    // Reserved: treated like a taken slug.
    for name in ["All", "Default", "General"] {
        let base = name.to_ascii_lowercase();
        assert_eq!(
            project_slug_candidates(name, id),
            [format!("{base}-9c04"), format!("{base}-9c04d1ee")]
        );
    }
    // Cut to 40 characters, without a hyphen at the end.
    let long = format!("{} tail", "a".repeat(39));
    assert_eq!(project_slug_candidates(&long, id)[0], "a".repeat(39));
}

#[test]
fn the_reserved_words_for_agents() {
    assert_eq!(
        RESERVED_AGENT_SLUGS,
        ["all", "everyone", "here", "system", "ember"]
    );
}

/// Old production data may have `null` or an empty text in place of the field.
#[test]
fn a_null_or_empty_project_reads_as_general() {
    let at = "2026-01-02T03:04:05Z";
    let documents = [
        json!({"id": "a", "name": "n", "slug": "s", "status": "active", "key_prefix": "k",
            "created_at": at, "updated_at": at}),
        json!({"id": "t", "title": "T", "status": "open", "created_by": "u",
            "created_at": at, "updated_at": at}),
        json!({"id": "k", "thread_id": "t", "title": "T", "status": "queued", "max_steps": 1,
            "created_by": "u", "created_at": at, "updated_at": at}),
        json!({"id": "m", "scope": "shared", "title": "T", "summary": "s", "created_by": "u",
            "created_at": at, "updated_at": at}),
        json!({"id": "f", "filename": "f", "content_type": "t", "size_bytes": 1,
            "created_by": "u", "created_at": at}),
    ];
    let read = |kind: usize, value: Value| -> Result<String, serde_json::Error> {
        Ok(match kind {
            0 => serde_json::from_value::<AgentProfile>(value)?.project_id,
            1 => serde_json::from_value::<Thread>(value)?.project_id,
            2 => serde_json::from_value::<Task>(value)?.project_id,
            3 => serde_json::from_value::<MemoryEntry>(value)?.project_id,
            _ => serde_json::from_value::<ArtifactMeta>(value)?.project_id,
        })
    };
    for (kind, document) in documents.into_iter().enumerate() {
        for stored in [json!(null), json!("")] {
            let mut document = document.clone();
            document["project_id"] = stored.clone();
            let project = read(kind, document).unwrap_or_else(|err| panic!("{kind}: {err}"));
            assert_eq!(project, DEFAULT_PROJECT_ID, "{kind} {stored}");
        }
    }
}

#[test]
fn one_function_compares_projects() {
    assert!(same_project("p-atlas", "p-atlas"));
    assert!(!same_project("p-atlas", "p-other"));
    assert!(!same_project("p-atlas", DEFAULT_PROJECT_ID));
    // Until P6 a missing project means General, and nothing else.
    assert!(same_project("", DEFAULT_PROJECT_ID));
    assert!(same_project(DEFAULT_PROJECT_ID, ""));
    assert!(!same_project("", "p-atlas"));
}

#[test]
fn the_same_slug_in_two_projects_means_the_agent_of_that_project() {
    let now = Utc::now();
    let agent = |id: &str, project_id: &str| AgentProfile {
        id: id.into(),
        project_id: project_id.into(),
        name: "Twin".into(),
        slug: "twin".into(),
        description: String::new(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        key_prefix: "emb_0000".into(),
        last_polled_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
        mentions_read_at: None,
        machine_id: None,
        created_by: None,
        key_version: None,
    };
    let found = [
        agent("in-general", DEFAULT_PROJECT_ID),
        agent("in-atlas", "p-atlas"),
    ];
    let candidates = mention_candidates("@twin hi");
    for (project, id) in [(DEFAULT_PROJECT_ID, "in-general"), ("p-atlas", "in-atlas")] {
        assert_eq!(
            mentioned_in_project(candidates.clone(), &found, project),
            [("twin".to_owned(), id.to_owned())]
        );
    }
    assert!(mentioned_in_project(candidates, &found, "p-other").is_empty());
}
