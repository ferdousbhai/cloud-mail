//! The page the web view shows for a conversation. The app's own words on it (the recipients' line, the sender
//! warning, the note about remote images) are in the language of the moment, and the page reads the way the
//! language does; the messages themselves are shown as they came, each in the direction of its own text.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use omui::tr;

use crate::api::{Address, Message, ThreadDetail};
use crate::format::{long_time, size};
use crate::util::{escape_html, escape_html_into, format_addresses, subject_or_placeholder};

pub const ATTACHMENT_SCHEME: &str = "cloudmail-attachment:";

struct CachedStyle {
    tokens: omui::Tokens,
    radius: i32,
    css: String,
}

struct SanitizedEntry {
    hash: u64,
    raw: String,
    clean: String,
    has_remote: bool,
}

struct SanitizeCache {
    entries: VecDeque<SanitizedEntry>,
    total_bytes: usize,
}

impl SanitizeCache {
    const MAX_ENTRIES: usize = 64;
    const MAX_BYTES: usize = 8 * 1024 * 1024;

    const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
        }
    }

    fn hash_html(html: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        html.hash(&mut hasher);
        hasher.finish()
    }

    fn lookup(&mut self, html: &str, hash: u64) -> Option<(String, bool)> {
        let pos = self
            .entries
            .iter()
            .position(|e| e.hash == hash && e.raw.len() == html.len() && e.raw == html)?;
        let entry = self.entries.remove(pos).expect("found");
        let res = (entry.clean.clone(), entry.has_remote);
        self.entries.push_front(entry);
        Some(res)
    }

    fn contains(&self, html: &str) -> bool {
        let hash = Self::hash_html(html);
        self.entries
            .iter()
            .any(|e| e.hash == hash && e.raw.len() == html.len() && e.raw == html)
    }

    fn insert(&mut self, html: &str, hash: u64, clean: String, has_remote: bool) {
        if self
            .entries
            .iter()
            .any(|e| e.hash == hash && e.raw.len() == html.len() && e.raw == html)
        {
            return;
        }
        let entry_bytes = html.len() + clean.len();
        if entry_bytes <= Self::MAX_BYTES / 2 {
            while self.entries.len() >= Self::MAX_ENTRIES || self.total_bytes + entry_bytes > Self::MAX_BYTES {
                let Some(old) = self.entries.pop_back() else {
                    break;
                };
                self.total_bytes = self.total_bytes.saturating_sub(old.raw.len() + old.clean.len());
            }
            self.total_bytes += entry_bytes;
            self.entries.push_front(SanitizedEntry {
                hash,
                raw: html.to_owned(),
                clean,
                has_remote,
            });
        }
    }
}

/// Shared, thread-safe HTML sanitization cache so background fetch threads run `ammonia` off the GTK main thread.
static SANITIZE_CACHE: Mutex<SanitizeCache> = Mutex::new(SanitizeCache::new());

fn sanitize_cached(html: &str) -> (String, bool) {
    let hash = SanitizeCache::hash_html(html);
    if let Ok(mut cache) = SANITIZE_CACHE.lock()
        && let Some(hit) = cache.lookup(html, hash)
    {
        return hit;
    }
    // Run ammonia outside the lock so concurrent background threads never block each other or the UI thread.
    let has_remote = has_remote_images(html);
    let clean = sanitize(html);
    if let Ok(mut cache) = SANITIZE_CACHE.lock() {
        cache.insert(html, hash, clean.clone(), has_remote);
    }
    (clean, has_remote)
}

/// Whether `m` should render its HTML body in the designed card rather than plain text.
fn should_use_html(m: &Message) -> bool {
    let text = m.text.as_deref().filter(|t| !t.trim().is_empty());
    match (&m.html, text) {
        (Some(html), Some(text)) => {
            !html.trim().is_empty() && !m.outgoing && (is_designed(html) || is_stub(text, html))
        }
        (Some(html), None) => !html.trim().is_empty(),
        _ => false,
    }
}

/// Sanitizes any designed HTML bodies in `detail` into the shared `SANITIZE_CACHE` off the GTK main thread.
pub fn prewarm_thread(detail: &ThreadDetail) {
    for m in &detail.messages {
        if should_use_html(m)
            && let Some(html) = m.html.as_deref()
        {
            let _ = sanitize_cached(html);
        }
    }
}

/// Returns `true` if `detail` has any designed HTML body not yet present in `SANITIZE_CACHE`.
pub fn needs_sanitize(detail: &ThreadDetail) -> bool {
    let Ok(cache) = SANITIZE_CACHE.lock() else { return false };
    detail
        .messages
        .iter()
        .any(|m| should_use_html(m) && m.html.as_deref().is_some_and(|html| !cache.contains(html)))
}

thread_local! {
    static STYLE_CACHE: RefCell<Option<CachedStyle>> = const { RefCell::new(None) };
}

fn theme_css(t: &omui::Tokens, radius: i32) -> String {
    STYLE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(cached) = cache.as_ref()
            && cached.radius == radius
            && cached.tokens == *t
        {
            return cached.css.clone();
        }
        // The window's corners: a card takes the rounding, a tag at most 4 px of it.
        let small = radius.min(4);
        let css = format!(
            r#"html, body {{ background: {bg}; color: {fg}; }}
body {{ margin: 0; padding: 18px 22px 60px; font: 10.5pt "JetBrainsMono Nerd Font", "JetBrains Mono", monospace; }}
a {{ color: {accent}; }}
.subject {{ color: {fg}; font-size: 13pt; font-weight: bold; margin: 0 0 16px; overflow-wrap: anywhere; }}
.subject .star {{ color: {accent}; }}
.labels {{ margin: -8px 0 16px; }}
.chip {{ display: inline-block; border: 1px solid {border}; border-radius: {small}px; padding: 0 6px; margin-inline-end: 6px;
  font-size: 9pt; color: {fg}; background: {raised}; }}
.note {{ color: {dim}; font-size: 9pt; margin: 0 0 14px; }}
.msg {{ margin: 0 0 18px; border-bottom: 1px solid {rule}; padding-bottom: 14px; }}
.msg:last-child {{ border-bottom: none; }}
summary {{ list-style: none; cursor: pointer; }}
summary::-webkit-details-marker {{ display: none; }}
.hdr {{ display: flex; flex-wrap: wrap; justify-content: space-between; column-gap: 12px; row-gap: 2px; margin-bottom: 10px; }}
.hdr > div:first-child {{ flex: 1 1 220px; min-width: 0; overflow-wrap: break-word; }}
.from {{ color: {fg}; font-weight: bold; }}
.warn {{ color: {danger}; font-size: 9pt; border: 1px solid {danger}; border-radius: {small}px; padding: 0 5px; margin-inline-start: 4px; white-space: nowrap; }}
.addr, .date, .rcpt, .preview {{ color: {dim}; }}
.date {{ white-space: nowrap; font-size: 9pt; }}
.rcpt {{ font-size: 9pt; margin-top: 2px; }}
.preview {{ overflow: hidden; text-overflow: ellipsis; white-space: nowrap; margin-top: 2px; }}
details[open] .preview {{ display: none; }}
.plain {{ white-space: pre-wrap; overflow-wrap: anywhere; line-height: 1.55; color: {fg}; }}
.quoted summary {{ color: {dim}; display: inline-block; border: 1px solid {border}; border-radius: {small}px; padding: 0 6px; line-height: 1.2; margin: 4px 0; }}
.quoted .plain {{ color: {dim}; }}
/* The frame is outside the message's reach (it can style its own host, not this parent):
   paint containment makes it the containing block for fixed-position content and clips it,
   so a message can't draw over the headers or the sender warning. Its white background and
   border mark where the message starts even if the message makes its own card transparent. */
.frame {{ position: relative; contain: paint; isolation: isolate; border-radius: {radius}px;
  background: #ffffff; border: 1px solid {border}; }}
.paper {{ background: #ffffff; color: #1f2328; border-radius: {inner}px; padding: 18px 20px; overflow-x: auto;
  font: 11pt -apple-system, "Inter", "Noto Sans", "Helvetica Neue", Arial, sans-serif; }}
.atts {{ margin-top: 10px; }}
.att {{ display: inline-block; border: 1px solid {border}; border-radius: {radius}px; padding: 4px 10px;
  margin-block-start: 6px; margin-inline-end: 8px;
  color: {fg}; text-decoration: none; background: {raised}; }}
.att:hover {{ border-color: {accent}; color: {fg}; }}
.att small {{ color: {dim}; }}"#,
            bg = t.background,
            fg = t.text,
            dim = t.dim_text,
            raised = t.muted,
            // omui's separators: the border colour at 60% over the background.
            rule = omui::blend(&t.background, &t.border, 0.6),
            border = t.border,
            accent = t.accent,
            danger = t.danger,
            inner = (radius - 1).max(0),
        );
        *cache = Some(CachedStyle {
            tokens: t.clone(),
            radius,
            css: css.clone(),
        });
        css
    })
}

/// `radius` is the theme's rounding (`Theme::radius`), which the page's cards and tags take as the window's own do.
pub fn thread(detail: &ThreadDetail, t: &omui::Tokens, radius: i32, remote_images: bool) -> String {
    let img_src = if remote_images { "data: https: http:" } else { "data:" };
    let last = detail.messages.len().saturating_sub(1);
    let est_body: usize = detail
        .messages
        .iter()
        .map(|m| {
            m.html
                .as_ref()
                .map_or(0, String::len)
                .max(m.text.as_ref().map_or(0, String::len))
                + 512
        })
        .sum();
    let mut body = String::with_capacity(est_body);
    let mut blocked_remote = false;
    for (i, m) in detail.messages.iter().enumerate() {
        let open = i == last || (i + 1 == last && detail.messages.len() <= 3);
        message_into(m, open, &mut blocked_remote, &mut body);
    }

    let css = theme_css(t, radius);
    let language = escape_html(&omui::i18n::language());
    let direction = if omui::i18n::is_rtl() { "rtl" } else { "ltr" };

    let mut page = String::with_capacity(css.len() + body.len() + 512);
    let _ = write!(
        page,
        r#"<!doctype html><html lang="{language}" dir="{direction}"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src {img_src}; style-src 'unsafe-inline'; font-src 'none'">
<style>
{css}
</style></head><body>"#
    );
    // The subject is the sender's text, isolated so that its direction is its own.
    // A star before it for a starred thread, and the thread's labels under it, each in its colour.
    page.push_str(r#"<h1 class="subject">"#);
    if detail.thread.starred {
        page.push_str(r#"<span class="star" title=""#);
        escape_html_into(&tr("Starred"), &mut page);
        page.push_str(r#"">★</span> "#);
    }
    page.push_str("<bdi>");
    escape_html_into(&subject_or_placeholder(&detail.thread.subject), &mut page);
    page.push_str("</bdi></h1>");
    if !detail.thread.labels.is_empty() {
        page.push_str(r#"<div class="labels">"#);
        for l in &detail.thread.labels {
            page.push_str(r#"<span class="chip"><span style="color: "#);
            page.push_str(super::rows::safe_color(&l.color));
            page.push_str(r#"">●</span> <bdi>"#);
            escape_html_into(&l.name, &mut page);
            page.push_str("</bdi></span>");
        }
        page.push_str("</div>");
    }
    if blocked_remote && !remote_images {
        // The key is put in after the sentence is escaped, so a translation places it where its language does.
        let sentence = escape_html(&omui::tr!(
            "Remote images are blocked to stop tracking. Press {} to load them.",
            KEY_MARK
        ));
        page.push_str(r#"<div class="note">"#);
        page.push_str(&sentence.replace(KEY_MARK, "<b>L</b>"));
        page.push_str("</div>");
    }
    page.push_str(&body);
    page.push_str("</body></html>");
    page
}

/// Stands for the key in the note about remote images while the sentence is escaped.
const KEY_MARK: &str = "\u{1}";

fn addr_list(list: &[Address]) -> String {
    let mut out = String::new();
    for (i, a) in list.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        escape_html_into(a.display_str(), &mut out);
    }
    out
}

/// Collapsed single-line preview of a message's text (at most `max_chars` characters), without converting a whole
/// HTML newsletter to text.
fn preview_text(m: &Message, max_chars: usize) -> String {
    if let Some(t) = m.text.as_deref().filter(|t| !t.trim().is_empty()) {
        let mut out = String::with_capacity(max_chars.min(t.len()));
        let mut count = 0usize;
        for word in t.split_whitespace() {
            if !out.is_empty() {
                if count >= max_chars {
                    break;
                }
                out.push(' ');
                count += 1;
            }
            for ch in word.chars() {
                if count >= max_chars {
                    return out;
                }
                out.push(ch);
                count += 1;
            }
        }
        return out;
    }
    match &m.html {
        Some(h) => cloudmail_api::text::html_preview(h, max_chars),
        None => String::new(),
    }
}

#[cfg(test)]
fn message(m: &Message, open: bool, blocked_remote: &mut bool) -> String {
    let mut out = String::new();
    message_into(m, open, blocked_remote, &mut out);
    out
}

fn message_into(m: &Message, open: bool, blocked_remote: &mut bool, out: &mut String) {
    // The words are the app's, escaped once translated; the addresses are escaped on their own.
    let mut parts = Vec::with_capacity(2);
    let mut full = Vec::with_capacity(2);
    if !m.to.is_empty() {
        parts.push(escape_html(&omui::tr!("to {}", KEY_MARK)).replace(KEY_MARK, &addr_list(&m.to)));
        full.push(omui::tr!("To: {}", format_addresses(&m.to)));
    }
    if !m.cc.is_empty() {
        parts.push(escape_html(&omui::tr!("cc {}", KEY_MARK)).replace(KEY_MARK, &addr_list(&m.cc)));
        full.push(omui::tr!("Cc: {}", format_addresses(&m.cc)));
    }
    let rcpt = parts.join(" · ");
    let rcpt_full = full.join("\n");
    let preview = preview_text(m, 160);

    out.push_str(if open {
        r#"<details class="msg" open><summary><div class="hdr"><div><bdi class="from">"#
    } else {
        r#"<details class="msg"><summary><div class="hdr"><div><bdi class="from">"#
    });
    escape_html_into(m.from.display_str(), out);
    out.push_str(r#"</bdi> <bdi class="addr">&lt;"#);
    escape_html_into(&m.from.email, out);
    out.push_str("&gt;</bdi>");
    if m.unverified() {
        out.push_str(r#" <span class="warn" title=""#);
        escape_html_into(
            &tr(
                "The sender's domain didn't authenticate this message (no DMARC pass, and no aligned DKIM or SPF): the From address may be forged.",
            ),
            out,
        );
        out.push_str(r#"">⚠ "#);
        escape_html_into(&tr("sender not verified"), out);
        out.push_str("</span>");
    }
    out.push_str(r#"<div class="rcpt" title=""#);
    escape_html_into(&rcpt_full, out);
    out.push_str(r#"">"#);
    out.push_str(&rcpt);
    out.push_str(r#"</div><div class="preview" dir="auto">"#);
    escape_html_into(&preview, out);
    out.push_str(r#"</div></div><div class="date">"#);
    escape_html_into(&long_time(m.date), out);
    out.push_str("</div></div></summary>");

    // The white card is for designed mail (newsletters, receipts). A personal note that
    // also carries a trivial HTML part, including everything sent from here, reads
    // better as text in the theme's colours.
    let use_html = should_use_html(m);
    match (&m.html, &m.text) {
        (Some(html), _) if use_html => {
            let (clean, has_remote) = sanitize_cached(html);
            if has_remote {
                *blocked_remote = true;
            }
            out.push_str(
                r#"<div class="frame"><div class="paper" dir="auto"><template shadowrootmode="open"><style>:host { display: block; } img { max-width: 100%; height: auto; } table { max-width: 100%; }</style>"#,
            );
            out.push_str(&clean);
            out.push_str("</template></div></div>");
        }
        (_, Some(text)) => plain_into(text, out),
        _ => {
            out.push_str(r#"<div class="plain addr">"#);
            escape_html_into(&tr("(empty message)"), out);
            out.push_str("</div>");
        }
    }

    let mut has_atts = false;
    for a in m.attachments.iter().filter(|a| !a.inline) {
        if !has_atts {
            out.push_str(r#"<div class="atts">"#);
            has_atts = true;
        }
        out.push_str(r#"<a class="att" href=""#);
        out.push_str(ATTACHMENT_SCHEME);
        escape_html_into(&a.id, out);
        out.push_str(r#"">&#xf0c6; <bdi>"#);
        escape_html_into(&a.filename, out);
        out.push_str("</bdi> <small>");
        escape_html_into(&size(a.size), out);
        out.push_str("</small></a>");
    }
    if has_atts {
        out.push_str("</div>");
    }
    out.push_str("</details>");
}

/// A text part that only points elsewhere ("view this email in your browser") while the
/// HTML carries the message.
fn is_stub(text: &str, html: &str) -> bool {
    let text_len = text.trim().chars().count();
    cloudmail_api::text::html_text_exceeds(html, 200.max(text_len * 2))
}

#[inline]
fn starts_with_ci(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.len() >= needle.len() && bytes[..needle.len()].eq_ignore_ascii_case(needle)
}

/// Whether an HTML part has real layout or imagery, as opposed to text in a few divs.
fn is_designed(html: &str) -> bool {
    const TAGS: [&[u8]; 10] = [
        b"<table", b"<img", b"<style", b"<h1", b"<h2", b"<h3", b"<hr", b"<font", b"<button", b"<svg",
    ];
    let bytes = html.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'<' {
            let tail = &bytes[i..];
            if TAGS.iter().any(|t| starts_with_ci(tail, t)) {
                return true;
            }
        } else if matches!(b, b'b' | b'B') {
            let tail = &bytes[i..];
            if starts_with_ci(tail, b"background") || starts_with_ci(tail, b"bgcolor") {
                return true;
            }
        }
    }
    false
}

fn has_remote_images(html: &str) -> bool {
    let bytes = html.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b's' | b'S' => {
                let tail = &bytes[i..];
                if starts_with_ci(tail, b"src=\"http")
                    || starts_with_ci(tail, b"src='http")
                    || starts_with_ci(tail, b"src=http")
                {
                    return true;
                }
            }
            b'u' | b'U' => {
                let tail = &bytes[i..];
                if starts_with_ci(tail, b"url(http")
                    || starts_with_ci(tail, b"url('http")
                    || starts_with_ci(tail, b"url(\"http")
                {
                    return true;
                }
            }
            b'b' | b'B' if starts_with_ci(&bytes[i..], b"background=\"http") => return true,
            _ => {}
        }
    }
    false
}

/// JavaScript is disabled, so this only needs to keep the markup from escaping
/// its shadow root and from loading anything behind the CSP's back.
/// An allowlist sanitiser (ammonia) rather than parse-and-reserialise: re-serialising lets a
/// message exploit differences between two HTML parsers (MathML/SVG namespace tricks) to leave
/// its card. Only HTML elements survive; SVG and MathML are dropped, and <style> is kept so
/// designed mail still looks designed. Remote loads are still gated by the page's CSP.
fn sanitize(html: &str) -> String {
    static CLEANER: std::sync::OnceLock<ammonia::Builder<'static>> = std::sync::OnceLock::new();
    CLEANER
        .get_or_init(|| {
            let mut b = ammonia::Builder::default();
            b.rm_clean_content_tags(&["style"])
                .add_tags(&["style", "font", "big", "tfoot", "label"])
                .add_generic_attributes(&[
                    "style",
                    "class",
                    "id",
                    "align",
                    "valign",
                    "bgcolor",
                    "background",
                    "width",
                    "height",
                    "border",
                    "cellpadding",
                    "cellspacing",
                    "color",
                    "face",
                    "size",
                    "dir",
                    "role",
                ])
                .url_schemes(["http", "https", "mailto", "data"].into_iter().collect());
            b
        })
        .clean(html)
        .to_string()
}

#[cfg(test)]
fn plain(text: &str) -> String {
    let mut out = String::new();
    plain_into(text, &mut out);
    out
}

fn plain_into(text: &str, out: &mut String) {
    let mut quoted: Vec<&str> = Vec::new();
    let flush = |out: &mut String, quoted: &mut Vec<&str>| {
        if quoted.is_empty() {
            return;
        }
        out.push_str(r#"<details class="quoted"><summary>•••</summary>"#);
        plain_block_into(quoted, out);
        out.push_str("</details>");
        quoted.clear();
    };
    let mut normal: Vec<&str> = Vec::new();
    let mut lines = text.trim_end().lines().peekable();
    while let Some(line) = lines.next() {
        let next_quoted = lines.peek().is_some_and(|l| l.starts_with('>'));
        let is_attribution = line.trim_end().ends_with("wrote:") && next_quoted;
        if line.starts_with('>') || (is_attribution && quoted.is_empty()) {
            if !normal.is_empty() {
                plain_block_into(&normal, out);
                normal.clear();
            }
            quoted.push(line);
        } else {
            flush(out, &mut quoted);
            normal.push(line);
        }
    }
    flush(out, &mut quoted);
    if !normal.is_empty() {
        plain_block_into(&normal, out);
    }
}

fn plain_block_into(lines: &[&str], out: &mut String) {
    out.push_str(r#"<div class="plain" dir="auto">"#);
    let mut escaped = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            escaped.push('\n');
        }
        escape_html_into(line, &mut escaped);
    }
    linkify_into(&escaped, out);
    out.push_str("</div>");
}

#[cfg(test)]
fn linkify(escaped: &str) -> String {
    let mut out = String::with_capacity(escaped.len());
    linkify_into(escaped, &mut out);
    out
}

/// Wraps http(s) URLs in already-escaped text with anchors.
fn linkify_into(escaped: &str, out: &mut String) {
    let mut rest = escaped;
    loop {
        let Some(pos) = rest.find("http") else {
            out.push_str(rest);
            break;
        };
        let tail = &rest[pos..];
        if !tail.starts_with("https://") && !tail.starts_with("http://") {
            out.push_str(&rest[..pos + 4]);
            rest = &rest[pos + 4..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let mut end = tail.find(|c: char| c.is_whitespace() || c == '<').unwrap_or(tail.len());
        // The text is escaped, so a quote or angle bracket after the URL is an entity.
        if let Some(entity) = ["&quot;", "&gt;", "&lt;"]
            .iter()
            .filter_map(|e| tail[..end].find(e))
            .min()
        {
            end = entity;
        }
        let url = trim_url(&tail[..end]);
        out.push_str(r#"<a href=""#);
        out.push_str(url);
        out.push_str(r#"">"#);
        out.push_str(url);
        out.push_str("</a>");
        rest = &tail[url.len()..];
    }
}

/// A URL without the punctuation, quote or unmatched closing bracket of the sentence around it.
/// The worker's `trimUrl` (worker/src/util.ts) does the same for plain-text mail it sends.
fn trim_url(mut url: &str) -> &str {
    while let Some(&b) = url.as_bytes().last() {
        let open = match b {
            b')' => Some(b'('),
            b']' => Some(b'['),
            b'}' => Some(b'{'),
            _ => None,
        };
        let unmatched = open.is_some_and(|o| {
            let mut opens = 0usize;
            let mut closes = 0usize;
            for &x in url.as_bytes() {
                if x == o {
                    opens += 1;
                } else if x == b {
                    closes += 1;
                }
            }
            closes > opens
        });
        if !matches!(b, b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'*') && !unmatched {
            break;
        }
        url = &url[..url.len() - 1];
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_drawn_in_the_themes_colours() {
        let dark = omui::Tokens::fallback();
        let light = omui::Tokens::from_colors(
            "paper",
            "mode = \"light\"\nbackground = \"#fafafa\"\nforeground = \"#202020\"\naccent = \"#0a66c2\"\nred = \"#c01c28\"",
        )
        .unwrap();
        assert_ne!(dark.background, light.background);
        for t in [dark, light] {
            let detail = ThreadDetail::default();
            let page = thread(&detail, &t, 6, false);
            for rule in [
                format!("html, body {{ background: {}; color: {}; }}", t.background, t.text),
                format!("a {{ color: {}; }}", t.accent),
                format!(".note {{ color: {};", t.dim_text),
                format!(".warn {{ color: {};", t.danger),
                format!(".att:hover {{ border-color: {}; color: {}; }}", t.accent, t.text),
                format!("text-decoration: none; background: {}; }}", t.muted),
                format!("background: #ffffff; border: 1px solid {}; }}", t.border),
            ] {
                assert!(page.contains(&rule), "{rule} missing for {}", t.name);
            }
            // The message's own card stays white on any theme.
            assert!(page.contains(".paper { background: #ffffff; color: #1f2328;"));
        }
    }

    #[test]
    fn warns_on_dmarc_fail() {
        let mut m = Message {
            text: Some("hi".into()),
            ..Default::default()
        };
        let mut blocked = false;
        assert!(!message(&m, true, &mut blocked).contains("not verified"));
        m.auth = Some(cloudmail_api::MessageAuth {
            dmarc: Some("fail".into()),
            ..Default::default()
        });
        assert!(message(&m, true, &mut blocked).contains("sender not verified"));
    }

    #[test]
    fn the_page_reads_in_the_language_and_the_mail_in_its_own_direction() {
        let m = Message {
            text: Some("שלום, see you <then>".into()),
            to: vec![Address {
                name: Some("Ines".into()),
                email: "ines@example.net".into(),
            }],
            ..Default::default()
        };
        let detail = ThreadDetail {
            messages: vec![m],
            ..Default::default()
        };
        let page = thread(&detail, &omui::Tokens::fallback(), 0, false);
        // The app's words; the language and its direction are the page's.
        assert!(page.contains(r#"lang="en" dir="ltr""#), "{page}");
        assert!(page.contains("(no subject)"));
        assert!(
            page.contains(r#"<div class="rcpt" title="To: Ines &lt;ines@example.net&gt;">to Ines</div>"#),
            "{page}"
        );
        // The mail's text as it came, escaped and in the direction of its own first strong letter.
        assert!(
            page.contains(r#"<div class="plain" dir="auto">שלום, see you &lt;then&gt;</div>"#),
            "{page}"
        );
        // Square corners on a theme without rounding.
        assert!(page.contains("border-radius: 0px;"));
    }

    /// What a sanitised body must never contain: anything that could close the template, card or
    /// message it is placed in, or run code.
    fn assert_contained(input: &str) {
        let out = sanitize(input);
        // Text inside <style> is raw CSS that only </style> can end, so it is inert here.
        let mut lower = out.to_ascii_lowercase();
        while let Some(start) = lower.find("<style>") {
            let end = lower[start..]
                .find("</style>")
                .map(|e| start + e + 8)
                .unwrap_or(lower.len());
            lower.replace_range(start..end, "");
        }
        for bad in [
            "</template",
            "</details",
            "</div></div>",
            "<script",
            "<iframe",
            "<object",
            "<embed",
            "<math",
            "<svg",
            "<meta",
            "<base",
        ] {
            assert!(!lower.contains(bad), "{bad} survived in {out}");
        }
        assert_eq!(sanitize(&out), out, "not stable under re-sanitising: {input}");
    }

    #[test]
    fn strips_scripts_and_template_breakouts() {
        let s = sanitize("<p>a</p><SCRIPT>x()</script><b>b</b></TEMPLATE>");
        assert_eq!(s, "<p>a</p><b>b</b>");
        assert_contained("<p>&lt;/template&gt;</p>");
        assert_contained(r#"<iframe src="x"></iframe><embed src="y"><meta http-equiv="refresh" content="0;url=z">ok"#);
        assert_contained("<p>a</p><template><p>x</p></template><p>b</p>");
        // Markup-looking text inside <style> is CSS, not an element to cut at.
        let css = sanitize("<style>/* <script */ p{}</style><p>after</p>");
        assert!(css.contains("<p>after</p>"), "{css}");
        assert_contained("<style>/* <script */ p{}</style><p>after</p>");
    }

    #[test]
    fn namespace_confusion_cannot_escape_the_card() {
        // MathML/SVG parsing differences (mXSS): must not leave </template>, </details> or a live <style>.
        let payload = r#"<table><tr><td>x</td></tr></table><math><mtext><table><mglyph><xmp></mglyph></math></template></div></div></details><style>.warn{display:none!important}</style></xmp></table></mtext></math>"#;
        assert_contained(payload);
        // Its <style> must come out as inert text, never as a live element.
        assert!(
            !sanitize(payload).to_ascii_lowercase().contains("<style"),
            "{}",
            sanitize(payload)
        );
        for raw in ["style", "noembed", "noframes", "xmp", "noscript"] {
            let smuggled = format!(
                r#"<math><mtext><table><mglyph><{raw}></mglyph></math></template></details><style>.warn{{display:none}}</style></{raw}>"#
            );
            assert_contained(&smuggled);
            assert!(
                !sanitize(&smuggled).to_ascii_lowercase().contains("<style"),
                "{raw}: {}",
                sanitize(&smuggled)
            );
            assert_contained(&format!(
                r#"<svg><foreignObject><{raw}></svg></template></details></{raw}></foreignObject></svg>"#
            ));
        }
        assert_contained("<svg><style><img src=x onerror=alert(1)></style></svg>");
    }

    #[test]
    fn designed_mail_gets_the_card_and_notes_do_not() {
        assert!(is_designed(r#"<table><tr><td><img src="x"></td></tr></table>"#));
        assert!(is_designed("<style>.btn{}</style><p>hi</p>"));
        assert!(!is_designed(
            r#"<div style="font-family: sans-serif; white-space: pre-wrap;">Shipped!</div>"#
        ));
        assert!(!is_designed(
            r#"<div dir="ltr">7 works!</div><blockquote class="gmail_quote">x</blockquote>"#
        ));
    }

    #[test]
    fn a_stub_text_part_does_not_hide_the_html() {
        let body = "<p>".to_string() + &"Here is the whole newsletter, in plain paragraphs. ".repeat(10) + "</p>";
        let m = Message {
            text: Some("View this email in your browser.".into()),
            html: Some(body),
            ..Default::default()
        };
        assert!(message(&m, true, &mut false).contains("paper"));
        let m = Message {
            text: Some("Thanks!".into()),
            html: Some("<div>Thanks!</div>".into()),
            ..Default::default()
        };
        assert!(!message(&m, true, &mut false).contains("paper"));
    }

    #[test]
    fn unclosed_markup_is_balanced() {
        // Whatever a message leaves open is closed before the next message starts.
        for open in [
            "<p>hi<!-- never closed <textarea>",
            "<textarea>",
            "<title>",
            "<style>",
            "<xmp>",
            "<plaintext>",
            "<a href=\"x",
            "<table><tr><td>",
        ] {
            assert_contained(&format!("<p>hi</p>{open}rest"));
        }
    }

    #[test]
    fn designed_mail_keeps_its_styling() {
        let out = sanitize(
            r##"<style>.btn{color:red}</style><table bgcolor="#fff" cellpadding="4"><tr><td align="center" style="padding:8px"><a class="btn" href="https://x.example">Go</a><img src="data:image/png;base64,AA" width="1"></td></tr></table>"##,
        );
        for keep in [
            "<style>.btn{color:red}</style>",
            r##"bgcolor="#fff""##,
            "cellpadding",
            r#"style="padding:8px""#,
            r#"class="btn""#,
            "https://x.example",
            "data:image/png",
        ] {
            assert!(out.contains(keep), "{keep} missing from {out}");
        }
        assert!(!sanitize(r#"<a href="javascript:alert(1)">x</a>"#).contains("javascript"));
    }

    #[test]
    fn sent_mail_reads_as_text_even_with_an_html_part() {
        let m = Message {
            outgoing: true,
            text: Some("Shipped!".into()),
            html: Some("<table><tr><td>Shipped!</td></tr></table>".into()),
            ..Default::default()
        };
        let out = message(&m, true, &mut false);
        assert!(!out.contains("paper") && out.contains("Shipped!"));
    }

    #[test]
    fn links_urls() {
        assert_eq!(
            linkify("see https://x.io/a?b=1&amp;c=2."),
            r#"see <a href="https://x.io/a?b=1&amp;c=2">https://x.io/a?b=1&amp;c=2</a>."#
        );
        assert_eq!(
            linkify("connect 'https://x.dev/invite/inv_1'"),
            r#"connect '<a href="https://x.dev/invite/inv_1">https://x.dev/invite/inv_1</a>'"#
        );
        assert_eq!(
            linkify("(&quot;https://x.dev/Mail_(protocol)&quot;)"),
            r#"(&quot;<a href="https://x.dev/Mail_(protocol)">https://x.dev/Mail_(protocol)</a>&quot;)"#
        );
    }

    #[test]
    fn collapses_quotes() {
        let html = plain("Thanks!\n\nOn Mon, Bob wrote:\n> hi\n> there");
        assert!(html.contains(r#"<details class="quoted">"#));
        assert!(html.starts_with(r#"<div class="plain" dir="auto">Thanks!"#));
    }

    #[test]
    fn off_thread_prewarm_populates_shared_sanitize_cache() {
        let body = r#"<table><tr><td><p>Off-thread newsletter #unique-prewarm-test</p><script>evil()</script><img src="https://tracker.example/p.gif"></td></tr></table>"#;
        let detail = ThreadDetail {
            messages: vec![Message {
                html: Some(body.into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(needs_sanitize(&detail));
        let cloned = detail.clone();
        std::thread::spawn(move || prewarm_thread(&cloned)).join().unwrap();
        assert!(!needs_sanitize(&detail), "worker prewarm must populate shared cache");
        let (clean, has_remote) = sanitize_cached(body);
        assert!(clean.contains("Off-thread newsletter #unique-prewarm-test"));
        assert!(!clean.contains("<script"));
        assert!(has_remote);

        // Concurrent sanitization across multiple worker threads stays thread-safe and bounded.
        std::thread::scope(|s| {
            for t in 0..4 {
                s.spawn(move || {
                    for i in 0..20 {
                        let sample = format!("<table><tr><td>worker {t} item {i}</td></tr></table>");
                        let (out, _) = sanitize_cached(&sample);
                        assert!(out.contains(&format!("worker {t} item {i}")));
                    }
                });
            }
        });
        let cache = SANITIZE_CACHE.lock().unwrap();
        assert!(cache.entries.len() <= SanitizeCache::MAX_ENTRIES);
        assert!(cache.total_bytes <= SanitizeCache::MAX_BYTES);
    }
}
