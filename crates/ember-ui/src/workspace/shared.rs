//! Widgets and formatters used by more than one screen.

use chrono::{DateTime, Utc};
use weave::{View, view};

use super::state::WorkspaceState;
use crate::bridge::{self, encode_uri_component};

/// A button, not a link: the download needs an `Authorization` header.
pub(super) fn render_attachment_button(
    state: WorkspaceState,
    artifact_id: String,
    fallback_name: String,
    label: String,
) -> View {
    view! {
        <button
            type="button"
            class="ember-attachment-link"
            on:click=move |_| download_artifact(state, artifact_id.clone(), fallback_name.clone())
        >
            {label}
        </button>
    }
}

fn download_artifact(state: WorkspaceState, artifact_id: String, fallback_name: String) {
    state.clear_error();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/artifacts/{}", encode_uri_component(&artifact_id));
        if let Err(err) = bridge::api_download(&path, &fallback_name).await {
            state.set_error(format!("Download failed: {err}"));
        }
    });
}

/// Parses a comma-separated string into trimmed, non-empty items.
pub fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Formats a byte count into a human-readable size string.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn format_timestamp(ts: DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d %H:%M UTC").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_parsers_and_formatters_work() {
        assert_eq!(
            parse_csv_list(" search, , code , summarize "),
            vec!["search", "code", "summarize"]
        );
        assert!(parse_csv_list("  ,  ").is_empty());

        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(1024 * 1024 * 3), "3.0 MiB");
    }
}
