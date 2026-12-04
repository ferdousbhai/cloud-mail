//! Human-readable rendering for terminals.

use cloudmail_api::text::{format_addresses, human_size, long_time, short_time};
use cloudmail_api::{Decided, Mailbox, PendingSender, ThreadDetail, ThreadSummary};

use crate::output::{bold, dim};

pub fn width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(100)
        .clamp(60, 200)
}

pub fn truncate(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn pad(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n >= w {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

/// Server data made safe for a terminal: control characters (escape sequences that could move
/// the cursor, rewrite earlier lines such as the sender warning, set the clipboard or title)
/// become `?`. Newlines and tabs stay.
pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '?'
            } else {
                c
            }
        })
        .collect()
}

/// `clean` for one-line fields, where a newline would also break the layout.
pub fn clean_line(s: &str) -> String {
    clean(s).replace(['\n', '\t'], " ")
}

/// "HEY" or "Gmail" for a linked account's thread, "" for the worker's own.
pub fn account_tag(account: Option<&str>) -> String {
    account.map(cloudmail_api::provider::account_label).unwrap_or_default()
}

pub fn threads(list: &[ThreadSummary], show_folder: bool) -> String {
    let w = width();
    let id_w = list.iter().map(|t| t.id.chars().count()).max().unwrap_or(0);
    let from_w = 22;
    let when_w = 10;
    // Only lists that mix in a linked account get the account column (and room for its box names).
    let acct_w = list
        .iter()
        .map(|t| account_tag(t.account.as_deref()).chars().count())
        .max()
        .map_or(0, |n| if n == 0 { 0 } else { n + 1 });
    let folder_w = match (show_folder, acct_w) {
        (false, _) => 0,
        (true, 0) => 10,
        (true, _) => 12,
    };
    let subject_w = w.saturating_sub(id_w + from_w + when_w + folder_w + acct_w + 8).max(20);
    list.iter()
        .map(|t| {
            let mark = if t.unread { "●" } else { " " };
            let from = clean_line(&t.sender().unwrap_or_default());
            let mut subject = clean_line(&t.subject);
            if t.has_attachments {
                subject.push_str(" 📎");
            }
            if t.message_count > 1 {
                subject.push_str(&format!(" ({})", t.message_count));
            }
            let folder = if show_folder {
                pad(&clean_line(&t.folder), folder_w)
            } else {
                String::new()
            };
            let acct = if acct_w > 0 {
                dim(&pad(&account_tag(t.account.as_deref()), acct_w))
            } else {
                String::new()
            };
            let line = format!(
                "{mark} {} {acct}{folder}{} {} {}",
                dim(&pad(&t.id, id_w)),
                pad(&truncate(&from, from_w), from_w),
                pad(&truncate(&subject, subject_w), subject_w),
                dim(&short_time(t.last_at)),
            );
            if t.unread { bold(&line) } else { line }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn thread(detail: &ThreadDetail, html: bool) -> String {
    let t = &detail.thread;
    let mut out = format!(
        "{}\n{}",
        bold(&clean_line(&t.subject)),
        dim(&clean_line(&match &t.account {
            // A linked account's thread read by ID has no folder (its CLI doesn't say which box).
            Some(a) => [
                t.id.as_str(),
                t.folder.as_str(),
                t.to_address.as_deref().unwrap_or(""),
                &account_tag(Some(a))
            ]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · "),
            None => format!("{} · {} · {}", t.id, t.folder, t.to_address.as_deref().unwrap_or("")),
        }))
    );
    for m in &detail.messages {
        out.push_str(&format!("\n\n{}\n", dim(&"─".repeat(width().min(80)))));
        out.push_str(&format!(
            "{} <{}>{}\n",
            bold(&clean_line(&m.from.display())),
            clean_line(&m.from.email),
            if m.outgoing { dim("  (sent)") } else { String::new() }
        ));
        if m.unverified() {
            out.push_str(
                "⚠ sender not verified (its domain didn't authenticate this message): the From address may be forged\n",
            );
        }
        out.push_str(&dim(&clean_line(&format!("to {}", format_addresses(&m.to)))));
        if !m.cc.is_empty() {
            out.push_str(&dim(&clean_line(&format!(" · cc {}", format_addresses(&m.cc)))));
        }
        out.push('\n');
        out.push_str(&dim(&clean_line(&format!("{} · {}", long_time(m.date), m.id))));
        out.push_str("\n\n");
        let body = if html {
            m.html.clone().or_else(|| m.text.clone()).unwrap_or_default()
        } else {
            m.plain_text()
        };
        out.push_str(&clean(body.trim_end()));
        let atts: Vec<_> = m.attachments.iter().filter(|a| !a.inline).collect();
        if !atts.is_empty() {
            out.push('\n');
            for a in atts {
                out.push_str(&format!(
                    "\n📎 {} ({}, {}) {}",
                    clean_line(&a.filename),
                    clean_line(&a.mime_type),
                    human_size(a.size),
                    dim(&clean_line(&a.id))
                ));
            }
        }
    }
    out
}

/// Server text for a Markdown table cell or heading: one line, with what Markdown would read as syntax
/// (a link, emphasis, a cell's end) escaped.
pub fn md(s: &str) -> String {
    let mut out = String::new();
    for c in clean_line(s).trim().chars() {
        if matches!(c, '\\' | '|' | '[' | ']' | '<' | '>' | '`' | '*' | '_' | '#') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A list of threads as a Markdown table.
pub fn threads_markdown(list: &[ThreadSummary]) -> String {
    let mut out = String::from("| ID | From | Subject | Folder | Date |\n|---|---|---|---|---|");
    for t in list {
        let mut subject = md(&t.subject);
        if t.unread {
            subject = format!("**{subject}**");
        }
        if t.message_count > 1 {
            subject.push_str(&format!(" ({})", t.message_count));
        }
        out.push_str(&format!(
            "\n| `{}` | {} | {subject} | {} | {} |",
            clean_line(&t.id).replace(['`', '|'], ""),
            md(&t.sender().unwrap_or_default()),
            md(&t.folder),
            md(&long_time(t.last_at)),
        ));
    }
    out
}

/// A thread as a Markdown document: its subject, then each message under its sender, with its body as text.
pub fn thread_markdown(detail: &ThreadDetail) -> String {
    let t = &detail.thread;
    let mut out = format!("# {}\n\n`{}`", md(&t.subject), clean_line(&t.id).replace('`', ""));
    for m in &detail.messages {
        out.push_str(&format!(
            "\n\n## {}{}\n\n",
            md(&m.from.formatted()),
            if m.outgoing { " (sent)" } else { "" }
        ));
        if m.unverified() {
            out.push_str("**Sender not verified: the From address may be forged.**\n\n");
        }
        out.push_str(&format!("- To: {}\n", md(&format_addresses(&m.to))));
        if !m.cc.is_empty() {
            out.push_str(&format!("- Cc: {}\n", md(&format_addresses(&m.cc))));
        }
        out.push_str(&format!("- Date: {}\n", md(&long_time(m.date))));
        for a in m.attachments.iter().filter(|a| !a.inline) {
            out.push_str(&format!(
                "- Attachment: {} ({}) `{}`\n",
                md(&a.filename),
                human_size(a.size),
                clean_line(&a.id).replace('`', "")
            ));
        }
        out.push('\n');
        out.push_str(clean(m.plain_text().trim()).as_str());
    }
    out
}

pub fn screener(list: &[PendingSender]) -> String {
    let w = width();
    list.iter()
        .map(|s| {
            let who = clean_line(&s.address().formatted());
            let subject = clean_line(s.last_subject.as_deref().unwrap_or_default());
            let count = if s.thread_count > 1 {
                format!(" (+{} more)", s.thread_count - 1)
            } else {
                String::new()
            };
            // A linked account's sender says where they wait and how to decide on them alone.
            let tail = match (&s.account, &s.id) {
                (Some(a), Some(id)) => format!("{}  {}", account_tag(Some(a)), clean_line(id)),
                _ => short_time(s.last_at),
            };
            format!(
                "{}  {}{}  {}",
                pad(&truncate(&who, 40), 40),
                truncate(&subject, w.saturating_sub(62).max(20)),
                dim(&count),
                dim(&tail)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decided senders under Blocked and Approved, each with where its decision is kept.
pub fn decided(list: &[Decided]) -> String {
    if list.is_empty() {
        return "No decisions yet".into();
    }
    let mut out = Vec::new();
    for (status, title) in [("blocked", "Blocked"), ("approved", "Approved")] {
        let rows: Vec<&Decided> = list.iter().filter(|d| d.status == status).collect();
        if rows.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push(bold(&format!("{title} ({})", rows.len())));
        for d in rows {
            let agree: Vec<&str> = d
                .places
                .iter()
                .filter(|(_, s)| *s == status)
                .map(|(p, _)| p.as_str())
                .collect();
            let differ: Vec<String> = d
                .places
                .iter()
                .filter(|(_, s)| *s != status)
                .map(|(p, s)| format!("{p}: {s}"))
                .collect();
            let place = if d.disagrees {
                let mut p = agree.join(", ");
                if !differ.is_empty() {
                    p.push_str(&format!(" · {}", differ.join(", ")));
                }
                format!("{p}  ← disagrees")
            } else {
                "everywhere".into()
            };
            let when = d.decided_at.map(short_time).unwrap_or_default();
            out.push(format!(
                "  {}  {}  {}  {}",
                pad(&truncate(&clean_line(&d.email), 36), 36),
                pad(&truncate(&clean_line(&d.name), 20), 20),
                pad(&place, 28),
                dim(&when)
            ));
        }
    }
    out.join("\n")
}

/// With `owners`, everyone's mailboxes with whose each is, rather than your own in order.
pub fn mailboxes(list: &[Mailbox], owners: bool) -> String {
    let w = list.iter().map(|m| m.email.len()).max().unwrap_or(0);
    let uw = list.iter().map(|m| m.user.len()).max().unwrap_or(0);
    list.iter()
        .enumerate()
        .map(|(i, m)| {
            let kind = if m.screen { "screened" } else { "direct" };
            let default = if i == 0 && !owners {
                dim("  (default From)")
            } else {
                String::new()
            };
            let owner = if owners {
                format!("{}  ", pad(&clean_line(&m.user), uw))
            } else {
                String::new()
            };
            format!(
                "{}  {owner}{}  {}{default}",
                pad(&clean_line(&m.email), w),
                pad(kind, 8),
                clean_line(&m.name)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_escapes_from_mail_are_neutralised() {
        let evil = "hi\x1b[2A\x1b[2K\x1b]52;c;cGF5bG9hZA==\x07\u{9b}31m\nnext\tline";
        let out = clean(evil);
        assert!(
            !out.chars().any(|c| c.is_control() && c != '\n' && c != '\t'),
            "{out:?}"
        );
        assert!(out.contains("\nnext\tline"));
        assert!(!clean_line(evil).contains('\n'));
    }

    #[test]
    fn truncates() {
        assert_eq!(truncate("hello   world", 20), "hello world");
        assert_eq!(truncate("abcdefghij", 5), "abcd…");
    }
}
