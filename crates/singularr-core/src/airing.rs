//! When a date has passed: once its day has ended everywhere, at 12:00 UTC the day after (UTC-12,
//! the last time zone). The one rule for whether an episode has aired (GitHub #12): the server's
//! searches go by it, and so does the episode state the title page reads, so the page offers a
//! search exactly when a press would search. The time is the caller's: nothing here reads a
//! clock.

use chrono::{DateTime, NaiveDate, Utc};

/// A day as TMDB writes it (`2026-12-07`).
pub fn day(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// Whether a day has ended everywhere by `now`: at 12:00 UTC the day after (UTC-12, the last
/// time zone).
pub fn ended(day: NaiveDate, now: DateTime<Utc>) -> bool {
    day.succ_opt()
        .and_then(|next| next.and_hms_opt(12, 0, 0))
        .is_some_and(|end| now.naive_utc() >= end)
}

/// Whether an episode has aired by `now`, from its air date: the date counts as passed once it
/// has ended everywhere, at 12:00 UTC the day after (UTC-12, the last time zone). The season's
/// record gives the date alone (TMDB's); an evening episode in the Americas is not searched
/// before it airs, when only fakes carry its name. No date, or one that does not read, not
/// aired.
pub fn aired(date: Option<&str>, now: DateTime<Utc>) -> bool {
    date.and_then(day).is_some_and(|d| ended(d, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().to_utc()
    }

    /// A date has aired once it has ended everywhere: at 12:00 UTC the next day, never before.
    #[test]
    fn a_date_passes_at_noon_utc_the_day_after() {
        let date = Some("2026-12-07");
        assert!(!aired(date, at("2026-12-07T00:00:00Z")));
        assert!(!aired(date, at("2026-12-08T11:59:59Z")));
        assert!(aired(date, at("2026-12-08T12:00:00Z")));
        assert!(!aired(None, at("2027-01-01T00:00:00Z")));
        assert!(!aired(Some("7 December"), at("2027-01-01T00:00:00Z")));
        // The last day of a year ends in the next one.
        assert!(!aired(Some("2026-12-31"), at("2027-01-01T11:59:59Z")));
        assert!(aired(Some("2026-12-31"), at("2027-01-01T12:00:00Z")));
    }
}
