//! Widgets and formatters used by more than one screen.

use chrono::{DateTime, Utc};
use weave::{View, el, view};
use weave_surface::{ButtonAction, ButtonOptions, MaterialSymbol, WeaveHandler, button};

use super::icons::{self, outline};
use super::state::WorkspaceState;
use crate::bridge::{self, ApiError, encode_uri_component};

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
    let session = state.session.0.get_untracked();
    bridge::spawn_local(async move {
        let path = format!("/api/v1/artifacts/{}", encode_uri_component(&artifact_id));
        if let Err(err) = bridge::api_download(&path, &fallback_name).await
            && session == state.session.0.get_untracked()
        {
            state.set_error(format!("Download failed: {err}"));
        }
    });
}

/// What to say when an action fails, with the server's own words after it.
pub(super) fn failure_message(what: &str, err: &ApiError) -> String {
    let why = match err.status {
        403 => "you are not allowed to do this",
        404 => "it no longer exists",
        409 => "it was changed or already exists. Refresh and try again",
        503 if err.code == "BUSY" => "the server is busy. Try again in a moment",
        _ => return format!("{what} failed: {err}"),
    };
    format!("{what} failed: {why}. ({})", err.message)
}

/// The title of a screen, what it is for, and its Refresh button.
pub(super) fn screen_header(
    title: &'static str,
    blurb: &'static str,
    refresh_id: &'static str,
    refresh_label: &'static str,
    refresh: impl Fn() + 'static,
) -> View {
    view! {
        <div class="ember-screen-header">
            <div>
                <h2 id="ember-screen-title" tabindex="-1">{title}</h2>
                <p>{blurb}</p>
            </div>
            <button
                type="button"
                id=refresh_id
                class="ember-screen-icon"
                aria-label=refresh_label
                title=refresh_label
                on:click=move |_| refresh()
            >
                {outline(icons::REFRESH)}
            </button>
        </div>
    }
}

/// The phone button that opens a form dialog.
pub(super) fn new_button(
    dialog_id: &'static str,
    id: &'static str,
    label: &'static str,
    first_field: &'static str,
) -> View {
    let open = button(
        ButtonOptions::new(
            id,
            label,
            ButtonAction::Command(WeaveHandler::new(move |_| {
                bridge::show_modal(dialog_id);
                bridge::focus(first_field);
            })),
        )
        .leading_icon(MaterialSymbol::Add),
    )
    .unwrap_or(View::Empty);
    view! { <div class="ember-screen-new">{open}</div> }
}

/// A form that sits in the page on wide screens and fills the screen on phones.
/// One element serves both, so the field ids stay unique.
pub(super) fn form_dialog(
    id: &'static str,
    close_id: &'static str,
    opener_id: &'static str,
    title: &'static str,
    body: View,
) -> View {
    let close = view! {
        <button
            type="button"
            id=close_id
            class="ember-screen-icon ember-form-close"
            aria-label="Close"
            on:click=move |_| bridge::close_modal(id)
        >
            {outline(icons::CLOSE)}
        </button>
    };
    el("dialog")
        .attr("id", id)
        .attr("class", "ember-form-dialog")
        .attr("aria-label", title)
        .on("close", move |_| {
            // The event comes late: a new key may already have the focus.
            if bridge::focused_id().as_deref() != Some("ember-key-copy") {
                bridge::focus(opener_id);
            }
        })
        .child(view! {
            <div class="ember-form-bar">
                {close}
                <h3>{title}</h3>
            </div>
        })
        .child(body)
        .into()
}

/// A message inside a form: a full-screen form covers the banners.
pub(super) fn form_alert(message: Option<String>) -> View {
    match message {
        Some(text) => view! { <p class="ember-form-alert" role="alert">{text}</p> },
        None => View::Empty,
    }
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
