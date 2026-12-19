//! Local and UTC wall-clock helpers using `std::time` and `libc::{localtime_r, mktime}`.

use std::time::{SystemTime, UNIX_EPOCH};

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Current Unix timestamp in milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Broken-down local calendar date and time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub wday: usize,
    pub hour: u32,
    pub minute: u32,
}

impl LocalTime {
    pub fn weekday_abbr(self) -> &'static str {
        WEEKDAYS[self.wday % 7]
    }

    pub fn month_abbr(self) -> &'static str {
        MONTHS[(self.month.saturating_sub(1) as usize) % 12]
    }
}

/// Converts Unix milliseconds to local wall-clock components via `localtime_r`.
pub fn local_from_ms(ms: i64) -> Option<LocalTime> {
    let secs = libc::time_t::try_from(ms.div_euclid(1_000)).ok()?;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: `secs` and `tm` are valid pointers for `localtime_r`.
    let out = unsafe { libc::localtime_r(&raw const secs, tm.as_mut_ptr()) };
    if out.is_null() {
        return None;
    }
    // SAFETY: `localtime_r` returned non-null, initializing `tm`.
    let tm = unsafe { tm.assume_init() };
    let month = u32::try_from(tm.tm_mon + 1).ok()?;
    let day = u32::try_from(tm.tm_mday).ok()?;
    let wday = usize::try_from(tm.tm_wday).ok()?;
    let hour = u32::try_from(tm.tm_hour).ok()?;
    let minute = u32::try_from(tm.tm_min).ok()?;
    Some(LocalTime {
        year: tm.tm_year + 1900,
        month,
        day,
        wday,
        hour,
        minute,
    })
}

/// Unix milliseconds of local midnight on January 1 of `year` (`YYYY-01-01 00:00:00` local time).
pub fn local_year_start_ms(year: i32) -> Option<i64> {
    // SAFETY: zero-initializing a C `struct tm` is valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year.checked_sub(1900)?;
    tm.tm_mon = 0;
    tm.tm_mday = 1;
    tm.tm_hour = 0;
    tm.tm_min = 0;
    tm.tm_sec = 0;
    tm.tm_isdst = -1;
    tm.tm_wday = -1;
    // SAFETY: `tm` is a valid initialized `libc::tm`.
    let secs = unsafe { libc::mktime(&raw mut tm) };
    // `secs == -1` can be a valid timestamp in UTC+ zones for 1970-01-01; `mktime` only fills `tm_wday` on success.
    if tm.tm_wday < 0 {
        return None;
    }
    secs.checked_mul(1_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_year_start_round_trips_through_localtime() {
        for year in [1970, 2000, 2024, 2025, 2026, 2035] {
            let start = local_year_start_ms(year).expect("year start");
            let at = local_from_ms(start).expect("local_from_ms");
            assert_eq!((at.year, at.month, at.day, at.hour, at.minute), (year, 1, 1, 0, 0));
            let before = local_from_ms(start - 1).expect("ms before");
            assert_eq!(before.year, year - 1);
            assert_eq!((before.month, before.day, before.hour, before.minute), (12, 31, 23, 59));
        }
    }

    #[test]
    fn weekday_and_month_abbreviations_match_c_locale() {
        let start = local_year_start_ms(2025).unwrap();
        let at = local_from_ms(start).unwrap();
        assert_eq!(at.weekday_abbr(), "Wed");
        assert_eq!(at.month_abbr(), "Jan");
    }
}
