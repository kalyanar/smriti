//! Civil dates without std: days since 1970-01-01 to and from (year, month, day), weekdays, local minutes.
//! Times everywhere in this crate are UTC milliseconds; a local time is UTC plus an offset in minutes the
//! caller passes (it owns the time zone database).
pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 3_600_000;
pub const DAY_MS: i64 = 86_400_000;

pub const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
pub const WEEKDAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

/// Days since 1970-01-01 of a civil date (proleptic Gregorian; H. Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day number.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// UTC milliseconds of local midnight starting that civil date.
pub fn local_midnight_ms(y: i64, m: u32, d: u32, offset_min: i32) -> i64 {
    days_from_civil(y, m, d) * DAY_MS - offset_min as i64 * MINUTE_MS
}

/// The local day number of a UTC instant.
pub fn local_day(at_ms: i64, offset_min: i32) -> i64 {
    (at_ms + offset_min as i64 * MINUTE_MS).div_euclid(DAY_MS)
}

/// Minutes since local midnight, 0..1440.
pub fn local_minute(at_ms: i64, offset_min: i32) -> u32 {
    ((at_ms + offset_min as i64 * MINUTE_MS).rem_euclid(DAY_MS) / MINUTE_MS) as u32
}

/// 0 is Monday.
pub fn weekday_of_day(day: i64) -> u32 {
    // 1970-01-01 was a Thursday (3).
    (day + 3).rem_euclid(7) as u32
}

/// `2026-11-01` for a local day.
pub fn iso_date(day: i64) -> alloc::string::String {
    let (y, m, d) = civil_from_days(day);
    alloc::format!("{y:04}-{m:02}-{d:02}")
}

/// `1 Nov 2026`.
pub fn short_date(day: i64) -> alloc::string::String {
    let (y, m, d) = civil_from_days(day);
    let name = MONTHS[(m - 1) as usize];
    let mut s = alloc::string::String::new();
    s.push_str(&alloc::format!("{d} "));
    let mut cap = name[..3].chars();
    if let Some(c) = cap.next() {
        s.extend(c.to_uppercase());
    }
    s.extend(cap);
    s.push_str(&alloc::format!(" {y}"));
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trips() {
        for z in [-1000, 0, 19_000, 20_393, 20_758] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
        }
        assert_eq!(days_from_civil(2026, 1, 1), 20_454);
        assert_eq!(days_from_civil(2026, 11, 1), 20_758);
        assert_eq!(weekday_of_day(20_758), 6); // Sunday
        assert_eq!(short_date(20_758), "1 Nov 2026");
    }
}
