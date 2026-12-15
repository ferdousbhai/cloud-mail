//! What a search asks for: words, and refinements, which are the worker's `/api/threads` parameters.

use chrono::{Local, TimeZone};

/// A kind of attached file, by the names the worker takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentKind {
    Any,
    Images,
    Pdfs,
    CalendarInvites,
    Documents,
    Spreadsheets,
    Presentations,
    Media,
    ZipFiles,
}

impl AttachmentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Images => "images",
            Self::Pdfs => "pdfs",
            Self::CalendarInvites => "calendar_invites",
            Self::Documents => "documents",
            Self::Spreadsheets => "spreadsheets",
            Self::Presentations => "presentations",
            Self::Media => "media",
            Self::ZipFiles => "zip_files",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    /// Words that must all appear.
    pub words: String,
    /// Sender name or address.
    pub from: Option<String>,
    /// Recipient name or address.
    pub to: Option<String>,
    /// Words in the subject.
    pub subject: Option<String>,
    /// A phrase that must appear as written.
    pub exact: Option<String>,
    /// Words of which at least one must appear.
    pub any: Option<String>,
    /// Words that must not appear.
    pub none: Option<String>,
    /// The named range `since` and `before` came from (`last_7_days`, …, or a year).
    pub date: Option<String>,
    /// Only mail after this time (Unix ms).
    pub since: Option<i64>,
    /// Only mail before this time (Unix ms).
    pub before: Option<i64>,
    /// `inbox`, `archive` or `sent`; everywhere but blocked when None.
    pub folder: Option<String>,
    pub attachment: Option<AttachmentKind>,
    /// Only starred threads.
    pub starred: bool,
    /// Only threads with this label (its name or ID).
    pub label: Option<String>,
    /// Only threads with last activity before this time (Unix ms; thread-level cursor for paging).
    pub page_before: Option<i64>,
    pub limit: u32,
}

impl SearchQuery {
    pub fn words(words: &str, limit: u32) -> Self {
        Self {
            words: words.to_string(),
            limit,
            ..Default::default()
        }
    }

    /// The refinements asked for, as the worker's parameters, in a fixed order.
    pub fn worker_params(&self) -> Vec<(&'static str, String)> {
        let text = |name, v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(|v| (name, v.to_string()))
        };
        [
            text("from", &self.from),
            text("to", &self.to),
            text("subject", &self.subject),
            text("exact", &self.exact),
            text("any", &self.any),
            text("none", &self.none),
            self.since.map(|t| ("date_since", t.to_string())),
            self.before.map(|t| ("date_before", t.to_string())),
            text("in", &self.folder),
            self.attachment.map(|k| ("attachment", k.as_str().to_string())),
            self.starred.then(|| ("starred", "1".to_string())),
            text("label", &self.label),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    pub fn is_refined(&self) -> bool {
        !self.worker_params().is_empty()
    }
}

/// A named date range as `(since, before)` in Unix ms: `last_7_days`, `last_30_days`, `last_90_days`, or a
/// year (`2025`, in local time). None for anything else.
pub fn date_range(value: &str, now_ms: i64) -> Option<(Option<i64>, Option<i64>)> {
    const DAY: i64 = 86_400_000;
    let days = match value {
        "last_7_days" => Some(7),
        "last_30_days" => Some(30),
        "last_90_days" => Some(90),
        _ => None,
    };
    if let Some(days) = days {
        return Some((Some(now_ms - days * DAY), None));
    }
    let year: i32 = value
        .parse()
        .ok()
        .filter(|y| (1970..=9999).contains(y) && value.len() == 4)?;
    let start = |y: i32| {
        Local
            .with_ymd_and_hms(y, 1, 1, 0, 0, 0)
            .earliest()
            .map(|t| t.timestamp_millis())
    };
    // Both bounds are exclusive, as the listing commands' are.
    Some((Some(start(year)? - 1), Some(start(year + 1)?)))
}

pub fn now_ms() -> i64 {
    Local::now().timestamp_millis()
}

/// This computer's time zone by its IANA name (`Europe/Copenhagen`), for dates the worker writes: `TZ`, else where
/// `/etc/localtime` points. None when neither says.
pub fn local_time_zone() -> Option<String> {
    let from_tz = std::env::var("TZ")
        .ok()
        .map(|tz| tz.trim_start_matches(':').to_string());
    let from_link = || {
        std::fs::read_link("/etc/localtime")
            .ok()
            .and_then(|p| zone_of_path(&p.to_string_lossy()))
    };
    from_tz
        .filter(|tz| tz.contains('/') && !tz.starts_with('/'))
        .or_else(from_link)
}

fn zone_of_path(path: &str) -> Option<String> {
    let (_, zone) = path.split_once("zoneinfo/")?;
    let zone = zone.trim_start_matches("posix/").trim_start_matches("right/");
    (!zone.is_empty()).then(|| zone.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    fn year_of(ms: i64) -> Option<i32> {
        Local.timestamp_millis_opt(ms).single().map(|t| t.year())
    }

    #[test]
    fn a_zone_is_read_from_its_file() {
        assert_eq!(
            zone_of_path("/usr/share/zoneinfo/Europe/Copenhagen").as_deref(),
            Some("Europe/Copenhagen")
        );
        assert_eq!(
            zone_of_path("../usr/share/zoneinfo/posix/America/New_York").as_deref(),
            Some("America/New_York")
        );
        assert_eq!(zone_of_path("/etc/localtime"), None);
    }

    #[test]
    fn named_ranges_and_years() {
        let now = 1_800_000_000_000;
        assert_eq!(date_range("last_7_days", now), Some((Some(now - 7 * 86_400_000), None)));
        let (since, before) = date_range("2025", now).unwrap();
        assert_eq!(year_of(since.unwrap() + 1), Some(2025));
        assert_eq!(year_of(before.unwrap() - 1), Some(2025));
        assert_eq!(year_of(before.unwrap()), Some(2026));
        for bad in ["yesterday", "25", "20255", "last_week", ""] {
            assert_eq!(date_range(bad, now), None, "{bad}");
        }
    }

    #[test]
    fn refinements_are_the_workers_parameters() {
        let q = SearchQuery {
            from: Some("jane".into()),
            subject: Some("  ".into()),
            since: Some(5),
            folder: Some("sent".into()),
            attachment: Some(AttachmentKind::CalendarInvites),
            starred: true,
            label: Some("Work".into()),
            ..SearchQuery::words("invoice", 25)
        };
        assert_eq!(
            q.worker_params(),
            [
                ("from", "jane".to_string()),
                ("date_since", "5".to_string()),
                ("in", "sent".to_string()),
                ("attachment", "calendar_invites".to_string()),
                ("starred", "1".to_string()),
                ("label", "Work".to_string())
            ]
        );
        assert!(!SearchQuery::words("invoice", 25).is_refined());
    }
}
