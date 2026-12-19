use thiserror::Error;

/// Errors returned by the `ember` CLI and HTTP client.
#[derive(Debug, Error)]
pub enum CliError {
    #[error("{}", format_api_error(*.status, .code.as_deref(), .message))]
    Api {
        status: u16,
        code: Option<String>,
        message: String,
    },

    #[error("configuration error: {0}")]
    Config(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

fn format_api_error(status: u16, code: Option<&str>, message: &str) -> String {
    match code {
        Some(code) => format!("API error ({status} {code}): {message}"),
        None => format!("API error ({status}): {message}"),
    }
}
