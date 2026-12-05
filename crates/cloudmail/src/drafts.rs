//! Drafts: a message written and kept, which nothing sends until `draft send` (or the app's Send) is asked for.
//! A draft lives where its account keeps drafts (Gmail's Drafts, HEY's, iCloud Mail's Drafts mailbox), so the
//! account's other apps show it too, and in the worker for your own domains.

use serde_json::json;

use cloudmail_api::text::{format_addresses, human_size, long_time, short_time};
use cloudmail_api::{Draft, DraftEdit, ErrorKind, SendRequest};

use crate::Ctx;
use crate::cli::*;
use crate::mail::{ReplyTo, addresses, attachments, body, confirm, missing, plural, reply_request};
use crate::output::{self, CliError, CliResult, Response, bold, crumb, dim};
use crate::render::{self, clean, clean_line, md, pad, truncate};
use crate::sources::{self, How};

const LIST_HINT: &str = "list drafts with `cloudmail draft list`";

pub fn draft(ctx: &Ctx, cmd: DraftCommand) -> CliResult {
    match cmd {
        DraftCommand::Create(a) => create(ctx, &a),
        DraftCommand::List => list(ctx),
        DraftCommand::Show { id } => show(ctx, &id),
        DraftCommand::Edit(a) => edit(ctx, &a),
        DraftCommand::Send { id } => send(ctx, &id),
        DraftCommand::Delete { ids, yes } => delete(ctx, &ids, yes),
    }
}

/// Whom a draft is to, for a summary: "Ann, bo@example.com", or that nobody is named yet.
fn to_text(d: &Draft) -> String {
    if d.to.is_empty() {
        "no recipient yet".into()
    } else {
        format!("to {}", d.to.iter().map(|a| a.display()).collect::<Vec<_>>().join(", "))
    }
}

/// " with 2 attachments", or nothing.
fn with_files(n: usize) -> String {
    if n == 0 {
        String::new()
    } else {
        format!(" with {}", plural(n, "attachment"))
    }
}

fn draft_crumbs(id: &str) -> Vec<output::Breadcrumb> {
    let id = output::shell_arg(id);
    vec![
        crumb("show", &format!("cloudmail draft show {id}"), "Read the draft back"),
        crumb(
            "edit",
            &format!("cloudmail draft edit {id} -m <text>"),
            "Change it (only what you name)",
        ),
        crumb("send", &format!("cloudmail draft send {id}"), "Send it, when asked to"),
        crumb("delete", &format!("cloudmail draft delete {id} --yes"), "Delete it"),
    ]
}

fn create(ctx: &Ctx, a: &DraftCreateArgs) -> CliResult {
    let files = attachments(&a.attach)?;
    let mail = ctx.mail()?;
    let mut req = match &a.reply_to {
        Some(thread_id) => {
            let wanted = ReplyTo {
                thread_id,
                all: a.all,
                from: a.from.as_deref(),
                no_quote: a.no_quote,
            };
            let mut req = reply_request(mail, &wanted, &a.body, "the reply is empty; nothing saved")?;
            // A reply is addressed by what it answers; anyone named is added, and a subject replaces its own.
            if !a.to.is_empty() {
                req.to = addresses(&a.to);
            }
            req.cc.extend(addresses(&a.cc));
            req.bcc.extend(addresses(&a.bcc));
            if let Some(subject) = &a.subject {
                req.subject = subject.clone();
            }
            req
        }
        None => {
            let (text, _) = body(&a.body, "")?;
            if text.trim().is_empty() {
                return Err(CliError::usage("the message body is empty; nothing saved"));
            }
            SendRequest {
                from: a.from.clone(),
                to: addresses(&a.to),
                cc: addresses(&a.cc),
                bcc: addresses(&a.bcc),
                subject: a.subject.clone().unwrap_or_default(),
                text,
                reply_to_message_id: None,
                attachments: Vec::new(),
            }
        }
    };
    req.attachments = files;
    let n = req.attachments.len();
    let saved = mail.create_draft(&req)?;
    let summary = clean_line(&format!(
        "Draft saved, not sent: \"{}\" {}{} ({})",
        saved.subject,
        to_text(&saved),
        with_files(n),
        saved.id
    ));
    Ok(Response::new(&saved, summary)
        .human(show_human(&saved))
        .markdown(show_markdown(&saved))
        .ids(vec![saved.id.clone()])
        .crumbs(draft_crumbs(&saved.id)))
}

fn list(ctx: &Ctx) -> CliResult {
    let (drafts, warnings) = ctx.mail()?.drafts()?;
    sources::say_drafts(How::Listed, &drafts);
    let rows: Vec<_> = drafts.iter().map(Draft::summary).collect();
    // A listing gives each draft's first words (HEY and iCloud Mail list no more); `draft show` reads one whole.
    let data: Vec<serde_json::Value> = drafts
        .iter()
        .zip(&rows)
        .map(|(d, row)| {
            let mut v = serde_json::to_value(d).unwrap_or_default();
            if let Some(o) = v.as_object_mut() {
                o.remove("text");
                o.insert("snippet".into(), json!(row.snippet));
            }
            v
        })
        .collect();
    let id_w = drafts.iter().map(|d| d.id.chars().count()).max().unwrap_or(0);
    let subject_w = render::width().saturating_sub(id_w + 22 + 10 + 6).max(20);
    let human = drafts
        .iter()
        .map(|d| {
            let to = if d.to_line().is_empty() {
                "(no recipient)".to_string()
            } else {
                d.to_line()
            };
            let mut subject = clean_line(&d.subject);
            if !d.attachments.is_empty() {
                subject.push_str(" 📎");
            }
            format!(
                "  {} {} {} {}",
                dim(&pad(&d.id, id_w)),
                pad(&truncate(&clean_line(&to), 22), 22),
                pad(&truncate(&subject, subject_w), subject_w),
                dim(&short_time(d.updated_at)),
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut markdown = String::from("| ID | To | Subject | Saved |\n|---|---|---|---|");
    for d in &drafts {
        markdown.push_str(&format!(
            "\n| `{}` | {} | {} | {} |",
            d.id,
            md(&d.to_line()),
            md(&d.subject),
            short_time(d.updated_at)
        ));
    }
    let crumbs = vec![
        crumb("show", "cloudmail draft show <draft-id>", "Read a draft whole"),
        crumb(
            "edit",
            "cloudmail draft edit <draft-id> -m <text>",
            "Change a draft (only what you name)",
        ),
        crumb("send", "cloudmail draft send <draft-id>", "Send a draft, when asked to"),
        crumb(
            "create",
            "cloudmail draft create --to <email> --subject <subject> -m <text>",
            "Write a new draft",
        ),
    ];
    Ok(Response::new(&data, plural(drafts.len(), "draft"))
        .human(human)
        .markdown(markdown)
        .ids(drafts.iter().map(|d| d.id.clone()).collect())
        .crumbs(crumbs)
        .warnings(&warnings, ctx.mode))
}

fn show(ctx: &Ctx, id: &str) -> CliResult {
    let d = ctx.mail()?.draft(id).map_err(missing("draft", id, LIST_HINT))?;
    sources::say_drafts(How::Read, std::slice::from_ref(&d));
    let summary = clean_line(&format!(
        "Draft \"{}\" {}{}, not sent",
        d.subject,
        to_text(&d),
        with_files(d.attachments.len())
    ));
    Ok(Response::new(&d, summary)
        .human(show_human(&d))
        .markdown(show_markdown(&d))
        .ids(vec![d.id.clone()])
        .crumbs(draft_crumbs(&d.id)))
}

fn show_human(d: &Draft) -> String {
    let subject = if d.subject.trim().is_empty() {
        "(no subject)"
    } else {
        d.subject.as_str()
    };
    let mut head = vec![d.id.clone(), "draft".into()];
    let account = render::account_tag(d.account.as_deref());
    if !account.is_empty() {
        head.push(account);
    }
    if d.updated_at > 0 {
        head.push(format!("saved {}", long_time(d.updated_at)));
    }
    let mut out = format!(
        "{}\n{}\n",
        bold(&clean_line(subject)),
        dim(&clean_line(&head.join(" · ")))
    );
    let mut field = |name: &str, value: String| {
        if !value.is_empty() {
            out.push_str(&format!("\n{} {}", dim(&format!("{name}:")), clean_line(&value)));
        }
    };
    field("From", d.from.clone());
    field("To", format_addresses(&d.to));
    field("Cc", format_addresses(&d.cc));
    field("Bcc", format_addresses(&d.bcc));
    field("Reply in", d.thread_id.clone().unwrap_or_default());
    out.push_str(&format!("\n\n{}", clean(d.text.trim_end())));
    if !d.attachments.is_empty() {
        out.push('\n');
        for a in &d.attachments {
            out.push_str(&format!(
                "\n📎 {} ({}, {}) {}",
                clean_line(&a.filename),
                clean_line(&a.mime_type),
                human_size(a.size),
                dim(&clean_line(&a.id))
            ));
        }
    }
    out
}

fn show_markdown(d: &Draft) -> String {
    let mut out = format!("# {}\n\n- Draft: `{}`", md(&d.subject), d.id);
    for (name, value) in [
        ("From", d.from.clone()),
        ("To", format_addresses(&d.to)),
        ("Cc", format_addresses(&d.cc)),
        ("Bcc", format_addresses(&d.bcc)),
    ] {
        if !value.is_empty() {
            out.push_str(&format!("\n- {name}: {}", md(&value)));
        }
    }
    for a in &d.attachments {
        out.push_str(&format!("\n- Attachment: {} ({})", md(&a.filename), human_size(a.size)));
    }
    out.push_str(&format!("\n\n{}", clean(d.text.trim_end())));
    out
}

fn edit(ctx: &Ctx, a: &DraftEditArgs) -> CliResult {
    let files = attachments(&a.attach)?;
    let mail = ctx.mail()?;
    // Only a body that was named replaces the text: stdin is read for `-m -` alone.
    let text = if a.body.message.is_some() || a.body.message_file.is_some() {
        let (text, _) = body(&a.body, "")?;
        if text.trim().is_empty() {
            return Err(CliError::usage("the new text is empty; nothing changed")
                .hint("to drop the draft, `cloudmail draft delete`"));
        }
        Some(text)
    } else {
        None
    };
    let keep = if a.detach.is_empty() {
        None
    } else {
        let now = mail.draft(&a.id).map_err(missing("draft", &a.id, LIST_HINT))?;
        if let Some(name) = a
            .detach
            .iter()
            .find(|n| !now.attachments.iter().any(|f| &f.filename == *n))
        {
            let has: Vec<&str> = now.attachments.iter().map(|f| f.filename.as_str()).collect();
            return Err(
                CliError::usage(format!("the draft has no file named {name}")).hint(if has.is_empty() {
                    "it has no files that `cloudmail draft show` lists".to_string()
                } else {
                    format!("it has: {}", has.join(", "))
                }),
            );
        }
        Some(
            now.attachments
                .iter()
                .filter(|f| !a.detach.contains(&f.filename))
                .map(|f| f.id.clone())
                .collect(),
        )
    };
    let change = DraftEdit {
        from: a.from.clone(),
        to: a.to.as_deref().map(addresses),
        cc: a.cc.as_deref().map(addresses),
        bcc: a.bcc.as_deref().map(addresses),
        subject: a.subject.clone(),
        text,
        keep,
        add: files,
    };
    if change.is_empty() {
        return Err(CliError::usage("nothing to change").hint(
            "name what changes: --to, --cc, --bcc, --from, --subject, -m <text>, --attach <file>, --detach <name>",
        ));
    }
    let saved = mail
        .update_draft(&a.id, &change)
        .map_err(missing("draft", &a.id, LIST_HINT))?;
    let mut summary = clean_line(&format!(
        "Draft changed, not sent: \"{}\" {} ({})",
        saved.subject,
        to_text(&saved),
        saved.id
    ));
    if saved.id != a.id {
        // iCloud Mail saves a changed draft as a new message.
        summary.push_str(&format!("; its ID was {}", a.id));
    }
    Ok(Response::new(&saved, summary)
        .human(show_human(&saved))
        .markdown(show_markdown(&saved))
        .ids(vec![saved.id.clone()])
        .crumbs(draft_crumbs(&saved.id)))
}

fn send(ctx: &Ctx, id: &str) -> CliResult {
    let resp = ctx.mail()?.send_draft(id).map_err(|e| {
        let no_recipient = e.kind == ErrorKind::BadRequest && e.message.contains("no recipient");
        let err = missing("draft", id, LIST_HINT)(e);
        if no_recipient {
            err.hint(format!(
                "add one: `cloudmail draft edit {} --to <email>`",
                output::shell_arg(id)
            ))
        } else {
            err
        }
    })?;
    let mut summary = format!("Sent draft {id}");
    if let Some(w) = &resp.warning {
        // The mail went out: retrying would send it twice.
        summary.push_str(&format!(" (warning: {w})"));
    }
    let mut crumbs = vec![crumb("sent", "cloudmail sent", "List sent threads")];
    let ids = resp.thread_id.clone().into_iter().collect::<Vec<_>>();
    if let Some(thread) = &resp.thread_id {
        crumbs.insert(
            0,
            crumb(
                "read",
                &format!("cloudmail thread read {}", output::shell_arg(thread)),
                "See the conversation",
            ),
        );
    }
    Ok(Response::new(&resp, summary).ids(ids).crumbs(crumbs))
}

fn delete(ctx: &Ctx, ids: &[String], yes: bool) -> CliResult {
    let mail = ctx.mail()?;
    confirm(yes, &format!("Delete {}?", plural(ids.len(), "draft")))?;
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for id in ids {
        match mail.delete_draft(id) {
            Ok(()) => done.push(id.clone()),
            Err(e) => failed.push((id.clone(), e)),
        }
    }
    let summary = format!("{} deleted", plural(done.len(), "draft"));
    let Some((first_id, first)) = failed.first() else {
        return Ok(Response::new(json!({ "done": done, "failed": [] }), summary).ids(done));
    };
    if done.is_empty() {
        return Err(missing("draft", first_id, LIST_HINT)(first.clone()));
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
