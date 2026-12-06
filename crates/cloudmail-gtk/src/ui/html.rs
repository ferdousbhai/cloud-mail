//! The page the web view shows for a conversation. The app's own words on it (the recipients' line, the sender
//! warning, the note about remote images) are in the language of the moment, and the page reads the way the
//! language does; the messages themselves are shown as they came, each in the direction of its own text.

use omui::tr;

use crate::api::{Address, Message, ThreadDetail};
use crate::format::{long_time, size};
use crate::util::{escape_html, format_addresses, html_to_text, subject_or_placeholder};

pub const ATTACHMENT_SCHEME: &str = "cloudmail-attachment:";

/// `radius` is the theme's rounding (`Theme::radius`), which the page's cards and tags take as the window's own do.
pub fn thread(detail: &ThreadDetail, t: &omui::Tokens, radius: i32, remote_images: bool) -> String {
    let img_src = if remote_images { "data: https: http:" } else { "data:" };
    let last = detail.messages.len().saturating_sub(1);
    let mut body = String::new();
    let mut blocked_remote = false;
    for (i, m) in detail.messages.iter().enumerate() {
        let open = i == last || (i + 1 == last && detail.messages.len() <= 3);
        body.push_str(&message(m, open, &mut blocked_remote));
    }
    // The subject is the sender's text, isolated so that its direction is its own.
    // A star before it for a starred thread, and the thread's labels under it, each in its colour.
    let star = if detail.thread.starred {
        format!(
            r#"<span class="star" title="{0}">★</span> "#,
            escape_html(&tr("Starred"))
        )
    } else {
        String::new()
    };
    let mut heading = format!(
        r#"<h1 class="subject">{star}<bdi>{}</bdi></h1>"#,
        escape_html(&subject_or_placeholder(&detail.thread.subject))
    );
    if !detail.thread.labels.is_empty() {
        heading.push_str(r#"<div class="labels">"#);
        for l in &detail.thread.labels {
            heading.push_str(&format!(
                r#"<span class="chip"><span style="color: {}">●</span> <bdi>{}</bdi></span>"#,
                super::rows::safe_color(&l.color),
                escape_html(&l.name)
            ));
        }
        heading.push_str("</div>");
    }
    let note = if blocked_remote && !remote_images {
        // The key is put in after the sentence is escaped, so a translation places it where its language does.
        let sentence = escape_html(&omui::tr!(
            "Remote images are blocked to stop tracking. Press {} to load them.",
            KEY_MARK
        ));
        format!(r#"<div class="note">{}</div>"#, sentence.replace(KEY_MARK, "<b>L</b>"))
    } else {
        String::new()
    };
    let language = escape_html(&omui::i18n::language());
    let direction = if omui::i18n::is_rtl() { "rtl" } else { "ltr" };
    // The window's corners: a card takes the rounding, a tag at most 4 px of it.
    let small = radius.min(4);
    format!(
        r#"<!doctype html><html lang="{language}" dir="{direction}"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src {img_src}; style-src 'unsafe-inline'; font-src 'none'">
<style>
html, body {{ background: {bg}; color: {fg}; }}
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
.att small {{ color: {dim}; }}
</style></head><body>{heading}{note}{body}</body></html>"#,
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
    )
}

/// Stands for the key in the note about remote images while the sentence is escaped.
const KEY_MARK: &str = "\u{1}";

fn addr_list(list: &[Address]) -> String {
    list.iter()
        .map(|a| escape_html(&a.display()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn message(m: &Message, open: bool, blocked_remote: &mut bool) -> String {
    let mut rcpt = String::new();
    let mut rcpt_full = String::new();
    // The words are the app's, escaped once translated; the addresses are escaped on their own.
    let mut parts = Vec::new();
    let mut full = Vec::new();
    if !m.to.is_empty() {
        parts.push(escape_html(&omui::tr!("to {}", KEY_MARK)).replace(KEY_MARK, &addr_list(&m.to)));
        full.push(omui::tr!("To: {}", format_addresses(&m.to)));
    }
    if !m.cc.is_empty() {
        parts.push(escape_html(&omui::tr!("cc {}", KEY_MARK)).replace(KEY_MARK, &addr_list(&m.cc)));
        full.push(omui::tr!("Cc: {}", format_addresses(&m.cc)));
    }
    rcpt.push_str(&parts.join(" · "));
    rcpt_full.push_str(&full.join("\n"));
    // HTML-only mail (most newsletters) previews its text rendering.
    let preview: String = m
        .plain_text()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect();
    let header = format!(
        r#"<div class="hdr"><div><bdi class="from">{name}</bdi> <bdi class="addr">&lt;{email}&gt;</bdi>{warn}<div class="rcpt" title="{rcpt_full}">{rcpt}</div><div class="preview" dir="auto">{preview}</div></div><div class="date">{date}</div></div>"#,
        name = escape_html(&m.from.display()),
        email = escape_html(&m.from.email),
        warn = if m.unverified() {
            format!(
                r#" <span class="warn" title="{}">⚠ {}</span>"#,
                escape_html(&tr(
                    "The sender's domain didn't authenticate this message (no DMARC pass, and no aligned DKIM or SPF): the From address may be forged."
                )),
                escape_html(&tr("sender not verified"))
            )
        } else {
            String::new()
        },
        date = escape_html(&long_time(m.date)),
        preview = escape_html(&preview),
        rcpt_full = escape_html(&rcpt_full),
    );

    // The white card is for designed mail (newsletters, receipts). A personal note that
    // also carries a trivial HTML part, including everything sent from here, reads
    // better as text in the theme's colours.
    let text = m.text.as_deref().filter(|t| !t.trim().is_empty());
    let use_html = match (&m.html, text) {
        (Some(html), Some(text)) => {
            !html.trim().is_empty() && !m.outgoing && (is_designed(html) || is_stub(text, html))
        }
        (Some(html), None) => !html.trim().is_empty(),
        _ => false,
    };
    let content = match (&m.html, &m.text) {
        (Some(html), _) if use_html => {
            if has_remote_images(html) {
                *blocked_remote = true;
            }
            format!(
                r#"<div class="frame"><div class="paper" dir="auto"><template shadowrootmode="open"><style>:host {{ display: block; }} img {{ max-width: 100%; height: auto; }} table {{ max-width: 100%; }}</style>{}</template></div></div>"#,
                sanitize(html)
            )
        }
        (_, Some(text)) => plain(text),
        _ => format!(
            r#"<div class="plain addr">{}</div>"#,
            escape_html(&tr("(empty message)"))
        ),
    };

    let atts: Vec<String> = m
        .attachments
        .iter()
        .filter(|a| !a.inline)
        .map(|a| {
            format!(
                r#"<a class="att" href="{ATTACHMENT_SCHEME}{id}">&#xf0c6; <bdi>{name}</bdi> <small>{size}</small></a>"#,
                id = escape_html(&a.id),
                name = escape_html(&a.filename),
                size = escape_html(&size(a.size)),
            )
        })
        .collect();
    let atts = if atts.is_empty() {
        String::new()
    } else {
        format!(r#"<div class="atts">{}</div>"#, atts.join(""))
    };

    format!(
        r#"<details class="msg"{open}><summary>{header}</summary>{content}{atts}</details>"#,
        open = if open { " open" } else { "" },
    )
}

/// A text part that only points elsewhere ("view this email in your browser") while the
/// HTML carries the message.
fn is_stub(text: &str, html: &str) -> bool {
    let text_len = text.trim().chars().count();
    let html_len = html_to_text(html).trim().chars().count();
    html_len > 200 && html_len > text_len * 2
}

/// Whether an HTML part has real layout or imagery, as opposed to text in a few divs.
fn is_designed(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    [
        "<table",
        "<img",
        "<style",
        "background",
        "bgcolor",
        "<h1",
        "<h2",
        "<h3",
        "<hr",
        "<font",
        "<button",
        "<svg",
    ]
    .iter()
    .any(|tag| lower.contains(tag))
}

fn has_remote_images(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    [
        "src=\"http",
        "src='http",
        "src=http",
        "url(http",
        "url('http",
        "url(\"http",
        "background=\"http",
    ]
    .iter()
    .any(|p| lower.contains(p))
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

fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut quoted: Vec<&str> = Vec::new();
    let flush = |out: &mut String, quoted: &mut Vec<&str>| {
        if quoted.is_empty() {
            return;
        }
        out.push_str(&format!(
            r#"<details class="quoted"><summary>•••</summary>{}</details>"#,
            plain_block(quoted)
        ));
        quoted.clear();
    };
    let mut normal: Vec<&str> = Vec::new();
    let lines: Vec<&str> = text.trim_end().lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let next_quoted = lines.get(i + 1).is_some_and(|l| l.starts_with('>'));
        let is_attribution = line.trim_end().ends_with("wrote:") && next_quoted;
        if line.starts_with('>') || (is_attribution && quoted.is_empty()) {
            if !normal.is_empty() {
                out.push_str(&plain_block(&normal));
                normal.clear();
            }
            quoted.push(line);
        } else {
            flush(&mut out, &mut quoted);
            normal.push(line);
        }
    }
    flush(&mut out, &mut quoted);
    if !normal.is_empty() {
        out.push_str(&plain_block(&normal));
    }
    out
}

fn plain_block(lines: &[&str]) -> String {
    format!(
        r#"<div class="plain" dir="auto">{}</div>"#,
        linkify(&escape_html(&lines.join("\n")))
    )
}

/// Wraps http(s) URLs in already-escaped text with anchors.
fn linkify(escaped: &str) -> String {
    let mut out = String::with_capacity(escaped.len());
    let mut rest = escaped;
    loop {
        let next = ["https://", "http://"].iter().filter_map(|p| rest.find(p)).min();
        let Some(start) = next else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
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
        out.push_str(&format!(r#"<a href="{url}">{url}</a>"#));
        rest = &tail[url.len()..];
    }
    out
}

/// A URL without the punctuation, quote or unmatched closing bracket of the sentence around it.
/// The worker's `trimUrl` (worker/src/util.ts) does the same for plain-text mail it sends.
fn trim_url(mut url: &str) -> &str {
    while let Some(c) = url.chars().last() {
        let open = match c {
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            _ => None,
        };
        let unmatched = open.is_some_and(|o| url.matches(c).count() > url.matches(o).count());
        if !".,;:!?'*".contains(c) && !unmatched {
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
            let detail = ThreadDetail {
                thread: Default::default(),
                messages: Vec::new(),
            };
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
            thread: Default::default(),
            messages: vec![m],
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
}
