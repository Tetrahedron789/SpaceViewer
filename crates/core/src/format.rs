//! Human-readable numbers, durations and dates.

/// Binary-unit size as Windows shows it: `0 bytes`, `1 byte`, `1.00 KB`, `23.4 MB`, `512 GB`.
/// Three significant digits, truncated like Explorer, so 1023.9 KB never reads `1024 KB`.
pub fn bytes(value: u64) -> String {
    const UNITS: [&str; 6] = ["KB", "MB", "GB", "TB", "PB", "EB"];
    if value < 1024 {
        return format!("{value} byte{}", if value == 1 { "" } else { "s" });
    }
    let power = value.ilog2() / 10;
    let unit = UNITS[power as usize - 1];
    let shift = 10 * power;
    let whole = value >> shift;
    let hundredths = ((u128::from(value) * 100) >> shift) % 100;
    match whole {
        0..10 => format!("{whole}.{hundredths:02} {unit}"),
        10..100 => format!("{whole}.{} {unit}", hundredths / 10),
        _ => format!("{whole} {unit}"),
    }
}

/// Exact count with thousands separators: `1,234,567`.
pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// `45.2%`, `<0.1%`, `0%`, `100%`. A zero `total` yields `0%`.
pub fn percent(part: u64, total: u64) -> String {
    let (part, total) = (u128::from(part), u128::from(total));
    if part == 0 || total == 0 {
        "0%".into()
    } else if part >= total {
        "100%".into()
    } else if part * 1000 < total {
        "<0.1%".into()
    } else {
        // Anything short of everything must not round up to 100%.
        let tenths = ((part * 2000 + total) / (total * 2)).min(999);
        format!("{}.{}%", tenths / 10, tenths % 10)
    }
}

/// `0.4 s`, `12 s`, `3 min 05 s`, `1 h 02 min`.
pub fn duration(value: std::time::Duration) -> String {
    let seconds = value.as_secs();
    match seconds {
        0..10 => format!("{seconds}.{} s", value.subsec_millis() / 100),
        10..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {:02} s", seconds / 60, seconds % 60),
        _ => format!("{} h {:02} min", seconds / 3600, seconds / 60 % 60),
    }
}

/// ISO date `2026-03-09` in UTC from Unix seconds (proleptic Gregorian, no dependencies).
pub fn date(unix_seconds: i64) -> String {
    let (year, month, day) = civil(unix_seconds.div_euclid(DAY));
    let sign = if year < 0 { "-" } else { "" };
    format!("{sign}{:04}-{month:02}-{day:02}", year.abs())
}

/// `today`, `yesterday`, `5 days ago`, `3 months ago`, `2 years ago`; future dates read `today`.
pub fn age(unix_seconds: i64, now: i64) -> String {
    let (then, today) = (unix_seconds.div_euclid(DAY), now.div_euclid(DAY));
    let ago = |count: i64, unit: &str| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count} {unit}{plural} ago")
    };
    let days = today - then;
    match days {
        ..=0 => return "today".into(),
        1 => return "yesterday".into(),
        _ => {}
    }
    let (from, to) = (civil(then), civil(today));
    let months = (to.0 - from.0) * 12 + (to.1 - from.1) - i64::from(to.2 < from.2);
    match months {
        ..=0 => ago(days, "day"),
        1..12 => ago(months, "month"),
        _ => ago(months / 12, "year"),
    }
}

const DAY: i64 = 86_400;

/// Year, month and day of a day number counted from 1970-01-01.
///
/// Works in 400-year eras of years starting in March, so that leap days come last.
fn civil(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = (shifted_month + 2) % 12 + 1;
    let year = era * 400 + year_of_era + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn sizes() {
        for (value, expected) in [
            (0, "0 bytes"),
            (1, "1 byte"),
            (2, "2 bytes"),
            (999, "999 bytes"),
            (1023, "1023 bytes"),
            (1024, "1.00 KB"),
            (1340, "1.30 KB"),
            (10_239, "9.99 KB"),
            (10_240, "10.0 KB"),
            (23_506, "22.9 KB"),
            (102_399, "99.9 KB"),
            (102_400, "100 KB"),
            (1_048_575, "1023 KB"),
            (1_048_576, "1.00 MB"),
            (2_400_016, "2.28 MB"),
            (512 << 30, "512 GB"),
            ((1 << 40) - 1, "1023 GB"),
            (1 << 40, "1.00 TB"),
            (1 << 50, "1.00 PB"),
            (1 << 60, "1.00 EB"),
            (u64::MAX, "15.9 EB"),
        ] {
            assert_eq!(bytes(value), expected);
        }
    }

    #[test]
    fn counts() {
        for (value, expected) in [
            (0, "0"),
            (999, "999"),
            (1000, "1,000"),
            (12_345, "12,345"),
            (1_234_567, "1,234,567"),
            (u64::MAX, "18,446,744,073,709,551,615"),
        ] {
            assert_eq!(count(value), expected);
        }
    }

    #[test]
    fn percentages() {
        for (part, total, expected) in [
            (0, 0, "0%"),
            (5, 0, "0%"),
            (0, 5, "0%"),
            (5, 5, "100%"),
            (6, 5, "100%"),
            (452, 1000, "45.2%"),
            (1, 2, "50.0%"),
            (2, 3, "66.7%"),
            (1, 1000, "0.1%"),
            (1, 1001, "<0.1%"),
            (1, u64::MAX, "<0.1%"),
            (99_999, 100_000, "99.9%"),
            (u64::MAX - 1, u64::MAX, "99.9%"),
        ] {
            assert_eq!(percent(part, total), expected, "{part}/{total}");
        }
    }

    #[test]
    fn durations() {
        for (millis, expected) in [
            (0, "0.0 s"),
            (449, "0.4 s"),
            (9_999, "9.9 s"),
            (12_900, "12 s"),
            (59_999, "59 s"),
            (60_000, "1 min 00 s"),
            (185_000, "3 min 05 s"),
            (3_599_999, "59 min 59 s"),
            (3_720_000, "1 h 02 min"),
            (360_000_000, "100 h 00 min"),
        ] {
            assert_eq!(duration(Duration::from_millis(millis)), expected);
        }
        duration(Duration::MAX);
    }

    #[test]
    fn dates() {
        for (seconds, expected) in [
            (0, "1970-01-01"),
            (-1, "1969-12-31"),
            (86_399, "1970-01-01"),
            (86_400, "1970-01-02"),
            (951_782_400, "2000-02-29"),
            (951_868_800, "2000-03-01"),
            (1_709_164_800, "2024-02-29"),
            (1_773_014_400, "2026-03-09"),
            (4_107_542_400, "2100-03-01"),
            (4_107_542_399, "2100-02-28"),
            (i64::from(u32::MAX), "2106-02-07"),
            (-11_644_473_600, "1601-01-01"),
            (-62_135_596_800, "0001-01-01"),
            (-62_135_596_801, "0000-12-31"),
            (-62_167_219_201, "-0001-12-31"),
        ] {
            assert_eq!(date(seconds), expected, "{seconds}");
        }
        date(i64::MIN);
        date(i64::MAX);
    }

    #[test]
    fn consecutive_days_are_consecutive() {
        let length = |year: i64, month| match month {
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        let mut previous = civil(-200_000);
        for day in -199_999..200_000 {
            let (year, month, date) = previous;
            previous = civil(day);
            let expected = if date < length(year, month) {
                (year, month, date + 1)
            } else if month < 12 {
                (year, month + 1, 1)
            } else {
                (year + 1, 1, 1)
            };
            assert_eq!(previous, expected);
        }
    }

    #[test]
    fn ages() {
        let now = 1_773_014_400 + 3600; // 2026-03-09 01:00
        let days = |count: i64| now - count * DAY;
        for (then, expected) in [
            (now, "today"),
            (now + 10 * DAY, "today"),
            (now - 3601, "yesterday"),
            (days(1), "yesterday"),
            (days(2), "2 days ago"),
            (days(5), "5 days ago"),
            (days(27), "27 days ago"),
            (days(28), "1 month ago"),
            (days(90), "3 months ago"),
            (days(364), "11 months ago"),
            (days(365), "1 year ago"),
            (days(730), "2 years ago"),
            (0, "56 years ago"),
        ] {
            assert_eq!(age(then, now), expected);
        }
        age(i64::MIN, i64::MAX);
        age(i64::MAX, i64::MIN);
    }
}
