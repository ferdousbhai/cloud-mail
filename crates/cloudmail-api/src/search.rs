//! What a search asks for: words, and refinements each provider answers in its own terms (the worker's
//! `/api/threads` parameters, `hey search`'s flags, Gmail's operators, iCloud Mail's `thread/search`).

use chrono::{Local, TimeZone};

use crate::types::ThreadSummary;

/// A kind of attached file, by HEY's names (`hey search --attachment`), which the worker takes too.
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

    /// The file extensions of the kind (none for `Any`): what Gmail's `filename:` is asked for, and what an
    /// iCloud Mail part's name is held to. The worker's `ATTACHMENT_KINDS` (`worker/src/api.ts`) lists the same.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Any => &[],
            Self::Images => &["jpg", "jpeg", "png", "gif", "webp", "heic", "svg", "bmp", "tiff"],
            Self::Pdfs => &["pdf"],
            Self::CalendarInvites => &["ics"],
            Self::Documents => &["doc", "docx", "odt", "rtf", "txt", "md", "pages"],
            Self::Spreadsheets => &["xls", "xlsx", "ods", "csv", "numbers"],
            Self::Presentations => &["ppt", "pptx", "odp", "key"],
            Self::Media => &[
                "mp3", "m4a", "wav", "ogg", "flac", "mp4", "mov", "m4v", "mkv", "webm", "avi",
            ],
            Self::ZipFiles => &["zip", "gz", "tgz", "tar", "7z", "rar"],
        }
    }

    /// Whether a file of this name is of the kind.
    pub fn matches(self, filename: &str) -> bool {
        let name = filename.to_ascii_lowercase();
        self == Self::Any
            || self
                .extensions()
                .iter()
                .any(|e| name.strip_suffix(e).is_some_and(|rest| rest.ends_with('.')))
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    /// Words that must all appear; a linked account reads them in its own syntax (Gmail's operators).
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
    /// The named range `since` and `before` came from (`last_7_days`, …, or a year), which HEY takes as it is.
    pub date: Option<String>,
    /// Only mail after this time (Unix ms).
    pub since: Option<i64>,
    /// Only mail before this time (Unix ms).
    pub before: Option<i64>,
    /// `inbox`, `archive` or `sent`; everywhere but blocked when None.
    pub folder: Option<String>,
    pub attachment: Option<AttachmentKind>,
    pub limit: u32,
}

/// The words of a refinement, without the quotes and brackets that are syntax to a provider.
pub(crate) fn plain_words(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| w.replace(['"', '(', ')', '{', '}'], ""))
        .filter(|w| !w.is_empty())
        .collect()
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
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    pub fn is_refined(&self) -> bool {
        !self.worker_params().is_empty()
    }

    /// Whether a message of this time is within `since` and `before`.
    pub fn in_time(&self, ms: i64) -> bool {
        self.since.is_none_or(|s| ms > s) && self.before.is_none_or(|b| ms < b)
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

/// The smallest of HEY's ranges that holds everything after `since`, when one does.
pub(crate) fn covering_range(since: i64, now_ms: i64) -> Option<&'static str> {
    ["last_7_days", "last_30_days", "last_90_days"]
        .into_iter()
        .find(|r| date_range(r, now_ms).is_some_and(|(start, _)| start.is_some_and(|start| start <= since)))
}

pub fn now_ms() -> i64 {
    Local::now().timestamp_millis()
}

/// What one provider found, and what it could not do as asked (said in the command's summary).
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub threads: Vec<ThreadSummary>,
    pub notes: Vec<String>,
}

impl From<Vec<ThreadSummary>> for Found {
    fn from(threads: Vec<ThreadSummary>) -> Self {
        Self {
            threads,
            notes: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    fn year_of(ms: i64) -> Option<i32> {
        Local.timestamp_millis_opt(ms).single().map(|t| t.year())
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
    fn hey_range_that_covers_a_time() {
        let now = 1_800_000_000_000;
        let day = 86_400_000;
        assert_eq!(covering_range(now - 3 * day, now), Some("last_7_days"));
        assert_eq!(covering_range(now - 20 * day, now), Some("last_30_days"));
        assert_eq!(covering_range(now - 200 * day, now), None);
    }

    #[test]
    fn refinements_are_the_workers_parameters() {
        let q = SearchQuery {
            from: Some("jane".into()),
            subject: Some("  ".into()),
            since: Some(5),
            folder: Some("sent".into()),
            attachment: Some(AttachmentKind::CalendarInvites),
            ..SearchQuery::words("invoice", 25)
        };
        assert_eq!(
            q.worker_params(),
            [
                ("from", "jane".to_string()),
                ("date_since", "5".to_string()),
                ("in", "sent".to_string()),
                ("attachment", "calendar_invites".to_string())
            ]
        );
        assert!(!SearchQuery::words("invoice", 25).is_refined());
        assert!(q.in_time(6) && !q.in_time(5));
    }

    #[test]
    fn attachment_kinds_by_file_name() {
        assert!(AttachmentKind::Pdfs.matches("Invoice.PDF"));
        assert!(!AttachmentKind::Pdfs.matches("notpdf"));
        assert!(AttachmentKind::Images.matches("a.b.jpeg"));
        assert!(AttachmentKind::Any.matches("anything"));
        assert!(!AttachmentKind::ZipFiles.matches("zip"));
    }
}
