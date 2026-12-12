//! Drafts: a message written and kept, which nothing sends until `draft send` (or the app's Send) is asked for.
//! A draft is kept in the worker.

use serde_json::json;

use cloudmail_api::text::{Clock, format_addresses, human_size, long_time};
use cloudmail_api::{Draft, DraftEdit, ErrorKind, SendRequest};

use crate::Ctx;
use crate::cli::*;
use crate::mail::{
    ReplyTo, addresses, attachments, body, confirm, each_item, missing, plural, reply_request, sent_response,
    with_attachments,
};
use crate::output::{self, CliError, CliResult, Mode, Response, bold, crumb, dim};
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

pub(crate) fn draft_crumbs(id: &str) -> Vec<output::Breadcrumb> {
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
    let client = ctx.client()?;
    let mut req = match &a.reply_to {
        Some(thread_id) => {
            let wanted = ReplyTo {
                thread_id,
                all: a.all,
                from: a.from.as_deref(),
                no_quote: a.no_quote,
            };
            let mut req = reply_request(client, &wanted, &a.body, "the reply is empty; nothing saved")?;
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
    let saved = client.create_draft(&req)?;
    let summary = clean_line(&format!(
        "Draft saved, not sent: \"{}\" {}{} ({})",
        saved.subject,
        to_text(&saved),
        with_attachments(n),
        saved.id
    ));
    Ok(Response::new(&saved, summary)
        .human(show_human(&saved))
        .markdown(show_markdown(&saved))
        .ids(vec![saved.id.clone()])
        .crumbs(draft_crumbs(&saved.id)))
}

fn list(ctx: &Ctx) -> CliResult {
    let drafts = ctx.client()?.drafts()?;
    sources::say_drafts(How::Listed, &drafts);
    let summary = plural(drafts.len(), "draft");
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
    let mut resp = match ctx.mode {
        Mode::Json | Mode::Quiet => {
            // A listing gives each draft's first words; `draft show` reads one whole.
            let data: Vec<serde_json::Value> = drafts
                .iter()
                .map(|d| {
                    let mut v = serde_json::to_value(d).unwrap_or_default();
                    if let Some(o) = v.as_object_mut() {
                        o.remove("text");
                        o.insert("snippet".into(), json!(cloudmail_api::text::snippet(&d.text, 200)));
                    }
                    v
                })
                .collect();
            Response::new(&data, summary)
        }
        _ => Response::from_value(serde_json::Value::Null, summary),
    }
    .crumbs(crumbs);
    match ctx.mode {
        Mode::Human => {
            let clock = Clock::now();
            let id_w = drafts.iter().map(|d| d.id.chars().count()).max().unwrap_or(0);
            let subject_w = render::width().saturating_sub(id_w + 22 + 10 + 6).max(20);
            let human = drafts
                .iter()
                .map(|d| {
                    let to_line = d.to_line();
                    let to = if to_line.is_empty() {
                        "(no recipient)"
                    } else {
                        to_line.as_str()
                    };
                    let mut subject = clean_line(&d.subject);
                    if !d.attachments.is_empty() {
                        subject.push_str(" 📎");
                    }
                    format!(
                        "  {} {} {} {}",
                        dim(&pad(&d.id, id_w)),
                        pad(&truncate(&clean_line(to), 22), 22),
                        pad(&truncate(&subject, subject_w), subject_w),
                        dim(&clock.short_time(d.updated_at)),
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            resp = resp.human(human);
        }
        Mode::Markdown => {
            let clock = Clock::now();
            let mut markdown = String::from("| ID | To | Subject | Saved |\n|---|---|---|---|");
            for d in &drafts {
                markdown.push_str(&format!(
                    "\n| `{}` | {} | {} | {} |",
                    d.id,
                    md(&d.to_line()),
                    md(&d.subject),
                    clock.short_time(d.updated_at)
                ));
            }
            resp = resp.markdown(markdown);
        }
        Mode::Ids | Mode::Count => resp = resp.ids(drafts.into_iter().map(|d| d.id).collect()),
        Mode::Json | Mode::Quiet => {}
    }
    Ok(resp)
}

fn show(ctx: &Ctx, id: &str) -> CliResult {
    let d = ctx.client()?.draft(id).map_err(missing("draft", id, LIST_HINT))?;
    sources::say_drafts(How::Read, std::slice::from_ref(&d));
    let summary = clean_line(&format!(
        "Draft \"{}\" {}{}, not sent",
        d.subject,
        to_text(&d),
        with_attachments(d.attachments.len())
    ));
    Ok(Response::new(&d, summary)
        .human(show_human(&d))
        .markdown(show_markdown(&d))
        .ids(vec![d.id.clone()])
        .crumbs(draft_crumbs(&d.id)))
}

pub(crate) fn show_human(d: &Draft) -> String {
    let subject = if d.subject.trim().is_empty() {
        "(no subject)"
    } else {
        d.subject.as_str()
    };
    let mut head = vec![d.id.clone(), "draft".into()];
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

pub(crate) fn show_markdown(d: &Draft) -> String {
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
    let client = ctx.client()?;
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
        let now = client.draft(&a.id).map_err(missing("draft", &a.id, LIST_HINT))?;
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
    let saved = client
        .update_draft(&a.id, &change)
        .map_err(missing("draft", &a.id, LIST_HINT))?;
    let summary = clean_line(&format!(
        "Draft changed, not sent: \"{}\" {} ({})",
        saved.subject,
        to_text(&saved),
        saved.id
    ));
    Ok(Response::new(&saved, summary)
        .human(show_human(&saved))
        .markdown(show_markdown(&saved))
        .ids(vec![saved.id.clone()])
        .crumbs(draft_crumbs(&saved.id)))
}

fn send(ctx: &Ctx, id: &str) -> CliResult {
    let resp = ctx.client()?.send_draft(id).map_err(|e| {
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
    sent_response(&resp, format!("Sent draft {id}"), "See the conversation")
}

fn delete(ctx: &Ctx, ids: &[String], yes: bool) -> CliResult {
    let client = ctx.client()?;
    confirm(yes, &format!("Delete {}?", plural(ids.len(), "draft")))?;
    each_item(
        ids,
        "draft",
        "deleted",
        |id, err| missing("draft", id, LIST_HINT)(err),
        |id| client.delete_draft(id),
    )
}
