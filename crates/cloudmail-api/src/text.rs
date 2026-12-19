use std::path::PathBuf;

use crate::Address;
use crate::clock::{self, LocalTime};

/// Snapshot of local time so formatting a list of timestamps only asks the system clock once.
#[derive(Clone, Copy)]
pub struct Clock {
    now_ms: i64,
    now_local: Option<LocalTime>,
}

impl Clock {
    pub fn now() -> Self {
        let now_ms = clock::now_ms();
        Self {
            now_ms,
            now_local: clock::local_from_ms(now_ms),
        }
    }

    pub fn short_time(self, ms: i64) -> String {
        short_time_at(ms, self.now_ms, self.now_local)
    }
}

pub fn short_time(ms: i64) -> String {
    Clock::now().short_time(ms)
}

fn short_time_at(ms: i64, now_ms: i64, now_local: Option<LocalTime>) -> String {
    let (Some(t), Some(now)) = (clock::local_from_ms(ms), now_local) else {
        return String::new();
    };
    let age_secs = now_ms.saturating_sub(ms) / 1_000;
    if (t.year, t.month, t.day) == (now.year, now.month, now.day) {
        format!("{:02}:{:02}", t.hour, t.minute)
    } else if (0..6 * 86_400).contains(&age_secs) {
        t.weekday_abbr().to_string()
    } else if t.year == now.year {
        format!("{} {}", t.month_abbr(), t.day)
    } else {
        format!("{:04}-{:02}-{:02}", t.year, t.month, t.day)
    }
}

pub fn long_time(ms: i64) -> String {
    clock::local_from_ms(ms)
        .map(|t| {
            format!(
                "{}, {} {} {:04} at {:02}:{:02}",
                t.weekday_abbr(),
                t.month_abbr(),
                t.day,
                t.year,
                t.hour,
                t.minute
            )
        })
        .unwrap_or_default()
}

/// Splits "a@b.com, Last, First <c@d.com>" into addresses, keeping commas that
/// belong to display names.
pub fn split_addresses(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut in_angle = false;
    for ch in input.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '<' => in_angle = true,
            '>' => in_angle = false,
            ',' | ';' if !in_quotes && !in_angle && current.contains('@') => {
                out.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// "Name <email>, other@x.com" for an address field.
pub fn format_addresses(list: &[Address]) -> String {
    list.iter().map(Address::formatted).collect::<Vec<_>>().join(", ")
}

pub fn reply_subject(subject: &str) -> String {
    let s = subject.trim();
    if s.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("re:"))
        || s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("re :"))
    {
        s.to_string()
    } else {
        format!("Re: {s}")
    }
}

pub fn quote(text: &str, who: &str, date_ms: i64) -> String {
    let trimmed = text.trim_end();
    let mut out = String::with_capacity(trimmed.len() + who.len() + 64);
    out.push_str("\n\nOn ");
    out.push_str(&long_time(date_ms));
    out.push_str(", ");
    out.push_str(who);
    out.push_str(" wrote:\n");
    for line in trimmed.lines() {
        out.push('>');
        if !line.is_empty() && !line.starts_with('>') {
            out.push(' ');
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The first words of a message's own text: what it quotes, and a signature, left out.
pub fn snippet(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(max.min(text.len()));
    let mut chars = 0usize;
    for line in text.lines().map(str::trim) {
        if line == "--" || (line.starts_with("On ") && line.ends_with("wrote:")) {
            break;
        }
        if line.starts_with('>') {
            continue;
        }
        for word in line.split_whitespace() {
            if !out.is_empty() {
                if chars >= max {
                    return out;
                }
                out.push(' ');
                chars += 1;
            }
            for ch in word.chars() {
                if chars >= max {
                    return out;
                }
                out.push(ch);
                chars += 1;
            }
        }
    }
    out
}

/// Decodes the HTML entity at the start of `s` (`s` starts with `&`), returning `(replacement, bytes_consumed)`.
#[inline]
fn decode_entity(s: &str) -> Option<(&'static str, usize)> {
    const ENTITIES: [(&str, &str); 7] = [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&apos;", "'"),
        ("&amp;", "&"),
    ];
    for (pat, rep) in ENTITIES {
        if s.starts_with(pat) {
            return Some((rep, pat.len()));
        }
    }
    None
}

/// Extracts tag name (after optional `/`) and whether it is a closing or self-closing tag, without allocating.
#[inline]
fn parse_tag(raw: &str) -> (&str, bool, bool) {
    let t = raw.trim();
    let closing = t.starts_with('/');
    let self_closing = t.ends_with('/');
    let rest = t.trim_start_matches('/');
    let end = rest
        .bytes()
        .position(|b| !b.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    (&rest[..end], closing, self_closing)
}

#[inline]
fn is_skip_tag(name: &str) -> bool {
    name.eq_ignore_ascii_case("style") || name.eq_ignore_ascii_case("script") || name.eq_ignore_ascii_case("head")
}

#[inline]
fn is_block_tag(name: &str) -> bool {
    matches!(name.len(), 1..=5)
        && (name.eq_ignore_ascii_case("br")
            || name.eq_ignore_ascii_case("p")
            || name.eq_ignore_ascii_case("div")
            || name.eq_ignore_ascii_case("tr")
            || name.eq_ignore_ascii_case("li")
            || name.eq_ignore_ascii_case("h1")
            || name.eq_ignore_ascii_case("h2")
            || name.eq_ignore_ascii_case("h3")
            || name.eq_ignore_ascii_case("table"))
}

/// Walks visible text segments and block boundaries of `html` in a single pass, decoding entities without
/// allocating. Passes `Some(text)` for decoded text slices and `None` for block tag boundaries; returns early
/// when `visit` returns `true`.
#[inline]
fn walk_html(html: &str, mut visit: impl FnMut(Option<&str>) -> bool) -> bool {
    let mut skip = false;
    let mut rest = html;
    let emit_chunk = |mut chunk: &str, visit: &mut dyn FnMut(Option<&str>) -> bool| -> bool {
        while !chunk.is_empty() {
            if let Some(amp) = chunk.find('&') {
                if amp > 0 && visit(Some(&chunk[..amp])) {
                    return true;
                }
                let after = &chunk[amp..];
                let (rep, len) = decode_entity(after).unwrap_or(("&", 1));
                if visit(Some(rep)) {
                    return true;
                }
                chunk = &after[len..];
            } else {
                return visit(Some(chunk));
            }
        }
        false
    };
    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            if !skip && lt > 0 && emit_chunk(&rest[..lt], &mut visit) {
                return true;
            }
            let after_lt = &rest[lt + 1..];
            let Some(gt) = after_lt.find('>') else {
                break;
            };
            let (name, closing, self_closing) = parse_tag(&after_lt[..gt]);
            if is_skip_tag(name) {
                skip = !closing && !self_closing;
            }
            if is_block_tag(name) && visit(None) {
                return true;
            }
            rest = &after_lt[gt + 1..];
        } else {
            if !skip {
                return emit_chunk(rest, &mut visit);
            }
            break;
        }
    }
    false
}

/// Very small HTML → text for quoting HTML-only mails.
pub fn html_to_text(html: &str) -> String {
    let mut raw = String::with_capacity((html.len() / 2).min(65_536));
    walk_html(html, |event| {
        match event {
            Some(text) => raw.push_str(text),
            None => raw.push('\n'),
        }
        false
    });
    let mut out = String::with_capacity(raw.len());
    let mut prev_blank = false;
    let mut first = true;
    for line in raw.lines().map(str::trim_end) {
        let blank = line.trim().is_empty();
        if blank && prev_blank {
            continue;
        }
        if !first {
            out.push('\n');
        }
        first = false;
        out.push_str(line);
        prev_blank = blank;
    }
    let trimmed = out.trim();
    if trimmed.len() == out.len() {
        out
    } else {
        trimmed.to_string()
    }
}

/// Single-line whitespace-collapsed text preview of HTML, stopping after `max_chars` characters.
pub fn html_preview(html: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(max_chars.min(html.len()));
    let mut count = 0usize;
    let mut pending_space = false;
    walk_html(html, |event| match event {
        None => {
            if !out.is_empty() {
                pending_space = true;
            }
            false
        }
        Some(text) => {
            for ch in text.chars() {
                if ch.is_whitespace() {
                    if !out.is_empty() {
                        pending_space = true;
                    }
                } else {
                    if pending_space {
                        if count >= max_chars {
                            return true;
                        }
                        out.push(' ');
                        count += 1;
                        pending_space = false;
                    }
                    if count >= max_chars {
                        return true;
                    }
                    out.push(ch);
                    count += 1;
                }
            }
            false
        }
    });
    out
}

/// Whether `html_to_text(html).trim().chars().count() > min_chars`, stopping early once exceeded.
pub fn html_text_exceeds(html: &str, min_chars: usize) -> bool {
    let mut seen_non_ws = false;
    let mut total_before_trailing_ws = 0usize;
    let mut pending_line_ws = 0usize;
    let mut current_line_has_content = false;
    let mut pending_newlines = 0usize;
    let mut prev_blank = false;
    let mut feed_char = |ch: char| -> bool {
        if ch == '\n' {
            if !seen_non_ws {
                return false;
            }
            if current_line_has_content {
                pending_newlines = 1;
                prev_blank = false;
            } else if !prev_blank {
                pending_newlines += 1;
                prev_blank = true;
            }
            pending_line_ws = 0;
            current_line_has_content = false;
            return false;
        }
        if ch == '\r' {
            return false;
        }
        if ch.is_whitespace() {
            if seen_non_ws {
                pending_line_ws += 1;
            }
            return false;
        }
        if seen_non_ws && !current_line_has_content {
            total_before_trailing_ws += pending_newlines;
            pending_newlines = 0;
        }
        if seen_non_ws {
            total_before_trailing_ws += pending_line_ws;
        }
        pending_line_ws = 0;
        seen_non_ws = true;
        current_line_has_content = true;
        total_before_trailing_ws += 1;
        total_before_trailing_ws > min_chars
    };
    walk_html(html, |event| match event {
        None => feed_char('\n'),
        Some(text) => text.chars().any(&mut feed_char),
    }) || total_before_trailing_ws > min_chars
}

pub fn human_size(bytes: i64) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// `path`, or `name (1).ext`, `name (2).ext`, … when something is already there.
pub fn unused_path(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|i| path.with_file_name(format!("{stem} ({i}){ext}")))
        .find(|p| !p.exists())
        .expect("an unused name exists")
}

/// Lowercased bare address from "Name <a@b.com>" or "a@b.com".
pub fn bare_email(addr: &str) -> String {
    let a = addr.trim();
    let inner = match (a.rfind('<'), a.rfind('>')) {
        (Some(l), Some(r)) if l < r => &a[l + 1..r],
        _ => a,
    };
    inner.trim().trim_matches('"').to_ascii_lowercase()
}

/// A value quoted for a shell command line. Breadcrumbs are meant to be run, and some values
/// come from senders (an address like `"x;rm -rf ~"@evil.example` is valid), so anything beyond
/// plain id/address characters is single-quoted.
pub fn shell_arg(s: &str) -> String {
    let plain = !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "@._+-%/:=,".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// Percent-encodes a URL path segment or query value into `out` (RFC 3986 unreserved bytes pass through).
pub fn percent_encode_into(s: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.reserve(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xf) as usize] as char);
        }
    }
}

/// Percent-encodes a URL path segment or query value (RFC 3986 unreserved bytes pass through).
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    percent_encode_into(s, &mut out);
    out
}

/// Decodes `%XX` sequences into UTF-8; a `%` not followed by two hex digits passes through literally.
pub fn percent_decode(s: &str) -> std::result::Result<String, std::string::FromUtf8Error> {
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_args_are_quoted_when_they_need_to_be() {
        assert_eq!(shell_arg("t_1a2b"), "t_1a2b");
        assert_eq!(shell_arg("alice@example.com"), "alice@example.com");
        assert_eq!(
            shell_arg("x;touch${IFS}/tmp/pwn;@evil.example"),
            "'x;touch${IFS}/tmp/pwn;@evil.example'"
        );
        assert_eq!(shell_arg("it's"), r"'it'\''s'");
        assert_eq!(shell_arg(""), "''");
    }

    #[test]
    fn a_snippet_is_a_messages_own_first_words() {
        assert_eq!(
            snippet("Thursday  works.\nSee you.\n\nOn Mon, Ann wrote:\n> When?\n", 200),
            "Thursday works. See you."
        );
        assert_eq!(snippet("> quoted\nmine\n--\nSam", 200), "mine");
        assert_eq!(snippet("ærø øst", 3), "ærø");
    }

    #[test]
    fn splits_addresses() {
        assert_eq!(
            split_addresses("a@b.com, \"Last, First\" <c@d.com>; e@f.com"),
            vec!["a@b.com", "\"Last, First\" <c@d.com>", "e@f.com"]
        );
        assert_eq!(split_addresses("Last, First <c@d.com>"), vec!["Last, First <c@d.com>"]);
    }

    #[test]
    fn reply_subjects() {
        assert_eq!(reply_subject("Hi"), "Re: Hi");
        assert_eq!(reply_subject("RE: Hi"), "RE: Hi");
    }

    #[test]
    fn bare_emails() {
        assert_eq!(bare_email("Jane <Jane@X.com>"), "jane@x.com");
        assert_eq!(bare_email(" a@b.c "), "a@b.c");
    }

    #[test]
    fn html_text() {
        assert_eq!(
            html_to_text("<style>x{}</style><p>Hi &amp; bye</p><p>2</p>"),
            "Hi & bye\n\n2"
        );
        // Double-encoded entities must not decode twice, and self-closing script/style tags must not swallow the body.
        assert_eq!(
            html_to_text("<script src=\"x\"/>&amp;lt;b&amp;gt; &apos;ok&apos;"),
            "&lt;b&gt; 'ok'"
        );
        // Bounded preview and length check match html_to_text.
        let sample = "<style>x{}</style><p>Hi &amp; bye</p><p>second   line &nbsp; here</p>";
        let expected_preview: String = html_to_text(sample).split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(html_preview(sample, 160), expected_preview);
        assert_eq!(
            html_preview(sample, 8),
            expected_preview.chars().take(8).collect::<String>()
        );
        let exact_len = html_to_text(sample).trim().chars().count();
        assert!(html_text_exceeds(sample, exact_len - 1));
        assert!(!html_text_exceeds(sample, exact_len));
        assert!(!html_text_exceeds("<style>ignore me</style><p>  </p>", 0));
    }

    #[test]
    fn quotes() {
        let q = quote("one\n\n> two", "Jane", 0);
        assert!(q.ends_with("> one\n>\n>> two\n"), "{q}");
    }

    #[test]
    fn percent_encoding_round_trips() {
        assert_eq!(percent_encode("me@example.org"), "me%40example.org");
        assert_eq!(percent_encode("Jane Doe_1-2.3~"), "Jane%20Doe_1-2.3~");
        assert_eq!(percent_decode("menu%20card%20%C3%A6.pdf").unwrap(), "menu card æ.pdf");
        assert_eq!(percent_decode("100% done %zz").unwrap(), "100% done %zz");
        assert!(percent_decode("%FF").is_err());
    }
}
