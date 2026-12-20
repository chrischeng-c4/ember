//! One-time jobs with the settings of the server: `ember-hub agents backfill-keys`
//! (`docs/design/agent-enrollment.md`, section 5.2), `ember-hub projects backfill`
//! (`docs/design/projects.md`, section 8.2) and `ember-hub tasks backfill-runs`
//! (`docs/design/agent-connector-protocol.md`, section 16.1).

use std::process::ExitCode;

use chrono::Utc;
use ember_domain::DomainError;
use ember_infra::backfill::{
    Args, Options, Report, USAGE, backfill, parse_accept_list, parse_args,
};
use ember_infra::log_redact::RedactHashes;
use ember_infra::{EmberRuntimeConfig, key_backfill, run_backfill};

/// Runs the command of `args`: `0` on success, `1` on failure, `2` for wrong
/// arguments.
pub async fn run(args: &[String]) -> ExitCode {
    let command = match args.split_first() {
        Some((first, rest)) if first == "agents" => {
            key_backfill::parse_args(rest).map(|dry_run| Command::Keys { dry_run })
        }
        Some((first, rest)) if first == "tasks" => {
            run_backfill::parse_args(rest).map(|dry_run| Command::Runs { dry_run })
        }
        _ => parse_args(args).map(Command::Projects),
    };
    let command = match command {
        Ok(command) => command,
        Err(problem) => {
            eprintln!(
                "{problem}\n{USAGE}\n{}\n{}",
                run_backfill::USAGE,
                key_backfill::USAGE
            );
            return ExitCode::from(2);
        }
    };
    // Store errors are logged, not returned.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(|| RedactHashes(std::io::stderr()))
        .try_init();

    let done = match command {
        Command::Projects(args) => projects_backfill(&args).await,
        Command::Runs { dry_run } => backfill_runs(dry_run).await,
        Command::Keys { dry_run } => backfill_keys(dry_run).await,
    };
    match done {
        Ok(true) => {
            println!("result: success");
            ExitCode::SUCCESS
        }
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("failed: {err}");
            ExitCode::FAILURE
        }
    }
}

enum Command {
    Projects(Args),
    Runs { dry_run: bool },
    Keys { dry_run: bool },
}

/// Prints the report. `false` if something is left.
async fn projects_backfill(args: &Args) -> Result<bool, DomainError> {
    let report = execute(args).await?;
    print!("{}", report.render(args.list));
    for failure in &report.failures {
        eprintln!("failed: {failure}");
    }
    Ok(report.success())
}

async fn backfill_runs(dry_run: bool) -> Result<bool, DomainError> {
    let repo = EmberRuntimeConfig::from_env()?.build_command_repo().await?;
    let report = run_backfill::backfill_runs(&repo, dry_run, Utc::now()).await?;
    print!("{}", report.render());
    Ok(true)
}

/// Prints the report. `false` if the mark could not be set.
async fn backfill_keys(dry_run: bool) -> Result<bool, DomainError> {
    let repo = EmberRuntimeConfig::from_env()?.build_command_repo().await?;
    let report = key_backfill::backfill_keys(&repo, dry_run, Utc::now()).await?;
    print!("{}", report.render());
    if !report.success() {
        eprintln!(
            "failed: {} agents are left",
            report.missing + report.failures
        );
    }
    Ok(report.success())
}

async fn execute(args: &Args) -> Result<Report, DomainError> {
    let mut options = Options::new(args.mode);
    if let Some(path) = &args.accept_files {
        let text = std::fs::read_to_string(path)
            .map_err(|e| DomainError::InvalidInput(format!("read the accept list: {e}")))?;
        options.accept = parse_accept_list(&text)?;
    }
    let (store, files) = EmberRuntimeConfig::from_env()?.build_backfill().await?;
    backfill(store.as_ref(), files.as_ref(), &options, Utc::now()).await
}
