//! Times in the viewer's time zone. See `docs/ui/polish.md`.

use chrono::{DateTime, Datelike, FixedOffset, Utc};
use weave::{View, view};

use crate::bridge;

/// One moment, ready to show.
pub(super) struct TimeText {
    pub(super) short: String,
    pub(super) full: String,
}

/// `offset_at` gives the viewer's offset at a moment: it changes with daylight saving.
pub(super) fn time_text(
    ts: DateTime<Utc>,
    now: DateTime<Utc>,
    offset_at: impl Fn(DateTime<Utc>) -> FixedOffset,
) -> TimeText {
    let offset = offset_at(ts);
    let local = ts.with_timezone(&offset);
    let today = now.with_timezone(&offset_at(now)).date_naive();
    let short = if local.date_naive() == today {
        local.format("%H:%M")
    } else if local.year() == today.year() {
        local.format("%b %-d %H:%M")
    } else {
        local.format("%b %-d, %Y %H:%M")
    };
    TimeText {
        short: short.to_string(),
        full: format!(
            "{} {}",
            local.format("%A, %B %-d, %Y at %H:%M:%S"),
            zone_name(offset)
        ),
    }
}

fn zone_name(offset: FixedOffset) -> String {
    let minutes = offset.local_minus_utc() / 60;
    if minutes == 0 {
        return "GMT".to_owned();
    }
    let sign = if minutes < 0 { '-' } else { '+' };
    let (hours, rest) = (minutes.abs() / 60, minutes.abs() % 60);
    if rest == 0 {
        format!("GMT{sign}{hours}")
    } else {
        format!("GMT{sign}{hours}:{rest:02}")
    }
}

/// The full text alone, for a place that has no room for a time.
pub(super) fn full_time(ts: DateTime<Utc>) -> String {
    time_text(ts, bridge::now(), bridge::utc_offset_at).full
}

/// A `<time>` element: the short text on screen, the full one for hover and screen readers.
pub(super) fn time_view(ts: DateTime<Utc>) -> View {
    let text = time_text(ts, bridge::now(), bridge::utc_offset_at);
    let iso = ts.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let title = text.full.clone();
    view! {
        <time class="ember-time" datetime=iso title=title>
            <span aria-hidden="true">{text.short}</span>
            <span class="ember-sr-only">{text.full}</span>
        </time>
    }
}

/// Writes the short times on the page again: "today" ends at midnight. Only the
/// text changes, so lists, focus and scroll stay as they are.
pub(super) fn refresh_times() {
    bridge::rewrite_times(|datetime| {
        let ts = DateTime::parse_from_rfc3339(datetime).ok()?;
        Some(time_text(ts.to_utc(), bridge::now(), bridge::utc_offset_at).short)
    });
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    fn hours(h: i32) -> FixedOffset {
        FixedOffset::east_opt(h * 3600).unwrap()
    }

    fn short(ts: DateTime<Utc>, now: DateTime<Utc>, offset: i32) -> String {
        time_text(ts, now, |_| hours(offset)).short
    }

    #[test]
    fn today_shows_the_time_only() {
        let now = utc(2026, 12, 19, 12, 0);
        let text = time_text(utc(2026, 12, 19, 9, 58), now, |_| hours(8));
        assert_eq!(text.short, "17:58");
        assert_eq!(text.full, "Saturday, December 19, 2026 at 17:58:00 GMT+8");
    }

    #[test]
    fn the_local_date_decides_what_today_is() {
        let now = utc(2026, 12, 19, 10, 0);
        assert_eq!(short(utc(2026, 12, 18, 17, 22), now, 8), "01:22");
        assert_eq!(short(utc(2026, 12, 18, 17, 22), now, 0), "Dec 18 17:22");
        assert_eq!(short(utc(2026, 12, 19, 3, 0), now, -5), "Dec 18 22:00");
    }

    #[test]
    fn other_days_and_years_add_the_date() {
        let now = utc(2026, 12, 19, 10, 0);
        assert_eq!(short(utc(2026, 1, 5, 4, 7), now, 0), "Jan 5 04:07");
        assert_eq!(
            short(utc(2025, 12, 18, 17, 22), now, 0),
            "Dec 18, 2025 17:22"
        );
        // Already the new year where the viewer is.
        let new_year = utc(2026, 12, 31, 17, 0);
        assert_eq!(
            short(utc(2026, 12, 31, 15, 0), new_year, 8),
            "Dec 31, 2026 23:00"
        );
    }

    #[test]
    fn each_time_has_the_offset_of_its_own_moment() {
        // New York leaves daylight saving at 06:00 UTC on 1 November 2026.
        let change = utc(2026, 11, 1, 6, 0);
        let new_york = |t: DateTime<Utc>| hours(if t < change { -4 } else { -5 });
        let now = utc(2026, 11, 20, 12, 0);
        let before = time_text(utc(2026, 10, 31, 16, 0), now, new_york);
        assert_eq!(before.short, "Oct 31 12:00");
        assert_eq!(before.full, "Saturday, October 31, 2026 at 12:00:00 GMT-4");
        let after = time_text(utc(2026, 11, 2, 16, 0), now, new_york);
        assert_eq!(after.short, "Nov 2 11:00");
        assert!(after.full.ends_with("GMT-5"), "{}", after.full);
    }

    #[test]
    fn offsets_with_minutes_and_utc_are_named() {
        let ts = utc(2026, 12, 19, 0, 0);
        let half = |_| FixedOffset::east_opt(5 * 3600 + 1800).unwrap();
        assert!(time_text(ts, ts, half).full.ends_with("05:30:00 GMT+5:30"));
        assert!(
            time_text(ts, ts, |_| hours(0))
                .full
                .ends_with("00:00:00 GMT")
        );
    }

    #[test]
    fn the_element_carries_the_machine_and_full_times() {
        let out = weave::render(time_view(utc(2025, 1, 2, 3, 4))).html;
        // Server rendering never reads the server's time zone.
        let full = "Thursday, January 2, 2025 at 03:04:00 GMT";
        assert!(out.starts_with("<time "), "{out}");
        assert!(out.contains("datetime=\"2025-01-02T03:04:00Z\""), "{out}");
        assert!(out.contains(&format!("title=\"{full}\"")), "{out}");
        assert!(
            out.contains("aria-hidden=\"true\">Jan 2, 2025 03:04<"),
            "{out}"
        );
        assert!(
            out.contains(&format!("class=\"ember-sr-only\">{full}<")),
            "{out}"
        );
    }
}
