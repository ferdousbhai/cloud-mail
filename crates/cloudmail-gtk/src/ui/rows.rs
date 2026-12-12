//! The rows of the mail list and the Screener. The mail list uses a virtualized `gtk::ListView` with a small pool
//! of recycled [`ThreadRowWidgets`], updating only changed properties in place so scrolling and refreshes stay smooth
//! even with thousands of conversations.

use std::cell::{Cell, RefCell};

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

#[inline]
fn set_label_if_changed(label: &gtk::Label, text: &str) {
    if label.label().as_str() != text {
        label.set_label(text);
    }
}

#[inline]
fn set_visible_if_changed(widget: &impl IsA<gtk::Widget>, visible: bool) {
    if widget.is_visible() != visible {
        widget.set_visible(visible);
    }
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

/// Shared view state consulted when binding visible thread rows.
#[derive(Default)]
pub struct ListRenderCtx {
    pub sent_view: bool,
    pub drafts: bool,
    pub default_email: Option<String>,
    /// Incremented on every language switch so static translated tooltips/badges update lazily on bind.
    pub lang_gen: u64,
}

struct ChipWidgets {
    container: gtk::Box,
    dot: gtk::Label,
    name: gtk::Label,
    last_color: RefCell<String>,
}

impl ChipWidgets {
    fn new(l: &Label) -> Self {
        let container = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        container.add_css_class("label-chip");
        let color = safe_color(&l.color);
        let dot = color_dot(color);
        container.append(&dot);
        let name = gtk::Label::builder()
            .label(&l.name)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(16)
            .single_line_mode(true)
            .build();
        container.append(&name);
        Self {
            container,
            dot,
            name,
            last_color: RefCell::new(color.to_owned()),
        }
    }

    fn update(&self, l: &Label) {
        let color = safe_color(&l.color);
        if self.last_color.borrow().as_str() != color {
            self.dot.set_markup(&format!("<span foreground=\"{color}\">⬤</span>"));
            *self.last_color.borrow_mut() = color.to_owned();
        }
        set_label_if_changed(&self.name, &l.name);
        set_visible_if_changed(&self.container, true);
    }
}

/// Reusable widget tree for one visible slot of the virtualized thread `ListView`.
pub struct ThreadRowWidgets {
    pub body: gtk::Box,
    dot: gtk::Label,
    sender: gtk::Label,
    draft: gtk::Label,
    star: gtk::Label,
    clip: gtk::Image,
    time: gtk::Label,
    subject: gtk::Label,
    snippet: gtk::Label,
    labels_box: gtk::Box,
    chips: RefCell<Vec<ChipWidgets>>,
    to_label: gtk::Label,
    last_to: RefCell<String>,
    last_lang_gen: Cell<u64>,
}

impl ThreadRowWidgets {
    pub fn new() -> Self {
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let dot = label(" ", "unread-dot");
        top.append(&dot);
        let sender = label("", "sender");
        sender.set_hexpand(true);
        top.append(&sender);

        let draft = label(&tr("Draft"), "draft-mark");
        draft.set_tooltip_text(Some(&tr("A reply waits in Drafts")));
        draft.set_visible(false);
        top.append(&draft);

        let star = label("★", "star");
        star.set_tooltip_text(Some(&tr("Starred")));
        star.set_visible(false);
        top.append(&star);

        let clip = omui::icon(omui::icons::name::ATTACH);
        clip.set_pixel_size(12);
        clip.add_css_class("time");
        clip.set_visible(false);
        top.append(&clip);

        let time = label("", "time");
        time.set_visible(false);
        top.append(&time);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 2);
        body.append(&top);

        let subject = label("", "subject");
        subject.set_margin_start(16);
        body.append(&subject);

        let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bottom.set_margin_start(16);
        let snippet = label("", "snippet");
        snippet.set_hexpand(true);
        bottom.append(&snippet);

        let labels_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        labels_box.set_visible(false);
        bottom.append(&labels_box);

        // Not ellipsized: the snippet gives way so the address stays readable.
        let to_label = gtk::Label::new(None);
        to_label.add_css_class("time");
        to_label.set_visible(false);
        bottom.append(&to_label);

        body.append(&bottom);

        Self {
            body,
            dot,
            sender,
            draft,
            star,
            clip,
            time,
            subject,
            snippet,
            labels_box,
            chips: RefCell::new(Vec::new()),
            to_label,
            last_to: RefCell::new(String::new()),
            last_lang_gen: Cell::new(u64::MAX),
        }
    }

    /// Updates this recycled row in place to display `t` under `ctx`, writing only what changed.
    pub fn bind(&self, t: &ThreadSummary, ctx: &ListRenderCtx) {
        let lang_changed = self.last_lang_gen.get() != ctx.lang_gen;
        if lang_changed {
            self.last_lang_gen.set(ctx.lang_gen);
            set_label_if_changed(&self.draft, &tr("Draft"));
            self.draft.set_tooltip_text(Some(&tr("A reply waits in Drafts")));
            self.star.set_tooltip_text(Some(&tr("Starred")));
        }

        set_label_if_changed(&self.dot, if t.unread { "●" } else { " " });
        if self.body.has_css_class("unread") != t.unread {
            if t.unread {
                self.body.add_css_class("unread");
            } else {
                self.body.remove_css_class("unread");
            }
        }

        let who_base = match t.sender_str() {
            Some(s) => std::borrow::Cow::Borrowed(s),
            None if ctx.drafts => std::borrow::Cow::Owned(tr("(no recipient yet)")),
            None => std::borrow::Cow::Owned(tr("(unknown)")),
        };
        if t.message_count > 1 {
            let who = format!("{who_base} ({})", omui::i18n::format_int(t.message_count));
            set_label_if_changed(&self.sender, &who);
        } else {
            set_label_if_changed(&self.sender, &who_base);
        }

        set_visible_if_changed(&self.draft, t.has_draft);
        set_visible_if_changed(&self.star, t.starred);
        set_visible_if_changed(&self.clip, t.has_attachments);

        if t.last_at > 0 {
            let formatted = short_time(t.last_at);
            set_label_if_changed(&self.time, &formatted);
            set_visible_if_changed(&self.time, true);
        } else {
            set_visible_if_changed(&self.time, false);
        }

        if t.subject.trim().is_empty() {
            set_label_if_changed(&self.subject, &tr("(no subject)"));
        } else {
            set_label_if_changed(&self.subject, &t.subject);
        }
        set_label_if_changed(&self.snippet, &t.snippet);

        // Reuse existing label chip widgets where possible; remove extras so hidden stale labels never linger.
        let mut chips = self.chips.borrow_mut();
        for (i, l) in t.labels.iter().enumerate() {
            if let Some(chip) = chips.get(i) {
                chip.update(l);
            } else {
                let chip = ChipWidgets::new(l);
                self.labels_box.append(&chip.container);
                chips.push(chip);
            }
        }
        while chips.len() > t.labels.len() {
            if let Some(extra) = chips.pop() {
                self.labels_box.remove(&extra.container);
            }
        }
        set_visible_if_changed(&self.labels_box, !t.labels.is_empty());

        let show_to = t.to_address.as_deref().filter(|to| {
            !ctx.sent_view
                && ctx
                    .default_email
                    .as_deref()
                    .is_some_and(|default| !to.eq_ignore_ascii_case(default))
        });
        if let Some(to) = show_to {
            set_label_if_changed(&self.to_label, to);
            if lang_changed || self.last_to.borrow().as_str() != to {
                self.to_label.set_tooltip_text(Some(&omui::tr!("Sent to {}", to)));
                *self.last_to.borrow_mut() = to.to_owned();
            }
            set_visible_if_changed(&self.to_label, true);
        } else {
            set_visible_if_changed(&self.to_label, false);
        }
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
    let who = s.display_str();
    let name = label(who, "sender");
    name.set_hexpand(true);
    top.append(&name);
    if s.last_at > 0 {
        top.append(&label(&short_time(s.last_at), "time"));
    }
    text.append(&top);
    if who != s.email {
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
