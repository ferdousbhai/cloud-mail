use chrono::{Datelike, Local, TimeZone};
use std::path::PathBuf;

use crate::Address;

pub fn short_time(ms: i64) -> String {
    let Some(t) = Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    let now = Local::now();
    let age = now.signed_duration_since(t);
    if t.date_naive() == now.date_naive() {
        t.format("%H:%M").to_string()
    } else if age.num_days() < 6 && age.num_seconds() >= 0 {
        t.format("%a").to_string()
    } else if t.year() == now.year() {
        t.format("%b %-d").to_string()
    } else {
        t.format("%Y-%m-%d").to_string()
    }
}

pub fn long_time(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%a, %b %-d %Y at %H:%M").to_string())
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
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("re:") || lower.starts_with("re :") {
        s.to_string()
    } else {
        format!("Re: {s}")
    }
}

pub fn quote(text: &str, who: &str, date_ms: i64) -> String {
    let mut out = format!("\n\nOn {}, {who} wrote:\n", long_time(date_ms));
    for line in text.trim_end().lines() {
        let sep = if line.is_empty() || line.starts_with('>') {
            ""
        } else {
            " "
        };
        out.push_str(&format!(">{sep}{line}\n"));
    }
    out
}

/// The first words of a message's own text: what it quotes, and a signature, left out.
pub fn snippet(text: &str, max: usize) -> String {
    let mut words: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line == "--" || (line.starts_with("On ") && line.ends_with("wrote:")) {
            break;
        }
        if !line.starts_with('>') {
            words.extend(line.split_whitespace());
        }
    }
    words.join(" ").chars().take(max).collect()
}

/// Very small HTML → text for quoting HTML-only mails.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    let mut skip = false;
    for ch in html.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let t = tag.trim().to_ascii_lowercase();
                let name: String = t
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                if matches!(name.as_str(), "style" | "script" | "head") {
                    skip = !t.starts_with('/') && !t.ends_with('/');
                }
                if matches!(
                    name.as_str(),
                    "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "table"
                ) {
                    out.push('\n');
                }
                tag.clear();
            } else {
                tag.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
        } else if !skip {
            out.push(ch);
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    let mut lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    lines.dedup_by(|a, b| a.trim().is_empty() && b.trim().is_empty());
    lines.join("\n").trim().to_string()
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

/// Percent-encodes a URL path segment or query value (RFC 3986 unreserved bytes pass through).
pub fn percent_encode(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xf) as usize] as char);
        }
    }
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
