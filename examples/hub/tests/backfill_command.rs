//! `ember-hub projects backfill`, as a one-time job runs it.

#[path = "../../../crates/ember-cli/tests/support/run.rs"]
mod run;

use std::io::{BufRead, BufReader};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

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
