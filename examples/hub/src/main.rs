//! Binary entry point for the Ember Hub server.

use std::process::ExitCode;

#[tokio::main]
async fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if args.is_empty() {
        ember_hub::server::run().await?;
        return Ok(ExitCode::SUCCESS);
    }
    ember_infra::install_crypto_provider();
    Ok(ember_hub::command::run(&args).await)
}
