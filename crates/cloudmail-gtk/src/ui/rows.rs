//! The rows of the mail list and the Screener. They are built again from their data after a switch of language
//! (`Ui::relabel`), so their text is written once, in the language of the moment.

use gtk::{pango, prelude::*};
use omui::tr;

use crate::api::{Label, PendingSender, ThreadSummary};
use crate::format::short_time;
use crate::util::subject_or_placeholder;

fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .single_line_mode(true)
        .build();
    l.add_css_class(class);
    l
}

/// A label's colour as it can be drawn: `#rrggbb`, or a grey for anything else the worker might hold.
pub fn safe_color(color: &str) -> &str {
    let hex = color.strip_prefix('#').unwrap_or("");
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        color
    } else {
        "#888888"
    }
}

/// A dot in the label's colour, for its chip, its sidebar row and its picker line.
pub fn color_dot(color: &str) -> gtk::Label {
    let dot = gtk::Label::new(None);
    dot.set_markup(&format!("<span foreground=\"{}\">⬤</span>", safe_color(color)));
    dot.add_css_class("label-dot");
    dot
}

/// A label as a thread shows it: its colour and its name.
pub fn label_chip(l: &Label) -> gtk::Box {
    let chip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    chip.add_css_class("label-chip");
    chip.append(&color_dot(&l.color));
    let name = gtk::Label::builder()
        .label(&l.name)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(16)
        .single_line_mode(true)
        .build();
    chip.append(&name);
    chip
}

/// `default_email` hides the receiving-address label for mail sent to your main address.
pub fn thread_row(t: &ThreadSummary, sent_view: bool, default_email: Option<&str>) -> gtk::ListBoxRow {
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let dot = label(if t.unread { "●" } else { " " }, "unread-dot");
    top.append(&dot);
    let who = t.sender().unwrap_or_else(|| tr("(unknown)"));
    let who = if t.message_count > 1 {
        format!("{who} ({})", omui::i18n::format_int(t.message_count))
    } else {
        who
    };
    let sender = label(&who, "sender");
    sender.set_hexpand(true);
    top.append(&sender);
    if t.has_draft {
        let draft = label(&tr("Draft"), "draft-mark");
        draft.set_tooltip_text(Some(&tr("A reply waits in Drafts")));
        top.append(&draft);
    }
    if t.starred {
        let star = label("★", "star");
        star.set_tooltip_text(Some(&tr("Starred")));
        top.append(&star);
    }
    if t.has_attachments {
        let clip = omui::icon(omui::icons::name::ATTACH);
        clip.set_pixel_size(12);
        clip.add_css_class("time");
        top.append(&clip);
    }
    if t.last_at > 0 {
        top.append(&label(&short_time(t.last_at), "time"));
    }

    let subject = subject_or_placeholder(&t.subject);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 2);
    body.append(&top);
    let subject = label(&subject, "subject");
    subject.set_margin_start(16);
    body.append(&subject);
    let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bottom.set_margin_start(16);
    let snippet = label(&t.snippet, "snippet");
    snippet.set_hexpand(true);
    bottom.append(&snippet);
    for l in &t.labels {
        bottom.append(&label_chip(l));
    }
    if let (Some(to), Some(default)) = (t.to_address.as_deref(), default_email)
        && !sent_view
        && !to.eq_ignore_ascii_case(default)
    {
        // Not ellipsized: the snippet gives way so the address stays readable.
        let to_label = gtk::Label::new(Some(to));
        to_label.add_css_class("time");
        to_label.set_tooltip_text(Some(&omui::tr!("Sent to {}", to)));
        bottom.append(&to_label);
    }
    body.append(&bottom);
    if t.unread {
        body.add_css_class("unread");
    }
    gtk::ListBoxRow::builder().child(&body).build()
}

pub fn set_row_unread(row: &gtk::ListBoxRow, unread: bool) {
    let Some(body) = row.child() else { return };
    if unread {
        body.add_css_class("unread");
    } else {
        body.remove_css_class("unread");
    }
    if let Some(dot) = body
        .first_child()
        .and_then(|top| top.first_child())
        .and_then(|w| w.downcast::<gtk::Label>().ok())
    {
        dot.set_label(if unread { "●" } else { " " });
    }
}

pub struct SenderRow {
    pub row: gtk::ListBoxRow,
    pub approve: gtk::Button,
    pub block: gtk::Button,
}

pub fn sender_row(s: &PendingSender) -> SenderRow {
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let name = label(&s.display(), "sender");
    name.set_hexpand(true);
    top.append(&name);
    if s.last_at > 0 {
        top.append(&label(&short_time(s.last_at), "time"));
    }
    text.append(&top);
    if s.display() != s.email {
        text.append(&label(&s.email, "snippet"));
    }
    let subject = subject_or_placeholder(s.last_subject.as_deref().unwrap_or(""));
    let line = if s.thread_count > 1 {
        omui::trn!("{n} emails · {}", s.thread_count, subject)
    } else {
        subject
    };
    text.append(&label(&line, "subject"));
    text.add_css_class("unread");

    let approve = gtk::Button::builder()
        .label(tr("Yes"))
        .tooltip_text(tr("Let them in (y)"))
        .build();
    approve.add_css_class("suggested-action");
    let block = gtk::Button::builder()
        .label(tr("No"))
        .tooltip_text(tr("Block them (n)"))
        .build();
    block.add_css_class("destructive-action");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    buttons.set_valign(gtk::Align::Center);
    buttons.append(&approve);
    buttons.append(&block);

    let body = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    body.append(&text);
    body.append(&buttons);
    SenderRow {
        row: gtk::ListBoxRow::builder().child(&body).build(),
        approve,
        block,
    }
}
