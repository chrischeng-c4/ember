//! `ember-hub projects backfill`: a one-time job with the settings of the
//! server. See `docs/design/projects.md`, section 8.2.

use std::process::ExitCode;

use chrono::Utc;
use ember_domain::DomainError;
use ember_infra::EmberRuntimeConfig;
use ember_infra::backfill::{
    Args, Options, Report, USAGE, backfill, parse_accept_list, parse_args,
};

/// Runs the command of `args`: `0` on success, `1` on failure, `2` for wrong
/// arguments.
pub async fn run(args: &[String]) -> ExitCode {
    let args = match parse_args(args) {
        Ok(args) => args,
        Err(problem) => {
            eprintln!("{problem}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    // Store errors are logged, not returned.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();

    match execute(&args).await {
        Ok(report) => {
            print!("{}", report.render(args.list));
            for failure in &report.failures {
                eprintln!("failed: {failure}");
            }
            if report.success() {
                println!("result: success");
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            eprintln!("failed: {err}");
            ExitCode::FAILURE
        }
    }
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
