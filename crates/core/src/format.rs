//! Human-readable numbers, durations and dates.

/// Binary-unit size as Windows shows it: `0 bytes`, `1 byte`, `1.00 KB`, `23.4 MB`, `512 GB`.
/// Three significant digits, truncated like Explorer, so 1023.9 KB never reads `1024 KB`.
pub fn bytes(_value: u64) -> String {
    todo!()
}

/// Exact count with thousands separators: `1,234,567`.
pub fn count(_value: u64) -> String {
    todo!()
}

/// `45.2%`, `<0.1%`, `0%`, `100%`. A zero `total` yields `0%`.
pub fn percent(_part: u64, _total: u64) -> String {
    todo!()
}

/// `0.4 s`, `12 s`, `3 min 05 s`, `1 h 02 min`.
pub fn duration(_value: std::time::Duration) -> String {
    todo!()
}

/// ISO date `2026-03-09` in UTC from Unix seconds (proleptic Gregorian, no dependencies).
pub fn date(_unix_seconds: i64) -> String {
    todo!()
}

/// `today`, `yesterday`, `5 days ago`, `3 months ago`, `2 years ago`; future dates read `today`.
pub fn age(_unix_seconds: i64, _now: i64) -> String {
    todo!()
}
