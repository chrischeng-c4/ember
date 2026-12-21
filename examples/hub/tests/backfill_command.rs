//! `ember-hub projects backfill`, as a one-time job runs it.

#[path = "../../../crates/ember-cli/tests/support/run.rs"]
mod run;

use std::io::{BufRead, BufReader};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use ember_infra::{FirestoreRepository, ProjectStore};
use serde_json::{Value, json};

use run::output_within_limit;

/// The executable with only the given settings.
fn command(args: &[&str], vars: &[(&str, &str)]) -> Command {
    let data_dir = std::env::temp_dir().join(format!("ember-hub-test-{}", std::process::id()));
    let mut command = Command::new(env!("CARGO_BIN_EXE_ember-hub"));
    command
        .args(args)
        .env_clear()
        .env("EMBER_LOCAL_DATA_DIR", data_dir)
        .envs(vars.iter().copied());
    command
}

fn hub(args: &[&str], vars: &[(&str, &str)]) -> Output {
    output_within_limit(&mut command(args, vars))
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn wrong_arguments_end_with_2_and_start_no_server() {
    for args in [
        &["projects"][..],
        &["projects", "backfil"],
        &["serve"],
        &["projects", "backfill", "--force"],
        &["projects", "backfill", "--check", "--dry-run"],
        &["projects", "backfill", "--accept-files"],
        &["projects", "backfill", "--check", "--accept-files", "f"],
        &["tasks"],
        &["tasks", "backfill-run"],
        &["tasks", "backfill-runs", "--check"],
        &["tasks", "backfill-runs", "--dry-run", "extra"],
        &["agents"],
        &["agents", "backfill-key"],
        &["agents", "backfill-keys", "--check"],
    ] {
        let output = hub(args, &[]);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(stderr(&output).contains("usage"), "{args:?}");
    }
}

#[test]
fn without_a_database_it_refuses_to_run() {
    for args in [
        &["projects", "backfill"][..],
        &["projects", "backfill", "--check"],
    ] {
        let output = hub(args, &[]);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(
            stderr(&output).contains("EMBER_USE_FIRESTORE"),
            "{}",
            stderr(&output)
        );
    }
}

#[test]
fn backfill_runs_without_a_database_refuses_to_run() {
    for args in [
        &["tasks", "backfill-runs"][..],
        &["tasks", "backfill-runs", "--dry-run"],
    ] {
        let output = hub(args, &[]);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(
            stderr(&output).contains("EMBER_USE_FIRESTORE"),
            "{}",
            stderr(&output)
        );
    }
}

#[test]
fn an_unreadable_accept_list_stops_before_anything() {
    let output = hub(
        &["projects", "backfill", "--accept-files", "/does/not/exist"],
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn without_arguments_the_server_starts() {
    let mut server = command(&[], &[("EMBER_PORT", "0")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("run ember-hub");
    let stdout = BufReader::new(server.stdout.take().expect("stdout"));
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let listens = stdout
            .lines()
            .map_while(Result::ok)
            .any(|line| line.contains("Ember Hub listening"));
        let _ = send.send(listens);
    });
    let listens = receive.recv_timeout(Duration::from_secs(20));
    let _ = server.kill();
    let _ = server.wait();
    assert_eq!(listens, Ok(true));
}

/// A write that the store refuses for another reason than a missing document.
/// Needs the Firestore emulator: `scripts/e2e-emulator.sh` runs it.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_refused_write_fails_the_run_and_leaves_no_success_mark() {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("EMBER_FIRESTORE_DATABASE").unwrap_or("(default)".into());
    let project = format!("demo-hub-{}", std::process::id());
    let repo = FirestoreRepository::connect(project.clone(), &database, Some(&host))
        .await
        .expect("connect");

    // A document just under the size limit of the store (two values, as one
    // has a lower limit of its own): one more field is too much.
    let first = "x".repeat(600_000);
    let mut size = 449_000;
    loop {
        let stored = repo
            .db()
            .fluent()
            .insert()
            .into("memories")
            .document_id("full")
            .object(&json!({"a": first, "s": "x".repeat(size)}))
            .execute::<Value>()
            .await;
        match stored {
            Ok(_) => break,
            Err(err) => assert!(size > 440_000, "{err}"),
        }
        size -= 4;
    }

    let output = hub(
        &["projects", "backfill"],
        &[
            ("FIRESTORE_EMULATOR_HOST", &host),
            ("EMBER_PROJECT_ID", &project),
            ("EMBER_FIRESTORE_DATABASE", &database),
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    // The store's error ends the run; it is not just counted as left over.
    assert!(
        stderr(&output).contains("failed:") && stderr(&output).contains("the store refused"),
        "{}",
        stderr(&output)
    );
    let general = repo
        .get_project("default")
        .await
        .expect("read")
        .expect("General");
    assert_eq!(
        (general.backfilled_at, general.backfill_failed_at),
        (None, None)
    );
}

#[test]
fn backfill_keys_without_a_database_refuses_to_run() {
    for args in [
        &["agents", "backfill-keys"][..],
        &["agents", "backfill-keys", "--dry-run"],
    ] {
        let output = hub(args, &[]);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(
            stderr(&output).contains("EMBER_USE_FIRESTORE"),
            "{}",
            stderr(&output)
        );
    }
}

/// The server with enrollment `on` starts only after the command.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn backfill_keys_of_an_existing_agent_lets_the_server_start() {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("EMBER_FIRESTORE_DATABASE").unwrap_or("(default)".into());
    let nonce = std::time::UNIX_EPOCH.elapsed().expect("clock").as_nanos();
    let project = format!("demo-keys-{}", nonce % 1_000_000_000_000);
    let repo = FirestoreRepository::connect(project.clone(), &database, Some(&host))
        .await
        .expect("connect");
    let hash = "ab".repeat(32);
    let now = "2026-12-01T00:00:00Z";
    for (collection, document) in [
        (
            "agents",
            json!({"id": "old", "name": "Old", "slug": "old", "status": "active",
                   "key_prefix": "emb_", "created_at": now, "updated_at": now}),
        ),
        (
            "agent_secrets",
            json!({"agent_id": "old", "key_hash": hash, "key_prefix": "emb_", "created_at": now}),
        ),
    ] {
        repo.db()
            .fluent()
            .update()
            .in_col(collection)
            .document_id("old")
            .object(&document)
            .execute::<Value>()
            .await
            .expect("seed");
    }
    let vars = [
        ("EMBER_PROJECT_ID", project.as_str()),
        ("FIRESTORE_EMULATOR_HOST", host.as_str()),
        ("EMBER_FIRESTORE_DATABASE", database.as_str()),
        ("EMBER_ENROLLMENT", "on"),
        ("EMBER_HAND_MADE_AGENTS", "on"),
        ("EMBER_CLIENT_IP_FROM_RIGHT", "off"),
    ];

    let refused = hub(&[], &[&vars[..], &[("EMBER_PORT", "0")]].concat());
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    let text = String::from_utf8_lossy(&refused.stdout).into_owned() + &stderr(&refused);
    assert!(text.contains("backfill-keys"), "{text}");

    let dry = hub(&["agents", "backfill-keys", "--dry-run"], &vars);
    assert_eq!(dry.status.code(), Some(0), "{}", stderr(&dry));
    let done = hub(&["agents", "backfill-keys"], &vars);
    assert_eq!(done.status.code(), Some(0), "{}", stderr(&done));
    let out = String::from_utf8_lossy(&done.stdout).into_owned() + &stderr(&done);
    assert!(out.contains("key documents created: 1"), "{out}");
    assert!(!out.contains(&hash), "a hash in the output");

    let mut server = command(&[], &[&vars[..], &[("EMBER_PORT", "0")]].concat())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start");
    let lines = BufReader::new(server.stdout.take().expect("stdout")).lines();
    let (found, listening) = mpsc::channel();
    std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            if line.contains("listening") {
                let _ = found.send(());
            }
        }
    });
    let started = listening.recv_timeout(Duration::from_secs(30));
    let _ = server.kill();
    let _ = server.wait();
    started.expect("the server listens");
}

/// One agent whose key document cannot be read: the command fails, the others
/// get theirs, and the log names no hash.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn backfill_keys_with_an_unreadable_document_fails() {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let database = std::env::var("EMBER_FIRESTORE_DATABASE").unwrap_or("(default)".into());
    let nonce = std::time::UNIX_EPOCH.elapsed().expect("clock").as_nanos();
    let project = format!("demo-bad-{}", nonce % 1_000_000_000_000);
    let repo = FirestoreRepository::connect(project.clone(), &database, Some(&host))
        .await
        .expect("connect");
    let now = "2026-12-01T00:00:00Z";
    let (bad, good) = ("cd".repeat(32), "ef".repeat(32));
    let mut documents = vec![("agent_keys", bad.clone(), json!({ "broken": true }))];
    for (id, hash) in [("bad", &bad), ("good", &good)] {
        documents.push((
            "agents",
            id.to_owned(),
            json!({"id": id, "name": id, "slug": id, "status": "active",
                   "key_prefix": "emb_", "created_at": now, "updated_at": now}),
        ));
        documents.push((
            "agent_secrets",
            id.to_owned(),
            json!({"agent_id": id, "key_hash": hash, "key_prefix": "emb_", "created_at": now}),
        ));
    }
    for (collection, id, document) in &documents {
        repo.db()
            .fluent()
            .update()
            .in_col(collection)
            .document_id(id)
            .object(document)
            .execute::<Value>()
            .await
            .expect("seed");
    }
    let vars = [
        ("EMBER_PROJECT_ID", project.as_str()),
        ("FIRESTORE_EMULATOR_HOST", host.as_str()),
        ("EMBER_FIRESTORE_DATABASE", database.as_str()),
        ("RUST_LOG", "trace"),
    ];
    let done = hub(&["agents", "backfill-keys"], &vars);
    assert_eq!(done.status.code(), Some(1));
    let out = String::from_utf8_lossy(&done.stdout).into_owned() + &stderr(&done);
    assert!(out.contains("key documents created: 1"), "{out}");
    assert!(out.contains("agents that failed: 1"), "{out}");
    assert!(
        !out.contains(&bad) && !out.contains(&good),
        "a hash in the output"
    );
}
