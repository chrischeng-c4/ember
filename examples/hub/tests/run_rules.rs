//! What a browser may do with the records of the connector protocol.
//! `scripts/e2e-emulator.sh` tries the same against the emulator.

const RULES: &str = include_str!("../firestore.rules");

/// The `allow` lines of the block that matches `path`.
fn rules_of(path: &str) -> Vec<&'static str> {
    let start = RULES
        .find(&format!("match /{path} {{"))
        .unwrap_or_else(|| panic!("no rule for {path}"));
    RULES[start..]
        .lines()
        .skip(1)
        .map(str::trim)
        .take_while(|line| *line != "}")
        .collect()
}

#[test]
fn people_read_presence_and_nobody_writes_it() {
    assert_eq!(
        rules_of("agent_presence/{agentId}"),
        ["allow read: if isAllowedHuman();", "allow write: if false;"]
    );
}

#[test]
fn run_records_are_for_the_server_only() {
    assert_eq!(
        rules_of("task_runs/{taskId}"),
        ["allow read, write: if false;"]
    );
}

#[test]
fn people_read_projects_and_nobody_writes_them() {
    assert_eq!(
        rules_of("projects/{projectId}"),
        ["allow read: if isAllowedHuman();", "allow write: if false;"]
    );
    for path in ["project_slugs/{slug}", "project_counters/{counterId}"] {
        assert_eq!(rules_of(path), ["allow read, write: if false;"], "{path}");
    }
}

#[test]
fn key_documents_slugs_and_server_marks_are_for_the_server_only() {
    for path in [
        "agent_keys/{keyHash}",
        "agent_slugs/{slug}",
        "system/{document}",
    ] {
        assert_eq!(rules_of(path), ["allow read, write: if false;"], "{path}");
    }
}
