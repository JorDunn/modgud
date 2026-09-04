//! The greeter's centred clock + date (style guide §7 "Greeter": "Wallpaper
//! | Identical to lock plus a user list and a session list ..."). A direct
//! port of saola-lockscreen's `modules::clock` — same stateless-module
//! shape, same minute-aligned `subscription()`, same testability rule:
//! `view` reads `Local::now()` once per render and hands the timestamp to a
//! pure formatting function, so the format is unit-testable without
//! depending on the wall clock or its timezone.
//!
//! # Layout
//!
//! Big centred clock, date on its own line below — `main.rs`'s `Greeter::view`
//! wraps this module's column in the outer `container().center_x(Fill)
//! .center_y(Fill)` that actually centers it on the greeter surface; this
//! module only owns the two lines' layout relative to each other.
//!
//! # Type choices (PLAN.md Stage 3: "lock_clock (168) serif tabular, date at
//! lock_date (22)")
//!
//! - **Clock**: `typography.size.lock_clock` (168px), the display (serif)
//!   face at its `weight.display` — tabular numerals are free (IBM Plex's
//!   lining figures are already fixed-width; see `saola-theme`'s
//!   `docs/decisions/tabular-numerals.md`).
//! - **Date**: `typography.size.lock_date` (22px) — a dedicated token added
//!   to `saola-tokens` specifically so the lockscreen and this greeter agree
//!   on the number rather than each hand-picking one (see that token's own
//!   doc comment: "saola-lockscreen invented 22px locally; the greeter must
//!   match it"). Same display (serif) face as the clock, at `on_ink.
//!   secondary` (de-emphasized, unlike the clock's full-emphasis
//!   `on_ink.primary`) — a quiet companion line, not a second focal point.
//! - **Date format**: `"%a %d %b"` — reused verbatim from the panel's clock
//!   module and the lockscreen's own date line, so all three surfaces agree.

use std::time::Duration;

use chrono::{DateTime, Local, Timelike};
use iced::widget::{column, text};
use iced::{Center, Element};
use saola_theme::convert::{display_font, ColorExt};
use saola_theme::Theme;

/// The clock module's own message type, nested into `main.rs`'s outer
/// `Message` enum as `Message::Clock` — `main.rs` never inspects `Tick`
/// itself; it just unwraps the outer variant and falls through to
/// `Task::none()`, since this module has nothing to store.
#[derive(Debug, Clone)]
pub enum Message {
    Tick,
}

/// Clock module state. Empty: nothing to cache between renders — every
/// render reads the system clock fresh.
pub struct Clock;

impl Clock {
    /// The centred clock + date column. See the module doc comment's
    /// "Layout" and "Type choices" sections for why the two lines are
    /// stacked here, and exactly which tokens each one uses.
    pub fn view(&self, theme: &Theme) -> Element<'_, Message> {
        let now = Local::now();
        column![
            text(format_clock(now))
                .font(display_font(theme))
                .size(theme.typography.size.lock_clock)
                .color(theme.on_ink.primary.into_iced()),
            text(format_date(now))
                .font(display_font(theme))
                .size(theme.typography.size.lock_date)
                .color(theme.on_ink.secondary.into_iced()),
        ]
        .align_x(Center)
        .into()
    }

    /// A tick roughly once a minute, timed to land near the wall-clock
    /// minute boundary. Recomputing the duration fresh from `Local::now()`
    /// on every call is what makes the timer self-correcting, rather than
    /// needing separate first-tick / steady-state phases. The tick carries
    /// no data; its only job is to wake the runtime so `view` re-reads the
    /// clock.
    pub fn subscription(&self) -> iced::Subscription<Message> {
        iced::time::every(duration_until_next_minute()).map(|_instant| Message::Tick)
    }
}

/// Seconds remaining until the next minute boundary (e.g. :37 past the
/// minute returns 23s). Never zero — landing exactly on the boundary rounds
/// up to a full 60s rather than arming a zero-duration timer.
fn duration_until_next_minute() -> Duration {
    let seconds_into_minute = Local::now().second() as u64;
    Duration::from_secs(60 - (seconds_into_minute % 60))
}

/// The big clock line: 24-hour, zero-padded `"HH:MM"`. Pure function of
/// `now` — no `Local::now()` call inside — which is what makes it
/// unit-testable without depending on the system clock or its timezone.
fn format_clock(now: DateTime<Local>) -> String {
    now.format("%H:%M").to_string()
}

/// The date line: short weekday, zero-padded day, short month — identical
/// to the lockscreen's and panel's own date format (`"%a %d %b"`). Pure
/// function of `now`, for the same reason as [`format_clock`].
fn format_date(now: DateTime<Local>) -> String {
    now.format("%a %d %b").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn formats_24_hour_time_with_zero_padding() {
        let now = Local.with_ymd_and_hms(2026, 7, 26, 9, 5, 0).unwrap();
        assert_eq!(format_clock(now), "09:05");
    }

    #[test]
    fn formats_midnight_and_noon() {
        let midnight = Local.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let noon = Local.with_ymd_and_hms(2026, 1, 1, 12, 30, 0).unwrap();
        assert_eq!(format_clock(midnight), "00:00");
        assert_eq!(format_clock(noon), "12:30");
    }

    /// The clock line never carries a date — proves the date line is a
    /// deliberate second element, not a suffix of this one.
    #[test]
    fn clock_line_has_no_date_prefix() {
        let now = Local.with_ymd_and_hms(2026, 7, 26, 14, 5, 0).unwrap();
        assert_eq!(format_clock(now), "14:05");
    }

    #[test]
    fn formats_short_weekday_day_and_month() {
        let now = Local.with_ymd_and_hms(2026, 7, 26, 14, 5, 0).unwrap();
        assert_eq!(format_date(now), "Sun 26 Jul");
    }

    #[test]
    fn pads_single_digit_day() {
        let now = Local.with_ymd_and_hms(2026, 1, 5, 9, 3, 0).unwrap();
        assert_eq!(format_date(now), "Mon 05 Jan");
    }
}
