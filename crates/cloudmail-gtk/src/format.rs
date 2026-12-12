//! Dates and sizes as the window shows them, in the language Omarchy is set to. The command line keeps its own fixed
//! English forms (`cloudmail_api::text`), which scripts and agents read; these are for people, and are written again
//! after a switch of language by whatever shows them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use gtk::glib;
use omui::i18n::{format_datetime, format_day_month, format_number, format_time_short};

/// Per-language cache of formatted date/time pieces. `omui::i18n::format_datetime` / `format_time_short` /
/// `format_day_month` open and close a C locale (`newlocale`/`freelocale`) on every call, so caching by
/// `(language, calendar key)` avoids hundreds of libc locale loads per list render while staying live across
/// language switches.
struct DateCache {
    language: String,
    now: Option<(Instant, glib::DateTime)>,
    weekday_fmt: String,
    ymd_fmt: String,
    long_date_fmt: String,
    weekdays: [Option<String>; 8],
    time_short: HashMap<(i32, i32), String>,
    day_month: HashMap<(i32, i32), String>,
    long_date: HashMap<(i32, i32, i32), String>,
}

impl DateCache {
    fn new() -> Self {
        Self {
            language: String::new(),
            now: None,
            weekday_fmt: String::new(),
            ymd_fmt: String::new(),
            long_date_fmt: String::new(),
            weekdays: Default::default(),
            time_short: HashMap::new(),
            day_month: HashMap::new(),
            long_date: HashMap::new(),
        }
    }

    fn sync_language(&mut self) {
        let lang = omui::i18n::language();
        if self.language == lang {
            return;
        }
        self.language = lang;
        self.weekday_fmt = omui::tr("%a");
        self.ymd_fmt = omui::tr("%Y-%m-%d");
        self.long_date_fmt = omui::tr("%a, %b %-d %Y");
        self.weekdays = Default::default();
        self.time_short.clear();
        self.day_month.clear();
        self.long_date.clear();
    }

    fn now_local(&mut self) -> Option<glib::DateTime> {
        if let Some((at, ref dt)) = self.now
            && at.elapsed() < Duration::from_secs(1)
        {
            return Some(dt.clone());
        }
        let dt = glib::DateTime::now_local().ok()?;
        self.now = Some((Instant::now(), dt.clone()));
        Some(dt)
    }

    fn time_short(&mut self, when: &glib::DateTime) -> String {
        let key = (when.hour(), when.minute());
        if let Some(cached) = self.time_short.get(&key) {
            return cached.clone();
        }
        let s = format_time_short(when);
        self.time_short.insert(key, s.clone());
        s
    }

    fn weekday(&mut self, when: &glib::DateTime) -> String {
        let dow = when.day_of_week();
        if let Some(slot) = usize::try_from(dow).ok().and_then(|i| self.weekdays.get(i))
            && let Some(cached) = slot
        {
            return cached.clone();
        }
        let s = format_datetime(when, &self.weekday_fmt);
        if let Ok(i) = usize::try_from(dow)
            && i < self.weekdays.len()
        {
            self.weekdays[i] = Some(s.clone());
        }
        s
    }

    fn day_month(&mut self, when: &glib::DateTime) -> String {
        let key = (when.month(), when.day_of_month());
        if let Some(cached) = self.day_month.get(&key) {
            return cached.clone();
        }
        let s = format_day_month(when);
        self.day_month.insert(key, s.clone());
        s
    }

    fn ymd(&self, when: &glib::DateTime) -> String {
        if self.ymd_fmt == "%Y-%m-%d" {
            let (y, m, d) = when.ymd();
            return format!("{y:04}-{m:02}-{d:02}");
        }
        format_datetime(when, &self.ymd_fmt)
    }

    fn long_date(&mut self, when: &glib::DateTime) -> String {
        let key = when.ymd();
        if let Some(cached) = self.long_date.get(&key) {
            return cached.clone();
        }
        if self.long_date.len() >= 512 {
            self.long_date.clear();
        }
        let s = format_datetime(when, &self.long_date_fmt);
        self.long_date.insert(key, s.clone());
        s
    }
}

thread_local! {
    static CACHE: RefCell<DateCache> = RefCell::new(DateCache::new());
}

/// A time in a list: the time of day for today, the weekday within the last week, the day and month this year, and
/// the whole date before that. The time of day and the day and month are written as the language writes them (a 12- or
/// 24-hour clock, the day before or after the month); the other two are `strftime` formats and are translated.
pub fn short_time(ms: i64) -> String {
    let Some(when) = local(ms) else {
        return String::new();
    };
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.sync_language();
        let Some(now) = cache.now_local() else {
            return String::new();
        };
        let age = now.difference(&when).as_seconds();
        if when.ymd() == now.ymd() {
            cache.time_short(&when)
        } else if (0..6 * 24 * 3600).contains(&age) {
            cache.weekday(&when)
        } else if when.year() == now.year() {
            cache.day_month(&when)
        } else {
            cache.ymd(&when)
        }
    })
}

/// A message's date in full, as its header shows it: the date, and the time of day as the language writes one.
pub fn long_time(ms: i64) -> String {
    let Some(when) = local(ms) else {
        return String::new();
    };
    let (date, time) = CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.sync_language();
        (cache.long_date(&when), cache.time_short(&when))
    });
    omui::tr!("{} at {}", date, time)
}

fn local(ms: i64) -> Option<glib::DateTime> {
    glib::DateTime::from_unix_local(ms.div_euclid(1000)).ok()
}

/// "2 KB", "1.5 MB": the number in the language's digits, the unit as it is everywhere.
pub fn size(bytes: i64) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{} MB", format_number(b / 1024.0 / 1024.0, 1))
    } else if b >= 1024.0 {
        format!("{} KB", format_number(b / 1024.0, 0))
    } else {
        format!("{} B", omui::i18n::format_int(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_numbers_in_the_language_with_their_unit() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1536), "2 KB");
        assert_eq!(size(3 * 1024 * 1024 / 2), "1.5 MB");
    }

    #[test]
    fn a_date_in_full_says_the_year_and_the_time() {
        // 2021-06-15 12:00 UTC: whatever the zone the test runs in, it is that year, and has its minutes.
        let text = long_time(1_623_758_400_000);
        assert!(text.contains("2021"), "{text}");
        assert!(text.contains(':'), "{text}");
        assert!(
            short_time(1_623_758_400_000).starts_with("2021-"),
            "a past year is a whole date"
        );
        assert_eq!(short_time(i64::MAX), "", "no such time");
    }
}
