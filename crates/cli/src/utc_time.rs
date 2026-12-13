//! The time now, in UTC, written two ways: as part of a name, where it
//! sorts, and as text in the journal of deployments.

use std::time::{SystemTime, UNIX_EPOCH};

/// A moment, to the second, in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtcTime {
    year: u64,
    month: u64,
    day: u64,
    hour: u64,
    minute: u64,
    second: u64,
}

/// The time now, as this machine's clock has it.
pub fn now() -> UtcTime {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    at(seconds)
}

/// The moment a number of seconds after 1 January 1970.
fn at(seconds: u64) -> UtcTime {
    let in_the_day = seconds % 86_400;
    let (year, month, day) = civil_date(seconds / 86_400);
    UtcTime {
        year,
        month,
        day,
        hour: in_the_day / 3600,
        minute: in_the_day % 3600 / 60,
        second: in_the_day % 60,
    }
}

impl UtcTime {
    /// `20261209T073012Z`.
    pub fn for_a_name(self) -> String {
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// `2026-12-09T07:30:12Z`.
    pub fn as_text(self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

/// Whether text is a time as [`UtcTime::as_text`] writes it, of a day the
/// calendar has.
pub fn is_written_as_text(text: &str) -> bool {
    let laid_out = text.len() == 20
        && text.char_indices().all(|(place, character)| match place {
            4 | 7 => character == '-',
            10 => character == 'T',
            13 | 16 => character == ':',
            19 => character == 'Z',
            _ => character.is_ascii_digit(),
        });
    let number = |from: usize, to: usize| {
        text.get(from..to)
            .and_then(|digits| digits.parse::<u64>().ok())
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        number(0, 4),
        number(5, 7),
        number(8, 10),
        number(11, 13),
        number(14, 16),
        number(17, 19),
    ) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    laid_out
        && (1..=12).contains(&month)
        && (1..=days_in_month).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60
}

/// The date of a day counted from 1 January 1970, in the Gregorian
/// calendar (Howard Hinnant's `civil_from_days`, for days after 1970).
fn civil_date(days: u64) -> (u64, u64, u64) {
    let shifted = days.saturating_add(719_468);
    let era = shifted / 146_097;
    let of_era = shifted % 146_097;
    let year_of_era = of_era
        .saturating_sub(of_era / 1460)
        .saturating_add(of_era / 36_524)
        .saturating_sub(of_era / 146_096)
        / 365;
    let day_of_year = of_era.saturating_sub(
        year_of_era
            .saturating_mul(365)
            .saturating_add(year_of_era / 4)
            .saturating_sub(year_of_era / 100),
    );
    let month_from_march = day_of_year.saturating_mul(5).saturating_add(2) / 153;
    let day = day_of_year
        .saturating_sub(month_from_march.saturating_mul(153).saturating_add(2) / 5)
        .saturating_add(1);
    let month = if month_from_march < 10 {
        month_from_march.saturating_add(3)
    } else {
        month_from_march.saturating_sub(9)
    };
    let year = year_of_era
        .saturating_add(era.saturating_mul(400))
        .saturating_add(u64::from(month <= 2));
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_is_said_as_the_calendar_has_it() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(59), (1970, 3, 1));
        assert_eq!(civil_date(11_016), (2000, 2, 29));
        assert_eq!(civil_date(20_796), (2026, 12, 9));
        assert_eq!(civil_date(20_818), (2026, 12, 31));
        assert_eq!(civil_date(20_819), (2027, 1, 1));
    }

    #[test]
    fn a_moment_is_written_both_ways() {
        // 9 December 2026, 07:30:12 UTC.
        let moment = at(1_796_801_412);
        assert_eq!(moment.for_a_name(), "20261209T073012Z");
        assert_eq!(moment.as_text(), "2026-12-09T07:30:12Z");
        assert!(is_written_as_text(&moment.as_text()));
        assert!(!is_written_as_text("2026-12-09 07:30:12Z"));
        assert!(!is_written_as_text("2026-12-09T07:30:12"));
        for impossible in [
            "2026-99-99T99:99:99Z",
            "2026-00-09T07:30:12Z",
            "2026-02-29T07:30:12Z",
            "2026-04-31T07:30:12Z",
            "2026-12-09T24:00:00Z",
            "2026-12-09T07:60:12Z",
            "2026-12-09T07:30:60Z",
        ] {
            assert!(!is_written_as_text(impossible), "{impossible}");
        }
        assert!(is_written_as_text("2028-02-29T00:00:00Z"));
    }
}
