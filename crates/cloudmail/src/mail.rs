//! Reading, screening and sending mail.

use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cloudmail_api::text::{
    bare_email, html_to_text, human_size, quote, reply_subject, short_time, split_addresses, unused_path,
};
use cloudmail_api::{
    Client, ErrorKind, OutgoingAttachment, SearchQuery, SendRequest, ThreadDetail, ThreadQuery, ThreadSummary,
};

use crate::Ctx;
use crate::cli::*;
use crate::output::{self, CliError, CliResult, Kind, Mode, Response, crumb, exit};
use crate::render;

/// Names the missing object in a not-found error.
pub(crate) fn missing<'a>(
    what: &'a str,
    id: &'a str,
    list_hint: &'a str,
) -> impl FnOnce(cloudmail_api::Error) -> CliError + 'a {
    move |e| {
        if e.kind == ErrorKind::NotFound {
            CliError::not_found(format!("no {what} {id}")).hint(list_hint)
        } else {
            e.into()
        }
    }
}

/// "1 thread", "2 threads".
pub fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

pub(crate) fn thread_crumbs() -> Vec<output::Breadcrumb> {
    vec![
        crumb("read", "cloudmail thread read <thread-id>", "Read a thread"),
        crumb("archive", "cloudmail thread archive <thread-id>", "Archive a thread"),
        crumb("reply", "cloudmail reply <thread-id> -m <text>", "Reply to a thread"),
        crumb(
            "compose",
            "cloudmail compose --to <email> --subject <subject> -m <text>",
            "Write a new message",
        ),
    ]
}

pub fn list(ctx: &Ctx, folder: Folder, a: &ListArgs) -> CliResult {
    let mut threads = ctx.client()?.list_threads(&ThreadQuery {
        folder: folder.as_str().into(),
        q: None,
        before: a.before,
        since: a.since,
        limit: a.limit,
        unread: a.unread,
    })?;
    // The page as the worker returned it decides whether there is more; an older worker that
    // ignores `unread=1` is filtered here too.
    let full_page = threads.len() as u32 >= a.limit.max(1);
    let oldest = threads.last().map(|t| t.last_at);
    if a.unread {
        threads.retain(|t| t.unread);
    }
    let where_ = match folder {
        Folder::All => "all folders",
        Folder::Sent => "Sent",
        f => f.as_str(),
    };
    let summary = format!("{} in {where_}", plural(threads.len(), "thread"));
    let mut crumbs = thread_crumbs();
    if full_page && let Some(before) = oldest {
        let mut next = format!(
            "cloudmail threads list --folder {} --before {before} --limit {}",
            folder.as_str(),
            a.limit
        );
        if a.unread {
            next.push_str(" --unread");
        }
        if let Some(since) = a.since {
            next.push_str(&format!(" --since {since}"));
        }
        crumbs.push(crumb("more", &next, "Next page"));
    }
    if folder == Folder::Screener {
        crumbs.insert(
            0,
            crumb("approve", "cloudmail screener approve <email>", "Screen a sender in"),
        );
    }
    crate::sources::say(crate::sources::How::Listed, &threads);
    let mut resp = match ctx.mode {
        Mode::Json | Mode::Quiet => Response::new(&threads, summary),
        _ => Response::from_value(serde_json::Value::Null, summary),
    }
    .crumbs(crumbs)
    .meta("folder", folder.as_str());
    match ctx.mode {
        Mode::Human => resp = resp.human(render::threads(&threads, folder == Folder::All)),
        Mode::Markdown => resp = resp.markdown(render::threads_markdown(&threads)),
        Mode::Ids | Mode::Count => resp = resp.ids(threads.into_iter().map(|t| t.id).collect()),
        Mode::Json | Mode::Quiet => {}
    }
    Ok(resp)
}

/// What `search` was asked, and in words for the summary.
fn search_query(a: &SearchArgs, now_ms: i64) -> CliResult<(SearchQuery, String)> {
    let given = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let mut q = SearchQuery {
        from: given(&a.from),
        to: given(&a.to),
        subject: given(&a.subject),
        exact: given(&a.exact),
        any: given(&a.any),
        none: given(&a.none),
        date: given(&a.date),
        since: a.since,
        before: a.before,
        folder: a.folder.map(|f| f.as_str().to_string()),
        attachment: a.attachment.map(AttachmentKind::kind),
        starred: a.starred,
        label: given(&a.label),
        ..SearchQuery::words(a.query.join(" ").trim(), a.limit)
    };
    if let Some(range) = &q.date {
        (q.since, q.before) = cloudmail_api::search::date_range(range, now_ms).ok_or_else(|| {
            CliError::usage(format!("--date {range} is not a date range"))
                .hint("one of last_7_days, last_30_days, last_90_days, or a year such as 2025")
        })?;
    }
    if q.words.is_empty() && !q.is_refined() {
        return Err(CliError::usage("nothing to search for").hint(
            "give words, or a refinement: --from, --to, --subject, --exact, --any, --none, --date, --in, --attachment, --starred, --label",
        ));
    }
    let mut said = Vec::new();
    if !q.words.is_empty() {
        said.push(format!("\"{}\"", q.words));
    }
    for (label, value) in [
        ("from", &q.from),
        ("to", &q.to),
        ("subject", &q.subject),
        ("exactly", &q.exact),
        ("any of", &q.any),
        ("none of", &q.none),
    ] {
        if let Some(v) = value {
            said.push(format!("{label} \"{v}\""));
        }
    }
    match (&q.date, q.since, q.before) {
        (Some(range), ..) => said.push(format!("date {range}")),
        (None, since, before) => {
            said.extend(since.map(|t| format!("since {t}")));
            said.extend(before.map(|t| format!("before {t}")));
        }
    }
    said.extend(q.folder.as_ref().map(|f| format!("in {f}")));
    said.extend(q.attachment.map(|k| format!("attachment {}", k.as_str())));
    if q.starred {
        said.push("starred".into());
    }
    said.extend(q.label.as_ref().map(|l| format!("label \"{l}\"")));
    Ok((q, said.join(", ")))
}

pub fn search(ctx: &Ctx, a: &SearchArgs) -> CliResult {
    let (q, said) = search_query(a, cloudmail_api::search::now_ms())?;
    let threads = ctx.client()?.search_threads(&q)?;
    let summary = format!("{} matching {said}", plural(threads.len(), "thread"));
    crate::sources::say(crate::sources::How::Listed, &threads);
    let mut r = match ctx.mode {
        Mode::Json | Mode::Quiet => Response::new(&threads, summary),
        _ => Response::from_value(serde_json::Value::Null, summary),
    }
    .crumbs(thread_crumbs())
    .meta("query", &q.words);
    match ctx.mode {
        Mode::Human => r = r.human(render::threads(&threads, true)),
        Mode::Markdown => r = r.markdown(render::threads_markdown(&threads)),
        Mode::Ids | Mode::Count => r = r.ids(threads.into_iter().map(|t| t.id).collect()),
        Mode::Json | Mode::Quiet => {}
    }
    let refinements: serde_json::Map<String, serde_json::Value> = q
        .worker_params()
        .into_iter()
        .map(|(name, value)| (name.to_string(), json!(value)))
        .collect();
    if !refinements.is_empty() {
        r = r.meta("refinements", refinements);
    }
    Ok(r)
}

pub fn thread(ctx: &Ctx, cmd: ThreadCommand) -> CliResult {
    let client = ctx.client()?;
    match cmd {
        ThreadCommand::Read { id, html, mark_read } => {
            let mut detail = client.thread(&id).map_err(missing(
                "thread",
                &id,
                "list threads with `cloudmail inbox` or `cloudmail search <words>`",
            ))?;
            if mark_read && detail.thread.unread {
                client.set_unread(&id, false)?;
                detail.thread.unread = false;
            }
            let t = &detail.thread;
            crate::sources::say(crate::sources::How::Read, [t]);
            let from = t.sender().unwrap_or_default();
            let summary = render::clean(&format!(
                "{} · {} · {}",
                t.subject,
                from,
                plural(detail.messages.len(), "message")
            ));
            let mut crumbs = vec![
                crumb(
                    "reply",
                    &format!("cloudmail reply {} -m <text>", output::shell_arg(&id)),
                    "Reply to the latest message",
                ),
                crumb(
                    "archive",
                    &format!("cloudmail thread archive {}", output::shell_arg(&id)),
                    "Archive this thread",
                ),
            ];
            if detail.messages.iter().any(|m| m.attachments.iter().any(|a| !a.inline)) {
                crumbs.push(crumb(
                    "attachments",
                    &format!("cloudmail attachment list {}", output::shell_arg(&id)),
                    "List attachments",
                ));
            }
            if t.folder == "screener"
                && let Some(f) = &t.from
            {
                crumbs.insert(
                    0,
                    crumb(
                        "approve",
                        &format!("cloudmail screener approve {}", output::shell_arg(&f.email)),
                        "Screen this sender in",
                    ),
                );
                crumbs.insert(
                    1,
                    crumb(
                        "block",
                        &format!("cloudmail screener block {}", output::shell_arg(&f.email)),
                        "Screen this sender out",
                    ),
                );
            }
            let mut resp = match ctx.mode {
                Mode::Json | Mode::Quiet => {
                    let mut data = serde_json::to_value(&detail).unwrap_or_default();
                    if !html {
                        // Keep the envelope small for agents; --html includes the original markup.
                        for m in data["messages"].as_array_mut().into_iter().flatten() {
                            if m["text"].as_str().is_none_or(|t| t.trim().is_empty())
                                && let Some(h) = m["html"].as_str()
                            {
                                m["text"] = json!(html_to_text(h));
                            }
                            m["has_html"] = json!(!m["html"].is_null());
                            m.as_object_mut().map(|o| o.remove("html"));
                        }
                    }
                    Response::from_value(data, summary)
                }
                _ => Response::from_value(serde_json::Value::Null, summary),
            }
            .crumbs(crumbs);
            match ctx.mode {
                Mode::Human => resp = resp.human(render::thread(&detail, html)),
                Mode::Markdown => resp = resp.markdown(render::thread_markdown(&detail)),
                Mode::Ids | Mode::Count => resp = resp.ids(detail.messages.into_iter().map(|m| m.id).collect()),
                Mode::Json | Mode::Quiet => {}
            }
            Ok(resp)
        }
        ThreadCommand::Archive { ids } => each(&ids, "archived", |id| client.move_thread(id, "archive")),
        ThreadCommand::Unarchive { ids } => each(&ids, "moved to the Inbox", |id| client.move_thread(id, "inbox")),
        ThreadCommand::Unread { ids } => each(&ids, "marked unread", |id| client.set_unread(id, true)),
        ThreadCommand::Markread { ids } => each(&ids, "marked read", |id| client.set_unread(id, false)),
        ThreadCommand::Star { ids } => each(&ids, "starred", |id| client.star_thread(id, true)),
        ThreadCommand::Unstar { ids } => each(&ids, "unstarred", |id| client.star_thread(id, false)),
        // Threads are deleted for good, so that asks first.
        ThreadCommand::Delete { ids, yes } => {
            confirm(yes, &format!("Permanently delete {}?", plural(ids.len(), "thread")))?;
            each(&ids, "deleted", |id| client.delete_thread(id))
        }
    }
}

/// Applies an action to several threads, continuing past failures and reporting each.
pub(crate) fn each(ids: &[String], verb: &str, f: impl Fn(&str) -> cloudmail_api::Result<()>) -> CliResult {
    each_item(ids, "thread", verb, |_, err| err.into(), f)
}

/// Applies an action to several IDs of `noun`, continuing past failures and reporting each.
pub(crate) fn each_item(
    ids: &[String],
    noun: &str,
    verb: &str,
    on_all_failed: impl Fn(&str, cloudmail_api::Error) -> CliError,
    f: impl Fn(&str) -> cloudmail_api::Result<()>,
) -> CliResult {
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for id in ids {
        match f(id) {
            Ok(()) => done.push(id.clone()),
            Err(e) => failed.push((id.clone(), e)),
        }
    }
    let summary = format!("{} {verb}", plural(done.len(), noun));
    let Some((first_id, first)) = failed.first() else {
        return Ok(Response::new(json!({ "done": done, "failed": [] }), summary).ids(done));
    };
    if done.is_empty() {
        return Err(on_all_failed(first_id, first.clone()));
    }
    // A partial failure exits with the first failure's code; the message says what did succeed.
    let mut err = CliError::from(first.clone());
    let failures = failed
        .iter()
        .map(|(id, e)| format!("{id}: {e}"))
        .collect::<Vec<_>>()
        .join("; ");
    err.message = format!("{summary}, {} failed; {}", failed.len(), failures.replace('\n', "; "));
    err.hint = Some(format!("done: {}", done.join(", ")));
    Err(err)
}

pub fn confirm(yes: bool, question: &str) -> CliResult<()> {
    if yes {
        return Ok(());
    }
    if !(output::stdin_is_tty() && output::stdout_is_tty()) {
        return Err(CliError::new(
            "confirmation_required",
            Kind::Usage,
            "refusing to do this without confirmation",
        )
        .hint("add --yes"));
    }
    if output::ask_yes(question)? {
        Ok(())
    } else {
        Err(CliError::cancelled("cancelled"))
    }
}

pub fn screener(ctx: &Ctx, cmd: Option<ScreenerCommand>) -> CliResult {
    let client = ctx.client()?;
    match cmd.unwrap_or(ScreenerCommand::List) {
        ScreenerCommand::List => {
            let senders = client.screener()?;
            let summary = if senders.is_empty() {
                "The Screener is empty".to_string()
            } else {
                format!("{} waiting in the Screener", plural(senders.len(), "sender"))
            };
            let mut resp = match ctx.mode {
                Mode::Json | Mode::Quiet => Response::new(&senders, summary),
                _ => Response::from_value(serde_json::Value::Null, summary),
            }
            .crumbs(vec![
                crumb(
                    "approve",
                    "cloudmail screener approve <email>",
                    "Screen a sender in; their mail moves to the Inbox",
                ),
                crumb("block", "cloudmail screener block <email>", "Screen a sender out"),
                crumb(
                    "threads",
                    "cloudmail threads list --folder screener",
                    "See the waiting threads",
                ),
            ]);
            match ctx.mode {
                Mode::Human | Mode::Markdown => resp = resp.human(render::screener(&senders)),
                Mode::Ids | Mode::Count => resp = resp.ids(senders.into_iter().map(|s| s.email).collect()),
                Mode::Json | Mode::Quiet => {}
            }
            Ok(resp)
        }
        ScreenerCommand::Approve { emails } => decide(client, &emails, "approved"),
        ScreenerCommand::Block { emails } => decide(client, &emails, "blocked"),
    }
}

fn decide(client: &Client, emails: &[String], status: &str) -> CliResult {
    // Check every address before deciding any, so a typo late in the list changes nothing.
    if let Some(bad) = emails.iter().find(|e| !bare_email(e).contains('@')) {
        return Err(CliError::usage(format!("not an email address: {bad}")));
    }
    let mut results = Vec::new();
    let mut done = Vec::new();
    let mut moved_total = 0;
    for e in emails {
        let email = bare_email(e);
        let moved = client.decide_sender(&email, status)?;
        moved_total += moved;
        results.push(json!({ "email": email, "status": status, "moved": moved }));
        done.push(email);
    }
    let verb = if status == "approved" { "Approved" } else { "Blocked" };
    let summary = format!(
        "{verb} {}; {} moved",
        plural(done.len(), "sender"),
        plural(moved_total as usize, "thread")
    );
    let crumbs = if status == "approved" {
        vec![crumb("inbox", "cloudmail inbox", "See their mail in the Inbox")]
    } else {
        vec![crumb(
            "undo",
            &format!("cloudmail screener approve {}", output::shell_arg(&done[0])),
            "Undo by approving",
        )]
    };
    Ok(Response::new(results, summary).crumbs(crumbs).ids(done))
}

pub fn senders(ctx: &Ctx, a: &SendersArgs) -> CliResult {
    let client = ctx.client()?;
    let search = a.search.as_deref().map(str::to_lowercase);
    // Blocked first, each as the worker lists it: the most recent first.
    let mut list = match a.status {
        Some(status) => client.senders(status.as_str())?,
        None => std::thread::scope(|s| {
            let blocked = s.spawn(|| client.senders("blocked"));
            let approved = client.senders("approved");
            let mut blocked = blocked
                .join()
                .unwrap_or_else(|_| Err(cloudmail_api::Error::new(ErrorKind::Network, "worker thread panicked")))?;
            blocked.extend(approved?);
            Ok::<_, cloudmail_api::Error>(blocked)
        })?,
    };
    list.retain(|d| {
        search
            .as_ref()
            .is_none_or(|q| d.email.to_lowercase().contains(q.as_str()) || d.name.to_lowercase().contains(q.as_str()))
    });
    let count = |s: &str| list.iter().filter(|d| d.status == s).count();
    let summary = format!("{} approved, {} blocked", count("approved"), count("blocked"));
    let mut resp = match ctx.mode {
        Mode::Json | Mode::Quiet => Response::new(&list, summary),
        _ => Response::from_value(serde_json::Value::Null, summary),
    };
    match ctx.mode {
        Mode::Human | Mode::Markdown => resp = resp.human(render::decided(&list)),
        Mode::Ids | Mode::Count => resp = resp.ids(list.into_iter().map(|d| d.email).collect()),
        Mode::Json | Mode::Quiet => {}
    }
    Ok(resp)
}

// ---------- sending ----------

pub(crate) fn read_stdin() -> CliResult<String> {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    Ok(s)
}

fn edit(template: &str) -> CliResult<String> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    // The draft quotes private mail: create it fresh (never through a planted link) and owner-only.
    let path = std::env::temp_dir().join(format!("cloudmail-{}.txt", std::process::id()));
    let mut file = std::fs::OpenOptions::new();
    file.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    file.open(&path)?.write_all(template.as_bytes())?;
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&path)
        .status()?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::remove_file(&path);
    if !status.success() {
        return Err(CliError::cancelled("editor exited with an error; nothing sent"));
    }
    Ok(text)
}

/// Body from -m, --message-file, piped stdin, or $EDITOR on a terminal (in that order).
pub(crate) fn body(b: &BodyArgs, template: &str) -> CliResult<(String, bool)> {
    let text = match (&b.message, &b.message_file) {
        (Some(m), _) if m == "-" => read_stdin()?,
        (Some(m), _) => return Ok((m.clone(), false)),
        (None, Some(p)) if p.as_os_str() == "-" => read_stdin()?,
        (None, Some(p)) => {
            std::fs::read_to_string(p).map_err(|e| CliError::generic(format!("could not read {}: {e}", p.display())))?
        }
        (None, None) if !output::stdin_is_tty() => read_stdin()?,
        (None, None) if output::stdout_is_tty() => return edit(template).map(|t| (t, true)),
        (None, None) => {
            return Err(CliError::usage("no message body")
                .hint("pass -m <text>, --message-file <path>, or pipe the body on stdin"));
        }
    };
    Ok((text, false))
}

pub(crate) fn addresses(list: &[String]) -> Vec<String> {
    list.iter().flat_map(|s| split_addresses(s)).collect()
}

/// The files to send, read before anything else so a wrong path fails early.
pub(crate) fn attachments(paths: &[PathBuf]) -> CliResult<Vec<OutgoingAttachment>> {
    Ok(paths
        .iter()
        .map(|p| OutgoingAttachment::from_path(p))
        .collect::<cloudmail_api::Result<_>>()?)
}

/// " with 2 attachments", or nothing.
pub(crate) fn with_attachments(n: usize) -> String {
    if n == 0 {
        String::new()
    } else {
        format!(" with {}", plural(n, "attachment"))
    }
}

/// Formats the CLI response after a message or draft has been sent (warning if not stored, thread breadcrumbs).
pub(crate) fn sent_response(resp: &cloudmail_api::SendResponse, mut summary: String, read_label: &str) -> CliResult {
    if let Some(w) = &resp.warning {
        // The mail went out: retrying would send it twice.
        summary.push_str(&format!(" (warning: {w})"));
    }
    let mut crumbs = vec![crumb("sent", "cloudmail sent", "List sent threads")];
    let ids = resp.thread_id.clone().into_iter().collect::<Vec<_>>();
    if let Some(id) = &resp.thread_id {
        crumbs.insert(
            0,
            crumb(
                "read",
                &format!("cloudmail thread read {}", output::shell_arg(id)),
                read_label,
            ),
        );
    }
    Ok(Response::new(resp, summary).ids(ids).crumbs(crumbs))
}

fn send_or_preview(ctx: &Ctx, req: SendRequest, dry_run: bool) -> CliResult {
    let to_text = req.to.join(", ");
    if dry_run {
        // A preview needs no worker, but one that couldn't be sent says so.
        cloudmail_api::client::check_limit(&req.attachments)?;
        let unconfigured = ctx.client().err();
        let mut summary = format!(
            "Would send \"{}\" to {to_text}{} (dry run)",
            req.subject,
            with_attachments(req.attachments.len())
        );
        if unconfigured.is_some() {
            summary.push_str("; nothing can be sent until cloudmail is connected (`cloudmail connect <invite link>` or `cloudmail setup`)");
        }
        let files: Vec<String> = req
            .attachments
            .iter()
            .map(|a| format!("{} ({}, {})", a.filename, human_size(a.size() as i64), a.mime_type))
            .collect();
        let human = format!(
            "From: {}\nTo: {to_text}{}{}\nSubject: {}{}\n\n{}\n\n{summary}",
            req.from.as_deref().unwrap_or("(default mailbox)"),
            if req.cc.is_empty() {
                String::new()
            } else {
                format!("\nCc: {}", req.cc.join(", "))
            },
            if req.bcc.is_empty() {
                String::new()
            } else {
                format!("\nBcc: {}", req.bcc.join(", "))
            },
            req.subject,
            if files.is_empty() {
                String::new()
            } else {
                format!("\nAttachments: {}", files.join(", "))
            },
            req.text.trim_end()
        );
        // Files are listed by name, type and size rather than carried whole in the preview.
        let mut request = serde_json::to_value(&req).unwrap_or_default();
        if !req.attachments.is_empty() {
            request["attachments"] = req
                .attachments
                .iter()
                .map(|a| json!({ "filename": a.filename, "mime_type": a.mime_type, "size": a.size() }))
                .collect();
        }
        let mut resp = Response::new(json!({ "dry_run": true, "request": request }), summary).human(human);
        if let Some(e) = unconfigured {
            resp = resp.meta("warnings", [json!({ "code": e.code, "message": e.message })]);
        }
        return Ok(resp);
    }
    let resp = ctx.client()?.send(&req)?;
    let summary = format!(
        "Sent \"{}\" to {to_text}{}",
        req.subject,
        with_attachments(req.attachments.len())
    );
    sent_response(&resp, summary, "See the conversation")
}

pub fn compose(ctx: &Ctx, a: &ComposeArgs) -> CliResult {
    let to = addresses(&a.to);
    if to.is_empty() {
        return Err(CliError::usage("--to needs at least one address"));
    }
    let files = attachments(&a.attach)?;
    let (text, _) = body(&a.body, "")?;
    if text.trim().is_empty() {
        return Err(CliError::usage("the message body is empty; nothing sent"));
    }
    let req = SendRequest {
        from: a.from.clone(),
        to,
        cc: addresses(&a.cc),
        bcc: addresses(&a.bcc),
        subject: a.subject.clone(),
        text,
        reply_to_message_id: None,
        attachments: files,
    };
    send_or_preview(ctx, req, a.dry_run)
}

/// Builds a reply: recipients, From mailbox, subject and quoted text.
pub fn build_reply(
    detail: &ThreadDetail,
    own: &[String],
    default_from: Option<&str>,
    all: bool,
    from_override: Option<&str>,
) -> CliResult<(SendRequest, String)> {
    let latest = detail
        .reply_target()
        .ok_or_else(|| CliError::not_found("the thread has no messages"))?;
    let is_own = |e: &str| own.iter().any(|o| o.eq_ignore_ascii_case(e));

    let to: Vec<String> = latest.reply_recipients().iter().map(|a| a.formatted()).collect();
    let cc: Vec<String> = if all {
        let mut seen: Vec<String> = to.iter().map(|t| bare_email(t)).collect();
        latest
            .to
            .iter()
            .chain(&latest.cc)
            .filter(|a| {
                let e = a.email.to_ascii_lowercase();
                if is_own(&e) || seen.contains(&e) {
                    return false;
                }
                seen.push(e);
                true
            })
            .map(|a| a.formatted())
            .collect()
    } else {
        Vec::new()
    };
    let to_address = detail.thread.to_address.as_deref().filter(|t| is_own(t));
    let from = from_override.or(to_address).or(default_from).map(str::to_string);
    let quoted = quote(&latest.plain_text(), &latest.from.display(), latest.date);
    let req = SendRequest {
        from,
        to,
        cc,
        bcc: Vec::new(),
        subject: reply_subject(&latest.subject),
        text: String::new(),
        reply_to_message_id: Some(latest.id.clone()),
        attachments: Vec::new(),
    };
    Ok((req, quoted))
}

pub fn reply(ctx: &Ctx, a: &ReplyArgs) -> CliResult {
    let files = attachments(&a.attach)?;
    let wanted = ReplyTo {
        thread_id: &a.thread_id,
        all: a.all,
        from: a.from.as_deref(),
        no_quote: a.no_quote,
    };
    let mut req = reply_request(ctx.client()?, &wanted, &a.body, "the reply is empty; nothing sent")?;
    req.attachments = files;
    send_or_preview(ctx, req, a.dry_run)
}

/// What a reply answers and how: `reply`'s arguments, and `draft create --reply-to`'s.
pub(crate) struct ReplyTo<'a> {
    pub thread_id: &'a str,
    pub all: bool,
    pub from: Option<&'a str>,
    pub no_quote: bool,
}

/// A reply to a thread's latest incoming message, with its text: addressed, quoted and threaded.
pub(crate) fn reply_request(client: &Client, a: &ReplyTo, text: &BodyArgs, empty: &str) -> CliResult<SendRequest> {
    let (detail, ids) = std::thread::scope(|s| {
        let ids = s.spawn(|| client.identities());
        let detail =
            client
                .thread(a.thread_id)
                .map_err(missing("thread", a.thread_id, "list threads with `cloudmail inbox`"));
        let ids = ids
            .join()
            .unwrap_or_else(|_| Err(cloudmail_api::Error::new(ErrorKind::Network, "worker thread panicked")))
            .map_err(CliError::from);
        Ok::<_, CliError>((detail?, ids?))
    })?;
    let (identities, default) = (ids.identities, ids.default);
    let own: Vec<String> = identities.iter().map(|i| i.email.to_ascii_lowercase()).collect();
    if let Some(f) = a.from
        && !own.contains(&bare_email(f))
    {
        return Err(CliError::usage(format!("{f} is not one of your mailboxes")).hint("see `cloudmail mailbox list`"));
    }
    let default_from = default.as_ref().map(|d| d.email.as_str());
    let (mut req, quoted) = build_reply(&detail, &own, default_from, a.all, a.from)?;
    let template = if a.no_quote {
        String::new()
    } else {
        format!("\n{quoted}")
    };
    let (text, edited) = body(text, &template)?;
    if text.trim().is_empty() || (edited && text.trim() == template.trim()) {
        return Err(CliError::usage(empty));
    }
    req.text = if edited || a.no_quote {
        text
    } else {
        format!("{}{quoted}", text.trim_end())
    };
    Ok(req)
}

// ---------- files ----------

pub fn attachment(ctx: &Ctx, cmd: AttachmentCommand) -> CliResult {
    let client = ctx.client()?;
    match cmd {
        AttachmentCommand::List { thread_id } => {
            let detail = client.thread(&thread_id).map_err(missing(
                "thread",
                &thread_id,
                "list threads with `cloudmail inbox`",
            ))?;
            let atts: Vec<_> = detail
                .messages
                .iter()
                .flat_map(|m| m.attachments.iter().filter(|a| !a.inline).map(move |a| (m, a)))
                .collect();
            let human = atts
                .iter()
                .map(|(_, a)| {
                    render::clean_line(&format!(
                        "{}  {}  {}  {}",
                        a.id,
                        a.filename,
                        a.mime_type,
                        human_size(a.size)
                    ))
                })
                .collect::<Vec<_>>()
                .join("\n");
            let ids = atts.iter().map(|(_, a)| a.id.clone()).collect::<Vec<_>>();
            let summary = render::clean(&format!(
                "{} in {}",
                plural(ids.len(), "attachment"),
                detail.thread.subject
            ));
            let data: Vec<_> = atts
                .iter()
                .map(|(m, a)| json!({ "message_id": m.id, "attachment": a }))
                .collect();
            Ok(Response::new(data, summary).human(human).ids(ids).crumbs(vec![crumb(
                "save",
                "cloudmail attachment save <attachment-id> -o <path>",
                "Download an attachment",
            )]))
        }
        AttachmentCommand::Save { id, output } => {
            let dl = client.download_attachment(&id).map_err(missing(
                "attachment",
                &id,
                "list them with `cloudmail attachment list <thread-id>`",
            ))?;
            let name = safe_attachment_name(dl.filename.as_deref(), &id);
            let size = dl.bytes.len();
            if output.as_deref().is_some_and(|p| p.as_os_str() == "-") {
                std::io::stdout().write_all(&dl.bytes)?;
                return Ok(Response::silent());
            }
            // A name chosen by the sender never replaces an existing file; an explicit -o path may.
            let path = match output {
                Some(p) if !is_dir_target(&p) => p,
                dir => unused_path(target_path(dir, &name)),
            };
            std::fs::write(&path, &dl.bytes)
                .map_err(|e| CliError::generic(format!("could not write {}: {e}", path.display())))?;
            let summary = format!("Saved {} ({})", path.display(), human_size(size as i64));
            Ok(Response::new(
                json!({ "id": id, "path": path, "size": size, "content_type": dl.content_type }),
                summary,
            ))
        }
    }
}

/// The sender's filename, reduced to a plain, visible file name.
fn safe_attachment_name(filename: Option<&str>, id: &str) -> String {
    let base = filename
        .and_then(|n| n.rsplit(['/', '\\']).find(|part| !part.is_empty()))
        .map(|n| {
            n.chars()
                .map(|c| if c.is_control() { '_' } else { c })
                .collect::<String>()
        })
        .map(|n| n.trim_start_matches(['.', ' ', '\t']).trim().to_string())
        .unwrap_or_default();
    if base.is_empty() || base == "." || base == ".." {
        format!("{id}.bin")
    } else {
        base
    }
}

/// `-o` names a directory to save into rather than a file.
fn is_dir_target(p: &Path) -> bool {
    p.is_dir() || p.to_string_lossy().ends_with('/')
}

fn target_path(output: Option<PathBuf>, name: &str) -> PathBuf {
    match output {
        Some(p) if is_dir_target(&p) => p.join(name),
        Some(p) => p,
        None => PathBuf::from(name),
    }
}

pub fn raw(ctx: &Ctx, a: &RawArgs) -> CliResult {
    let bytes = ctx.client()?.raw_message(&a.id).map_err(missing(
        "raw message",
        &a.id,
        "message IDs (m_…) are in `cloudmail thread read <id> --json`; sent messages have no raw copy",
    ))?;
    match &a.output {
        Some(p) if p.as_os_str() != "-" => {
            let path = target_path(Some(p.clone()), &format!("{}.eml", a.id.replace(['/', ':'], "_")));
            std::fs::write(&path, &bytes)?;
            Ok(Response::new(
                json!({ "id": a.id, "path": path, "size": bytes.len() }),
                format!("Saved {}", path.display()),
            ))
        }
        // Without -o, raw bytes go to a terminal only when asked for explicitly with `-o -`.
        None if output::stdout_is_tty() => Err(CliError::usage(
            "raw mail is exactly what the sender wrote, escape sequences included, so it isn't printed to a terminal",
        )
        .hint(format!(
            "redirect it (`cloudmail raw {id} > message.eml`), save it with `-o message.eml`, or force it with `-o -`",
            id = a.id
        ))),
        _ => {
            std::io::stdout().write_all(&bytes)?;
            Ok(Response::silent())
        }
    }
}

// ---------- watch ----------

pub fn watch(ctx: &Ctx, a: &WatchArgs) -> CliResult {
    let client = ctx.client()?;
    let folder = a.folder.as_str();
    let fetch = |since: Option<i64>, before: Option<i64>, limit: u32| {
        client.list_threads(&ThreadQuery {
            folder: folder.into(),
            since,
            before,
            limit,
            ..Default::default()
        })
    };
    // Fetch the newest top page (for delete/update diffing) and page back if a burst exceeds one page since `since`.
    const PAGE: u32 = 100;
    let fetch_page_and_changes = |since: i64| -> cloudmail_api::Result<(Vec<ThreadSummary>, Vec<ThreadSummary>)> {
        let top = fetch(None, None, PAGE)?;
        let mut changed: Vec<ThreadSummary> = top.iter().filter(|t| t.last_at > since).cloned().collect();
        let full = top.len() == PAGE as usize;
        let mut before = top.iter().map(|t| t.last_at).min().map(|oldest| oldest + 1);
        // Only page further back if the entire first page is still newer than `since`.
        if full && top.iter().all(|t| t.last_at > since) {
            let mut seen: HashSet<String> = changed.iter().map(|x| x.id.clone()).collect();
            while let Some(b) = before {
                let page = fetch(Some(since), Some(b), PAGE)?;
                let page_full = page.len() == PAGE as usize;
                let next = page.iter().map(|t| t.last_at).min().map(|oldest| oldest + 1);
                for t in page {
                    if t.last_at > since && seen.insert(t.id.clone()) {
                        changed.push(t);
                    }
                }
                match next {
                    Some(n) if page_full && n < b => before = Some(n),
                    _ => break,
                }
            }
        }
        Ok((top, changed))
    };
    // Start from the newest activity the worker knows about, seeding the snapshot in the same request when `--since` is omitted.
    let (since, initial_known) = match a.since {
        Some(s) => (s, None),
        None => {
            let top = fetch(None, None, PAGE)?;
            let newest = top.iter().map(|t| t.last_at).max().unwrap_or(0);
            (newest, Some(snapshot_map(&top)))
        }
    };
    let mut w = Watch {
        machine: ctx.mode.is_machine(),
        since,
        known: initial_known,
        checks: 0,
        max_checks: a.max_polls,
    };
    let check = |w: &mut Watch| -> std::result::Result<Checked, CliError> {
        let result = fetch_page_and_changes(w.since);
        w.checks += 1;
        match result {
            Ok((top, mut threads)) => {
                threads.sort_by_key(|t| t.last_at);
                let mut emitted_ids = HashSet::with_capacity(threads.len());
                for t in &threads {
                    emit(t, w.machine);
                    w.since = w.since.max(t.last_at);
                    emitted_ids.insert(t.id.clone());
                }
                let full_page = top.len() == PAGE as usize;
                if let Some(prev) = &w.known {
                    let now_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
                    let (removed, updated) = diff_snapshot(prev, &top, full_page, &emitted_ids);
                    for (id, prev_folder) in removed {
                        emit_deleted(&id, &prev_folder, now_ms, w.machine);
                    }
                    for t in updated {
                        emit_updated(t, w.machine);
                    }
                }
                w.known = Some(snapshot_map(&top));
            }
            Err(e) if matches!(e.kind, ErrorKind::Unauthorized | ErrorKind::Config) => return Err(e.into()),
            Err(e) => {
                w.warn(&e);
                return Ok(if w.done() { Checked::Done } else { Checked::Failed });
            }
        }
        Ok(if w.done() { Checked::Done } else { Checked::Ok })
    };

    // The worker tells this watcher the moment mail changes, over a WebSocket; each time it does, and on every
    // (re)connection, the watcher reads what changed since the last thread it printed. A worker without that
    // (deployed before it) is asked every `--interval` seconds instead, and asked again for the socket now and then.
    const RETRY_PUSH: Duration = Duration::from_secs(10 * 60);
    let mut said = false;
    let mut failures = 0u32;
    loop {
        match client.watch_socket() {
            Ok(Some(mut push)) => {
                if !said && !w.machine {
                    eprintln!("Watching {folder} as mail arrives (Ctrl+C to stop)…");
                }
                said = true;
                let opened = Instant::now();
                match check(&mut w)? {
                    Checked::Done => return Ok(Response::silent()),
                    Checked::Failed => {}
                    Checked::Ok => loop {
                        if let Err(e) = push.wait() {
                            w.warn(&e);
                            break;
                        }
                        match check(&mut w)? {
                            Checked::Done => return Ok(Response::silent()),
                            Checked::Ok => {}
                            // Read again on the next connection, which catches up.
                            Checked::Failed => break,
                        }
                    },
                }
                drop(push);
                // A connection that held for a while reconnects at once (a deploy, a network change); one that keeps
                // ending soon after it opens backs off, to a minute.
                failures = if opened.elapsed() >= Duration::from_secs(60) {
                    1
                } else {
                    failures + 1
                };
                std::thread::sleep(backoff(failures));
            }
            Ok(None) => {
                if !said {
                    eprintln!(
                        "This worker doesn't push new mail yet (run `cloudmail setup` again to update it); checking every {}s instead.",
                        a.interval.max(1)
                    );
                }
                said = true;
                let until = Instant::now() + RETRY_PUSH;
                loop {
                    match check(&mut w)? {
                        Checked::Done => return Ok(Response::silent()),
                        Checked::Ok => failures = 0,
                        Checked::Failed => failures += 1,
                    }
                    if Instant::now() >= until {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(a.interval.max(1) * u64::from(failures.clamp(1, 6))));
                }
            }
            Err(e) if matches!(e.kind, ErrorKind::Unauthorized | ErrorKind::Config) => return Err(e.into()),
            Err(e) => {
                w.warn(&e);
                failures += 1;
                std::thread::sleep(backoff(failures));
            }
        }
    }
}

/// How long a watcher waits before connecting again after `failures` connections in a row ended early: not at all
/// after the first, then 1, 2, 4… seconds, a minute at most.
fn backoff(failures: u32) -> Duration {
    Duration::from_secs(match failures {
        0 | 1 => 0,
        n => (1u64 << (n - 2).min(6)).min(60),
    })
}

/// Snapshot entry remembered per thread across watch checks: `(last_at, folder, unread)`.
type SeenThread = (i64, String, bool);

fn snapshot_map(threads: &[ThreadSummary]) -> BTreeMap<String, SeenThread> {
    threads
        .iter()
        .map(|t| (t.id.clone(), (t.last_at, t.folder.clone(), t.unread)))
        .collect()
}

/// Diff the previous snapshot against the current top page:
/// - threads that vanished within the page's time horizon (not aged off a full page) are reported as deleted/removed;
/// - threads still present whose folder or unread state changed (and were not already emitted as new mail) are updated.
fn diff_snapshot<'a>(
    prev: &BTreeMap<String, SeenThread>,
    current: &'a [ThreadSummary],
    full_page: bool,
    already_emitted: &HashSet<String>,
) -> (Vec<(String, String)>, Vec<&'a ThreadSummary>) {
    let current_ids: HashSet<&str> = current.iter().map(|t| t.id.as_str()).collect();
    let oldest_in_page = current.iter().map(|t| t.last_at).min();
    let mut removed = Vec::new();
    for (id, (last_at, folder, _)) in prev {
        if current_ids.contains(id.as_str()) {
            continue;
        }
        // When the page is full, threads strictly older than the page's floor simply aged off page 1.
        if full_page && oldest_in_page.is_some_and(|floor| *last_at < floor) {
            continue;
        }
        removed.push((id.clone(), folder.clone()));
    }
    let mut updated = Vec::new();
    for t in current {
        if already_emitted.contains(&t.id) {
            continue;
        }
        if let Some((_, prev_folder, prev_unread)) = prev.get(&t.id)
            && (prev_folder != &t.folder || *prev_unread != t.unread)
        {
            updated.push(t);
        }
    }
    (removed, updated)
}

/// Where a `cloudmail watch` is: the newest activity printed, threads seen on the top page, and check count.
struct Watch {
    machine: bool,
    since: i64,
    known: Option<BTreeMap<String, SeenThread>>,
    checks: u64,
    max_checks: Option<u64>,
}

enum Checked {
    Ok,
    Failed,
    /// `--max-polls` reached.
    Done,
}

impl Watch {
    fn done(&self) -> bool {
        self.max_checks.is_some_and(|m| self.checks >= m)
    }

    fn warn(&self, e: &cloudmail_api::Error) {
        if self.machine {
            println!(
                "{}",
                output::json_safe(
                    &json!({ "event": "error", "code": e.kind.code(), "message": e.message }).to_string()
                )
            );
        } else {
            eprintln!("{}", output::terminal_safe(&format!("warning: {e} (retrying)")));
        }
    }
}

fn emit(t: &ThreadSummary, machine: bool) {
    if machine {
        let raw = json!({ "event": "thread", "thread": t }).to_string();
        write_watch_line(&output::json_safe(&raw));
    } else {
        let from = t.sender_str().unwrap_or_default();
        let line = format!(
            "{}  {:<8}  {}  {}  ",
            short_time(t.last_at),
            t.folder,
            render::truncate(from, 24),
            t.subject
        );
        write_watch_line(&format!(
            "{}{}",
            render::clean_line(&line),
            output::dim(&render::clean(&t.id))
        ));
    }
}

fn emit_deleted(id: &str, folder: &str, at: i64, machine: bool) {
    if machine {
        let raw = json!({ "event": "deleted", "id": id, "folder": folder, "at": at }).to_string();
        write_watch_line(&output::json_safe(&raw));
    } else {
        write_watch_line(&format!(
            "{}  {:<8}  deleted  {}",
            short_time(at),
            render::clean(folder),
            output::dim(&render::clean(id))
        ));
    }
}

fn emit_updated(t: &ThreadSummary, machine: bool) {
    if machine {
        let raw = json!({ "event": "updated", "thread": t }).to_string();
        write_watch_line(&output::json_safe(&raw));
    } else {
        let state = if t.unread { "unread" } else { "read" };
        write_watch_line(&format!(
            "{}  {:<8}  {state:<7}  {}  {}",
            short_time(t.last_at),
            render::clean(&t.folder),
            render::clean_line(&t.subject),
            output::dim(&render::clean(&t.id))
        ));
    }
}

fn write_watch_line(line: &str) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
        std::process::exit(exit::OK); // reader went away
    }
}

/// Single-call snapshot for status bars: unread Inbox threads + pending Screener senders.
/// Uses `GET /api/boot` (1 HTTP round-trip) and falls back to parallel legacy endpoints on older workers.
pub fn bar(ctx: &Ctx, a: &BarArgs) -> CliResult {
    let client = ctx.client()?;
    let limit = a.limit.max(1);
    let (inbox, screener, screener_ok) = match client.boot_try("inbox", limit, true)? {
        Some(mut boot) => {
            boot.threads.retain(|t| t.unread);
            (boot.threads, boot.screener, true)
        }
        None => std::thread::scope(|s| -> CliResult<_> {
            let screener_handle = s.spawn(|| client.screener());
            let mut inbox = client.list_threads(&ThreadQuery {
                folder: "inbox".into(),
                limit,
                unread: true,
                ..Default::default()
            })?;
            inbox.retain(|t| t.unread);
            let (screener, screener_ok) = match screener_handle.join() {
                Ok(Ok(senders)) => (senders, true),
                _ => (Vec::new(), false),
            };
            Ok((inbox, screener, screener_ok))
        })?,
    };
    let summary = match (inbox.len(), screener.len()) {
        (0, 0) if screener_ok => "no unread mail".to_string(),
        (u, 0) => format!("{} unread", plural(u, "thread")),
        (0, w) => format!("{} waiting in the Screener", plural(w, "sender")),
        (u, w) => format!("{} unread, {} waiting", plural(u, "thread"), plural(w, "sender")),
    };
    let mut crumbs = vec![crumb("inbox", "cloudmail inbox --unread", "List unread Inbox threads")];
    if !screener.is_empty() {
        crumbs.insert(0, crumb("screener", "cloudmail screener", "Decide on waiting senders"));
    }
    let data = json!({
        "inbox": inbox,
        "screener": screener,
        "screener_ok": screener_ok,
    });
    let mut resp = match ctx.mode {
        Mode::Json | Mode::Quiet => Response::new(data, &summary),
        _ => Response::from_value(serde_json::Value::Null, &summary),
    }
    .crumbs(crumbs)
    .meta("limit", limit);
    match ctx.mode {
        Mode::Human | Mode::Markdown => {
            let mut human = render::threads(&inbox, false);
            if !screener.is_empty() {
                if !human.is_empty() {
                    human.push_str("\n\n");
                }
                human.push_str(&render::screener(&screener));
            }
            resp = resp.human(human);
        }
        Mode::Ids | Mode::Count => resp = resp.ids(inbox.into_iter().map(|t| t.id).collect()),
        Mode::Json | Mode::Quiet => {}
    }
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cloudmail_api::{Address, Message, MessageAuth};

    #[test]
    fn attachment_names_are_plain_and_never_clobber() {
        assert_eq!(safe_attachment_name(Some(".bashrc"), "a1"), "bashrc");
        assert_eq!(safe_attachment_name(Some("../../etc/passwd"), "a1"), "passwd");
        assert_eq!(safe_attachment_name(Some(r"..\..\secret.txt"), "a1"), "secret.txt");
        assert_eq!(safe_attachment_name(Some(".."), "a1"), "a1.bin");
        assert_eq!(safe_attachment_name(Some(". .."), "a1"), "a1.bin");
        assert_eq!(safe_attachment_name(None, "a1"), "a1.bin");
        assert_eq!(safe_attachment_name(Some("x\x1b]0;T\x07.pdf"), "a1"), "x_]0;T_.pdf");
        let dir = std::env::temp_dir().join(format!("cm-att-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("invoice.pdf"), "old").unwrap();
        assert_eq!(unused_path(dir.join("invoice.pdf")), dir.join("invoice (1).pdf"));
        assert_eq!(unused_path(dir.join("new.pdf")), dir.join("new.pdf"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn addr(name: &str, email: &str) -> Address {
        Address {
            name: Some(name.into()),
            email: email.into(),
        }
    }

    fn detail() -> ThreadDetail {
        ThreadDetail {
            thread: ThreadSummary {
                id: "t_1".into(),
                to_address: Some("support@example.org".into()),
                ..Default::default()
            },
            messages: vec![
                Message {
                    id: "m_1".into(),
                    from: addr("Joe", "joe@x.com"),
                    to: vec![addr("", "support@example.org"), addr("Ops", "ops@x.com")],
                    cc: vec![addr("", "hi@example.com"), addr("Ann", "ann@x.com")],
                    subject: "Order".into(),
                    text: Some("Where is it?".into()),
                    auth: Some(MessageAuth {
                        dmarc: Some("pass".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                Message {
                    id: "m_2".into(),
                    outgoing: true,
                    from: addr("", "support@example.org"),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn reply_targets_latest_incoming_and_right_mailbox() {
        let own = vec!["hi@example.com".to_string(), "support@example.org".to_string()];
        let (req, quoted) = build_reply(&detail(), &own, Some("hi@example.com"), false, None).unwrap();
        assert_eq!(req.from.as_deref(), Some("support@example.org"));
        assert_eq!(req.to, vec!["Joe <joe@x.com>"]);
        assert!(req.cc.is_empty());
        assert_eq!(req.subject, "Re: Order");
        assert_eq!(req.reply_to_message_id.as_deref(), Some("m_1"));
        assert!(quoted.contains("> Where is it?"));
    }

    #[test]
    fn reply_all_excludes_own_addresses() {
        let own = vec!["hi@example.com".to_string(), "support@example.org".to_string()];
        let (req, _) = build_reply(&detail(), &own, None, true, None).unwrap();
        assert_eq!(req.cc, vec!["Ops <ops@x.com>", "Ann <ann@x.com>"]);
    }

    #[test]
    fn reply_honours_reply_to_and_from_override() {
        let mut d = detail();
        d.messages[0].reply_to = vec![addr("", "replies@x.com")];
        let own = vec!["hi@example.com".to_string(), "support@example.org".to_string()];
        let (req, _) = build_reply(&d, &own, None, false, Some("hi@example.com")).unwrap();
        assert_eq!(req.to, vec!["replies@x.com"]);
        assert_eq!(req.from.as_deref(), Some("hi@example.com"));
    }

    #[test]
    fn target_paths() {
        assert_eq!(target_path(None, "a.pdf"), PathBuf::from("a.pdf"));
        assert_eq!(
            target_path(Some(PathBuf::from("out/")), "a.pdf"),
            PathBuf::from("out/a.pdf")
        );
        assert_eq!(
            target_path(Some(PathBuf::from("x.pdf")), "a.pdf"),
            PathBuf::from("x.pdf")
        );
    }

    #[test]
    fn diff_snapshot_detects_deletes_and_updates_without_false_rolloff() {
        let mk = |id: &str, folder: &str, unread: bool, last_at: i64| ThreadSummary {
            id: id.into(),
            folder: folder.into(),
            unread,
            last_at,
            ..Default::default()
        };
        let prev = snapshot_map(&[
            mk("t_new", "inbox", true, 3000),
            mk("t_del", "inbox", true, 2000),
            mk("t_old", "inbox", true, 500),
        ]);
        // Full page starting at floor=1000: `t_del` (2000 >= 1000) disappeared -> deleted;
        // `t_old` (500 < 1000) aged off page 1 -> NOT deleted; `t_new` marked read -> updated.
        let current = vec![mk("t_new", "inbox", false, 3000), mk("t_floor", "inbox", true, 1000)];
        let (removed, updated) = diff_snapshot(&prev, &current, true, &HashSet::new());
        assert_eq!(removed, vec![("t_del".to_string(), "inbox".to_string())]);
        assert_eq!(updated.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["t_new"]);
    }
}
