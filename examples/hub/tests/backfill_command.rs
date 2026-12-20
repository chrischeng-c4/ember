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
