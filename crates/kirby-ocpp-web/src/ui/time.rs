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
