//! The one time rule of the UI: a time of today reads `HH:MM:SS`, any other day
//! `YYYY-MM-DD HH:MM`, and the tooltip carries the full `YYYY-MM-DD HH:MM:SS`. The functions work
//! on date parts, so they run on the host in unit tests; `util` fills the parts from the browser.

/// A local date and time split into its parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Parts {
    fn same_day(&self, other: &Parts) -> bool {
        (self.year, self.month, self.day) == (other.year, other.month, other.day)
    }
}

/// The short text of `at` seen from `now`.
pub fn short(at: &Parts, now: &Parts) -> String {
    if at.same_day(now) {
        format!("{:02}:{:02}:{:02}", at.hour, at.minute, at.second)
    } else {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            at.year, at.month, at.day, at.hour, at.minute
        )
    }
}

/// How long ago something happened, `seconds` before now: `12 s ago`, `3 min ago`, `2 h ago`.
/// `None` from a day on (or for no number), where the time rule above applies instead.
pub fn ago(seconds: f64) -> Option<String> {
    if seconds.is_nan() || seconds >= 86_400.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole = seconds.max(0.0).floor() as u64;
    Some(match whole {
        0 => "just now".to_owned(),
        1..=59 => format!("{whole} s ago"),
        60..=3_599 => format!("{} min ago", whole / 60),
        _ => format!("{} h ago", whole / 3_600),
    })
}

/// The full text of `at`, for tooltips and detail views.
pub fn full(at: &Parts) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        at.year, at.month, at.day, at.hour, at.minute, at.second
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_activity_reads_as_an_age() {
        assert_eq!(ago(0.4), Some("just now".to_owned()));
        assert_eq!(ago(-3.0), Some("just now".to_owned()));
        assert_eq!(ago(12.7), Some("12 s ago".to_owned()));
        assert_eq!(ago(59.9), Some("59 s ago".to_owned()));
        assert_eq!(ago(61.0), Some("1 min ago".to_owned()));
        assert_eq!(ago(3_599.0), Some("59 min ago".to_owned()));
        assert_eq!(ago(7_300.0), Some("2 h ago".to_owned()));
        // From a day on, the time rule applies again.
        assert_eq!(ago(86_400.0), None);
        assert_eq!(ago(f64::NAN), None);
    }

    fn at(day: u32, hour: u32) -> Parts {
        Parts {
            year: 2026,
            month: 11,
            day,
            hour,
            minute: 5,
            second: 9,
        }
    }

    #[test]
    fn today_shows_the_clock_only() {
        assert_eq!(short(&at(28, 14), &at(28, 23)), "14:05:09");
    }

    #[test]
    fn other_days_show_the_date_without_seconds() {
        assert_eq!(short(&at(27, 14), &at(28, 1)), "2026-11-27 14:05");
        let other_year = Parts {
            year: 2025,
            ..at(28, 14)
        };
        assert_eq!(short(&other_year, &at(28, 14)), "2025-11-28 14:05");
    }

    #[test]
    fn the_full_form_has_seconds() {
        assert_eq!(full(&at(3, 4)), "2026-11-03 04:05:09");
    }
}
