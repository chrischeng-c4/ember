//! Stroke icons from the design, drawn inline so nothing is fetched.

use weave::{View, view};

const FLAME: &str = "M12 2.5c-1.6 3.4-5 5.4-5 9.7 0 3.4 2.3 6.3 5 7.8 2.7-1.5 5-4.4 5-7.8 \
0-2.6-1.2-4.7-2.7-6.4-.2 1.8-1.2 3-2.1 3.6C13.2 8 12.8 5 12 2.5z";

/// The Ember mark used in the header and on the sign-in card.
pub(super) fn logo() -> View {
    view! {
        <span class="ember-logo" aria-hidden="true">
            <svg viewBox="0 0 24 24" width="22" height="22" fill="currentColor">
                <path d=FLAME/>
            </svg>
        </span>
    }
}

/// A 24px outline icon made of one path.
pub(super) fn outline(path: &'static str) -> View {
    view! {
        <svg class="ember-icon" viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d=path/>
        </svg>
    }
}

pub(super) const THREADS: &str = "M4 5.5A1.5 1.5 0 0 1 5.5 4h13A1.5 1.5 0 0 1 20 5.5v9a1.5 1.5 0 0 1-1.5 1.5H9l-4 4v-4\
A1.5 1.5 0 0 1 4 14.5z";
pub(super) const TASKS: &str =
    "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM8.5 12.2l2.5 2.5 4.5-5";
pub(super) const AGENTS: &str = "M8 8h8a3 3 0 0 1 3 3v5a3 3 0 0 1-3 3H8a3 3 0 0 1-3-3v-5\
a3 3 0 0 1 3-3zM12 4v4M9 13v1.5M15 13v1.5M3 12.5v2M21 12.5v2";
pub(super) const MEMORIES: &str = "M6 4h10.5A1.5 1.5 0 0 1 18 5.5V20l-6-3.5L6 20zM9 8.5h6";
pub(super) const FOLDER: &str = "M3.5 7A1.5 1.5 0 0 1 5 5.5h4.2l2 2.5H19a1.5 1.5 0 0 1 1.5 1.5v8A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5z";
pub(super) const GRID: &str =
    "M4.5 4.5h6v6h-6zM13.5 4.5h6v6h-6zM4.5 13.5h6v6h-6zM13.5 13.5h6v6h-6z";
pub(super) const CHEVRON: &str = "m6 9.5 6 6 6-6";
pub(super) const REFRESH: &str = "M19.5 12a7.5 7.5 0 1 1-2.3-5.4M19.5 4.5v4h-4";
pub(super) const BACK: &str = "m14.5 5-7 7 7 7M8 12h12";
pub(super) const ATTACH: &str = "m20 11.5-8 8a5 5 0 0 1-7-7l8.5-8.5a3.3 3.3 0 0 1 4.7 4.7L9.5 17a1.7 1.7 \
0 0 1-2.4-2.4l7.5-7.5";
pub(super) const SEND: &str = "M4 12 20 4l-4 16-4.5-6zM11.5 14 20 4";
pub(super) const CLOSE: &str = "m6 6 12 12M18 6 6 18";
pub(super) const FILE: &str = "M7 3.5h6.5L18 8v12.5H7zM13.5 3.5V8H18";
pub(super) const COPY: &str = "M9 9h11v11H9zM5 15V5h10";
pub(super) const CHECK: &str = "m5 12.5 4.5 4.5L19 7.5";
pub(super) const WARNING: &str = "M12 4 21 19.5H3zM12 10v4.5M12 17v.2";
pub(super) const KEY: &str =
    "M8 11.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7zm2.5 1 8-8M15.5 7.5l2.5 2.5";
pub(super) const TRASH: &str = "M5 7h14M10 7V4.5h4V7M7 7l1 13h8l1-13M10.5 11v5.5M13.5 11v5.5";

pub(super) const PLUS: &str = "M12 5v14M5 12h14";
pub(super) const EDIT: &str = "M4 20h4L19 9l-4-4L4 16zM13.5 6.5l4 4";
pub(super) const ARCHIVE: &str = "M4 5h16v4H4zM5.5 9v10h13V9M10 13h4";
pub(super) const UNARCHIVE: &str = "M4 5h16v4H4zM5.5 9v10h13V9M12 17v-5m-2.5 2.5L12 12l2.5 2.5";
