//! Time as the clients show it: how long ago, and what date and hour.
//!
//! Every client puts a commit's age in a column and a timestamp in a detail
//! pane, and each had grown its own bands and its own calendar. One set of
//! band boundaries and one calendar live here, pure: the caller reads the
//! clock and, for local time, its UTC offset (`gitten_app::clock`), so
//! nothing in here touches the system.

/// Compact relative age, the way a list glances at it: `now`, `5m`, `3h`,
/// `2d`, `4w`, `6mo`, `1y`.
///
/// Pure on purpose: the caller owns what "now" is, and here that caller is
/// the load path and the re-band timer, each of which reads the clock once
/// per pass — a read per row would disagree with itself down the list. A
/// timestamp in the future still reads as `now`: a committer's clock running
/// ahead of ours must not print a minus sign into a column meant to be
/// glanced at. The bands are what the eye already groups — minutes until
/// they stop mattering, hours until a day starts it, days until a week
/// does, then thirty to the month and three hundred sixty-five to the
/// year, each folded with integer division because rough is the point:
/// the alternative is a calendar.
pub fn ago(timestamp: i64, now: i64) -> String {
    let (n, unit) = band(now - timestamp);
    if unit == "now" {
        return "now".to_string();
    }
    format!("{n}{unit}")
}

/// Which band an age falls in — the number the eye reads plus its unit, one
/// pair per band of [`ago`]'s vocabulary. The one home for the
/// boundaries, so the strings the rows draw and the comparison the re-band
/// timer makes cannot drift into two different ideas of "the same band":
/// the timer compares this, integer against integer, and never the strings
/// themselves.
///
/// Pure like [`ago`], and future timestamps read as `now` here too —
/// a negative age is still under the minute band.
pub fn band(age_secs: i64) -> (i64, &'static str) {
    if age_secs < 60 {
        return (0, "now");
    }
    let mins = age_secs / 60;
    if mins < 60 {
        return (mins, "m");
    }
    let hours = mins / 60;
    if hours < 24 {
        return (hours, "h");
    }
    let days = hours / 24;
    if days < 7 {
        return (days, "d");
    }
    if days < 30 {
        return (days / 7, "w");
    }
    if days < 365 {
        return (days / 30, "mo");
    }
    (days / 365, "y")
}

/// A calendar date and time of day, Gregorian, in whatever zone the offset
/// it was made with names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    /// 1 to 12.
    pub month: u32,
    /// 1 to 31.
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

/// Short month names, `MONTHS[civil.month - 1]`.
pub const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `unix` seconds as a date and time `offset` seconds east of UTC. Howard
/// Hinnant's `civil_from_days`: exact for every day count, no table.
pub fn civil(unix: i64, offset: i64) -> Civil {
    let secs = unix + offset;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    Civil {
        year,
        month: month as u32,
        day: day as u32,
        hour: (rem / 3600) as u32,
        minute: (rem % 3600 / 60) as u32,
    }
}

/// `2026-12-20 14:03`: a detail pane's timestamp.
pub fn date_time(unix: i64, offset: i64) -> String {
    let c = civil(unix, offset);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        c.year, c.month, c.day, c.hour, c.minute
    )
}

/// `14:03` when `unix` falls on the same local day as `now`, `Dec 18`
/// otherwise: a log's time column, which only needs the hour for today.
pub fn clock_or_date(unix: i64, now: i64, offset: i64) -> String {
    let (when, today) = (civil(unix, offset), civil(now, offset));
    if (when.year, when.month, when.day) == (today.year, today.month, today.day) {
        format!("{:02}:{:02}", when.hour, when.minute)
    } else {
        format!("{} {}", MONTHS[when.month as usize - 1], when.day)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed "now", so every age under test is a function of seconds alone
    /// — the same purity [`ago`]'s caller hands it a timestamp for.
    const NOW: i64 = 1_700_000_000;

    #[test]
    fn ago_reads_now_for_the_recent_and_the_future_alike() {
        assert_eq!(ago(NOW, NOW), "now");
        assert_eq!(ago(NOW - 59, NOW), "now", "59 seconds is still now");
        assert_eq!(
            ago(NOW + 120, NOW),
            "now",
            "a committer's clock ahead of ours prints no minus sign"
        );
    }

    #[test]
    fn ago_climbs_through_minutes_hours_and_days() {
        assert_eq!(ago(NOW - 60, NOW), "1m", "the minute band opens at 60s");
        assert_eq!(
            ago(NOW - 3_599, NOW),
            "59m",
            "the last minute before an hour"
        );
        assert_eq!(ago(NOW - 3_600, NOW), "1h");
        assert_eq!(ago(NOW - 86_400, NOW), "1d");
        assert_eq!(
            ago(NOW - 6 * 86_400, NOW),
            "6d",
            "the last day inside the week band"
        );
    }

    #[test]
    fn ago_folds_weeks_months_and_years_to_whole_numbers() {
        assert_eq!(
            ago(NOW - 7 * 86_400, NOW),
            "1w",
            "the week band opens at 7d"
        );
        assert_eq!(
            ago(NOW - 29 * 86_400, NOW),
            "4w",
            "the last week inside the month band"
        );
        assert_eq!(
            ago(NOW - 30 * 86_400, NOW),
            "1mo",
            "the month band opens at 30d"
        );
        assert_eq!(
            ago(NOW - 364 * 86_400, NOW),
            "12mo",
            "and `12mo` is four characters wide"
        );
        assert_eq!(
            ago(NOW - 365 * 86_400, NOW),
            "1y",
            "the year band opens at 365d"
        );
        assert_eq!(
            ago(NOW - 800 * 86_400, NOW),
            "2y",
            "past three hundred sixty-five days the calendar stops being consulted"
        );
    }

    #[test]
    fn civil_reads_the_epoch_a_leap_day_and_an_offset() {
        assert_eq!(date_time(0, 0), "1970-01-01 00:00");
        // 2024-02-29 12:34:00 UTC.
        assert_eq!(date_time(1_709_210_040, 0), "2024-02-29 12:34");
        // Two hours east of UTC is the next calendar day at 01:00.
        assert_eq!(date_time(1_709_247_600, 2 * 3600), "2024-03-01 01:00");
        // Before the epoch still lands on a real date.
        assert_eq!(date_time(-86_400, 0), "1969-12-31 00:00");
    }

    #[test]
    fn a_log_shows_the_hour_for_today_and_the_date_before() {
        let now = 1_709_210_040; // 2024-02-29 12:34 UTC
        assert_eq!(clock_or_date(now - 3600, now, 0), "11:34");
        assert_eq!(clock_or_date(now - 86_400, now, 0), "Feb 28");
        // The same instant is "yesterday" or "today" depending on the zone.
        let just_after_midnight_utc = 1_709_164_860; // 2024-02-29 00:01 UTC
        assert_eq!(clock_or_date(just_after_midnight_utc, now, 0), "00:01");
        assert_eq!(clock_or_date(just_after_midnight_utc, now, -3600), "Feb 28");
    }
}
