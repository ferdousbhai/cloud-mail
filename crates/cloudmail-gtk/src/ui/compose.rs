use gtk::{gdk, gio, glib, glib::clone, prelude::*};
use omui::tr;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use super::{Live, Ui};
use crate::api::{Address, Attachment, Client, DraftEdit, OutgoingAttachment, SendRequest, SendResponse};
use crate::drafts;
use crate::util::{self, Draft};

/// How long after an edit the draft on disk catches up with the window: often enough that little is lost when the
/// app ends under it, seldom enough that typing is not a write a key.
const SAVE_AFTER: Duration = Duration::from_secs(2);

struct Compose {
    window: gtk::Window,
    from: gtk::DropDown,
    from_emails: RefCell<Vec<String>>,
    to: gtk::Entry,
    cc: gtk::Entry,
    /// Shown when the message has Bcc, as everyone it goes to is: a draft written elsewhere (`cloudmail draft create
    /// --bcc`) is sent only to whom the window shows, and the sender can take anyone off.
    bcc: gtk::Entry,
    subject: gtk::Entry,
    body: gtk::TextView,
    /// What went wrong (a send, a write of the draft, a file), said again after a switch of language.
    error: Live,
    send: gtk::Button,
    /// The files to send, each shown as a removable chip in `chips`.
    attachments: RefCell<Vec<OutgoingAttachment>>,
    chips: gtk::FlowBox,
    /// To, Cc, Bcc, Subject and body as the window opened, to tell whether anything was edited.
    initial: RefCell<[String; 5]>,
    reply_to_message_id: Option<String>,
    /// Where the draft is kept while it is being written, and under what name; none without a state directory.
    store: Option<drafts::Store>,
    draft_id: String,
    /// Set while an edit waits to be written to the draft on disk.
    save_timer: RefCell<Option<glib::SourceId>>,
    /// The last write of the draft failed and the window says so, until one succeeds.
    save_failed: Cell<bool>,
    /// The message is on its way: the window can be put away, but not edited into another send.
    sending: Cell<bool>,
    /// The worker, where the message is sent from and its draft is kept.
    client: Client,
    /// The main window, for what it says and shows once this one is done.
    ui: std::rc::Weak<Ui>,
    /// The draft this is in Drafts (the worker's): Send sends that draft, Save draft
    /// changes it and Discard deletes it. None for a message that was never saved there.
    remote: RefCell<Option<String>>,
    /// That draft's files still on it, each a chip before the ones attached here.
    kept: RefCell<Vec<Attachment>>,
    /// One of the draft's files was taken off it here.
    unkept: Cell<bool>,
    /// The address From stood at when it was last filled, to tell whether another was chosen.
    from_filled: RefCell<Option<String>>,
    /// For a window opened again at a start: the address From stood at when it first opened, which `from_filled` is
    /// then, whatever From is filled with now.
    from_opened: RefCell<Option<String>>,
    /// The draft is being saved to Drafts.
    saving: Cell<bool>,
    /// The draft was made for this window (a forward, which the worker writes): closed untouched, it goes again,
    /// rather than wait in Drafts for nothing.
    fresh: bool,
}

fn fields(c: &Compose) -> [String; 5] {
    [
        c.to.text().to_string(),
        c.cc.text().to_string(),
        c.bcc.text().to_string(),
        c.subject.text().to_string(),
        body_text(c),
    ]
}

#[cfg(debug_assertions)]
thread_local! {
    /// Open compose windows, for the smoke-test script (which can't drive a file chooser).
    static OPEN: RefCell<Vec<std::rc::Weak<Compose>>> = const { RefCell::new(Vec::new()) };
}

pub fn open(ui: &Rc<Ui>, draft: Draft) {
    open_with(ui, draft, false);
}

/// A forward, which the worker has just made as a draft in Drafts with the quoted messages and their files:
/// closed without a change, that draft is deleted.
pub fn open_forward(ui: &Rc<Ui>, draft: Draft) {
    open_with(ui, draft, true);
}

fn open_with(ui: &Rc<Ui>, draft: Draft, fresh: bool) {
    if ui.client.is_none() {
        return;
    }
    let window = gtk::Window::builder()
        .transient_for(&ui.window)
        // Hyprland centres a dialog on its parent, so one wider than a half-screen tile hangs off the edge.
        // A draft opened as the app starts comes before the main window has a size, so its default stands in.
        .default_width(
            (Some(ui.window.width())
                .filter(|w| *w > 0)
                .unwrap_or(ui.window.default_width())
                - 40)
                .clamp(480, 760),
        )
        .default_height(600)
        .build();
    window.add_css_class("compose");
    if fresh {
        super::bind_title(&window, "Forward");
    } else if draft.remote.is_some() {
        super::bind_title(&window, "Draft");
    } else if draft.reply_to_message_id.is_some() {
        super::bind_title(&window, "Reply");
    } else {
        super::bind_title(&window, "New message");
    }

    let grid = gtk::Grid::builder()
        .row_spacing(8)
        .column_spacing(10)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(14)
        .margin_end(14)
        .build();
    let field = |row: i32, name: &'static str, widget: &gtk::Widget| -> gtk::Label {
        // The end of the caption meets its field, whichever way the language reads.
        let label = gtk::Label::builder().xalign(1.0).build();
        omui::i18n::bind(&label, move |label| label.set_label(&omui::i18n::translate(name)));
        label.add_css_class("dim-label");
        grid.attach(&label, 0, row, 1, 1);
        // The caption is the field's name to a screen reader, and to dev/qa's scripts.
        widget.update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
        widget.set_hexpand(true);
        grid.attach(widget, 1, row, 1, 1);
        label
    };

    let from = gtk::DropDown::from_strings(&[]);
    let to = gtk::Entry::builder().text(&draft.to).build();
    omui::i18n::bind(&to, |to| to.set_placeholder_text(Some(&tr("name@example.com, …"))));
    let cc = gtk::Entry::builder().text(&draft.cc).build();
    let bcc = gtk::Entry::builder().text(&draft.bcc).build();
    let subject = gtk::Entry::builder().text(&draft.subject).build();
    // The captions are translated where `field` binds them; these calls name them for the catalog test.
    field(0, caption("From"), from.upcast_ref());
    field(1, caption("To"), to.upcast_ref());
    field(2, caption("Cc"), cc.upcast_ref());
    // Bcc is shown when the message has it, so whoever it goes to is in the window; a message without it looks as
    // it always did.
    let bcc_caption = field(3, caption("Bcc"), bcc.upcast_ref());
    let has_bcc = !draft.bcc.trim().is_empty();
    bcc_caption.set_visible(has_bcc);
    bcc.set_visible(has_bcc);
    field(4, caption("Subject"), subject.upcast_ref());

    let body = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .vexpand(true)
        .build();
    body.buffer().set_text(&draft.body);
    body.buffer().place_cursor(&body.buffer().start_iter());
    let chips = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .max_children_per_line(20)
        .visible(false)
        .build();
    chips.add_css_class("attachments");
    grid.attach(&chips, 0, 5, 2, 1);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&body)
        .vexpand(true)
        .hexpand(true)
        .build();
    // In a frame the body is a field like the ones above it.
    grid.attach(&gtk::Frame::builder().child(&scroller).build(), 0, 6, 2, 1);

    let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let attach = gtk::Button::new();
    omui::i18n::bind_label(&attach, "Attach…");
    omui::i18n::bind_tooltip(&attach, "Attach files (or drop them on this window)");
    let error = Live::new(
        gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .visible(false)
            .build(),
    );
    error.label.add_css_class("error");
    error.label.connect_label_notify(|label| {
        label.set_visible(!label.label().is_empty());
    });
    let spacer = gtk::Box::builder().hexpand(true).build();
    let hint = gtk::Label::new(None);
    omui::i18n::bind_label(&hint, "Ctrl+Enter to send · Esc to close");
    hint.add_css_class("dim-label");
    let send = gtk::Button::new();
    send.add_css_class("suggested-action");
    bottom.append(&attach);
    bottom.append(&spacer);
    bottom.append(&hint);
    bottom.append(&send);
    grid.attach(&error.label, 0, 7, 2, 1);
    grid.attach(&bottom, 0, 8, 2, 1);
    window.set_child(Some(&grid));
    window.set_default_widget(Some(&send));

    let c = Rc::new(Compose {
        window,
        from,
        from_emails: Default::default(),
        to,
        cc,
        bcc,
        subject,
        body,
        error,
        send,
        attachments: Default::default(),
        chips,
        initial: Default::default(),
        reply_to_message_id: draft.reply_to_message_id,
        store: drafts::Store::open(),
        draft_id: draft.id.clone().unwrap_or_else(drafts::new_id),
        save_timer: Default::default(),
        save_failed: Cell::new(false),
        sending: Cell::new(false),
        client: ui.client.clone().expect("checked above"),
        ui: Rc::downgrade(ui),
        remote: RefCell::new(draft.remote.clone()),
        kept: RefCell::new(draft.files.clone()),
        unkept: Cell::new(draft.opened.as_ref().is_some_and(|o| o.unkept)),
        from_filled: Default::default(),
        from_opened: RefCell::new(draft.opened.as_ref().and_then(|o| o.from.clone())),
        saving: Cell::new(false),
        fresh,
    });
    if let Some(id) = &draft.remote {
        ui.draft_windows.borrow_mut().push((id.clone(), c.window.downgrade()));
    }
    render_chips(&c);
    #[cfg(debug_assertions)]
    OPEN.with(|o| o.borrow_mut().push(Rc::downgrade(&c)));
    // The Send button says what it is doing, in the language of the moment; the chips' sizes and names too.
    relabel(&c);
    omui::i18n::on_change(
        &c.window,
        clone!(
            #[weak]
            c,
            move || {
                relabel(&c);
                render_chips(&c);
            }
        ),
    );

    // A draft opened from the store is unsaved work from its first moment: what it started from (a reply's quote,
    // a mailto: link's subject) is not known any more, so all of it counts as written, and closing asks. But for a
    // change to a draft in Drafts, whose start the store kept: only what differs from it is saved to that draft.
    match &draft.opened {
        Some(opened) => *c.initial.borrow_mut() = opened.fields.clone(),
        None if draft.id.is_none() => *c.initial.borrow_mut() = fields(&c),
        None => {}
    }
    // The title-bar close button and the compositor's close (Super+W) ask first, like Esc.
    c.window.connect_close_request(clone!(
        #[weak]
        c,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_| {
            if c.sending.get() || is_dirty(&c) {
                close(&c);
                glib::Propagation::Stop
            } else {
                forget_draft(&c);
                if c.fresh {
                    drop_fresh(&c);
                }
                glib::Propagation::Proceed
            }
        }
    ));

    // Signal handlers only hold weak refs; the window owns the compose state.
    let keep = RefCell::new(Some(c.clone()));
    c.window.connect_destroy(move |_| {
        // Sending, discarding and Save draft settle the draft and cancel the write waiting for it, so one still
        // waiting here means the window went without being asked: the app quitting (Ctrl+Q) or its last window
        // closing under it. The last edits are written then, rather than lost to a timer that never fires.
        if let Some(c) = keep.take()
            && c.save_timer.borrow().is_some()
        {
            save_now(&c);
        }
    });

    // Every edit reaches the draft on disk a moment later, so the app ending under the window loses little.
    for entry in [&c.to, &c.cc, &c.bcc, &c.subject] {
        entry.connect_changed(clone!(
            #[weak]
            c,
            move |_| save_soon(&c)
        ));
    }
    c.body.buffer().connect_changed(clone!(
        #[weak]
        c,
        move |_| save_soon(&c)
    ));

    fill_from(&c, ui, draft.from.as_deref());
    if ui.identities.borrow().is_none()
        && let Some(client) = ui.client.clone()
    {
        let wanted = draft.from;
        util::run(
            move || client.identities(),
            clone!(
                #[weak]
                ui,
                #[strong]
                c,
                move |result| {
                    if let Ok(ids) = result {
                        *ui.identities.borrow_mut() = Some(ids);
                        if c.window.is_visible() {
                            fill_from(&c, &ui, wanted.as_deref());
                        }
                    }
                }
            ),
        );
    }

    c.send.connect_clicked(clone!(
        #[weak]
        ui,
        #[weak]
        c,
        move |_| send_message(&c, &ui)
    ));
    attach.connect_clicked(clone!(
        #[weak]
        ui,
        #[weak]
        c,
        move |_| choose_files(&c, ui.picker.as_ref())
    ));

    // Files dropped anywhere on the window are attached (before the body could take them as text).
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    drop.set_propagation_phase(gtk::PropagationPhase::Capture);
    drop.connect_drop(clone!(
        #[weak]
        c,
        #[upgrade_or]
        false,
        move |_, value, _, _| on_drop(&c, value)
    ));
    c.window.add_controller(drop);

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(clone!(
        #[weak]
        ui,
        #[weak]
        c,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, mods| {
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && mods.contains(gdk::ModifierType::CONTROL_MASK) {
                send_message(&c, &ui);
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Escape && !omui::dialog_open(&c.window) {
                // Esc in an open dropdown (From) closes the dropdown, not the draft.
                let in_popover = gtk::prelude::GtkWindowExt::focus(&c.window)
                    .is_some_and(|w| w.ancestor(gtk::Popover::static_type()).is_some());
                if in_popover {
                    return glib::Propagation::Proceed;
                }
                close(&c);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    c.window.add_controller(keys);
    // `?` is a character here, so the keys are listed on F1 and Ctrl+?, as in any window that is typed into; Ctrl+W
    // closes the draft (asking first) and Ctrl+Q every window.
    super::shortcuts::install(&c.window, true);
    omui::quit_keys(&c.window);

    ui.composes.borrow_mut().retain(|w| w.upgrade().is_some());
    ui.composes.borrow_mut().push(c.window.downgrade());
    c.window.present();
    if draft.to.is_empty() {
        c.to.grab_focus();
    } else if draft.subject.is_empty() {
        c.subject.grab_focus();
    } else {
        c.body.grab_focus();
    }
}

fn fill_from(c: &Compose, ui: &Ui, wanted: Option<&str>) {
    let ids = ui.identities.borrow();
    let mut options: Vec<Address> = Vec::new();
    if let Some(ids) = ids.as_ref() {
        for a in ids.default.iter().chain(&ids.identities) {
            if !options.iter().any(|o| o.email.eq_ignore_ascii_case(&a.email)) {
                options.push(a.clone());
            }
        }
    }
    // Before your mailboxes load, show the wanted address alone; after, only mailboxes can send.
    if let Some(w) = wanted.filter(|w| !w.is_empty())
        && options.is_empty()
    {
        let name = ids
            .as_ref()
            .and_then(|i| i.default.as_ref())
            .and_then(|d| d.name.clone());
        options.push(Address {
            name,
            email: w.to_string(),
        });
    }
    let labels: Vec<String> = options.iter().map(Address::formatted).collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    c.from.set_model(Some(&gtk::StringList::new(&refs)));
    let selected = wanted
        .and_then(|w| options.iter().position(|o| o.email.eq_ignore_ascii_case(w)))
        .unwrap_or(0);
    c.from.set_selected(selected as u32);
    *c.from_filled.borrow_mut() = c
        .from_opened
        .borrow()
        .clone()
        .or_else(|| options.get(selected).map(|a| a.email.clone()));
    *c.from_emails.borrow_mut() = options.into_iter().map(|a| a.email).collect();
}

/// Names a compose field's caption: it is translated where it is shown, now and after a switch of language.
fn caption(text: &'static str) -> &'static str {
    text
}

/// The window's own words that depend on its state, in the language of the moment.
fn relabel(c: &Compose) {
    c.send.set_label(&if c.sending.get() {
        tr("Sending…")
    } else if c.saving.get() {
        tr("Saving…")
    } else {
        tr("Send")
    });
}

fn from_now(c: &Compose) -> Option<String> {
    c.from_emails.borrow().get(c.from.selected() as usize).cloned()
}

/// The window as a message: to send, or to save as a new draft.
fn request(c: &Compose) -> SendRequest {
    SendRequest {
        from: from_now(c),
        to: util::split_addresses(&c.to.text()),
        cc: util::split_addresses(&c.cc.text()),
        bcc: util::split_addresses(&c.bcc.text()),
        subject: c.subject.text().to_string(),
        text: body_text(c),
        reply_to_message_id: c.reply_to_message_id.clone(),
        attachments: c.attachments.borrow().clone(),
    }
}

/// What the window changed of the draft it was opened from: a field left alone is not sent, so what the window shows
/// otherwise than the worker keeps it stays as it is there. But for Bcc, always sent as the window shows it, the one
/// list a recipient never sees: whatever the draft held (a draft kept on disk before the window showed Bcc, a change
/// made elsewhere since), the message goes to no one the window did not show.
fn changes_from(c: &Compose, now: &[String; 5]) -> DraftEdit {
    let was = c.initial.borrow();
    let changed = |i: usize| now[i].trim() != was[i].trim();
    DraftEdit {
        from: from_now(c).filter(|f| c.from_filled.borrow().as_ref() != Some(f)),
        to: changed(0).then(|| util::split_addresses(&now[0])),
        cc: changed(1).then(|| util::split_addresses(&now[1])),
        bcc: Some(util::split_addresses(&now[2])),
        subject: changed(3).then(|| now[3].clone()),
        text: changed(4).then(|| now[4].clone()),
        keep: c
            .unkept
            .get()
            .then(|| c.kept.borrow().iter().map(|a| a.id.clone()).collect()),
        add: c.attachments.borrow().clone(),
    }
}

fn changes(c: &Compose) -> DraftEdit {
    let now = fields(c);
    changes_from(c, &now)
}

/// The draft in Drafts is now `saved`: what the window holds is what is kept there.
fn adopt(c: &Rc<Compose>, saved: &crate::api::Draft) {
    c.remote.replace(Some(saved.id.clone()));
    c.kept.replace(saved.attachments.clone());
    c.attachments.borrow_mut().clear();
    c.unkept.set(false);
    c.from_opened.take();
    c.from_filled.replace(from_now(c));
    *c.initial.borrow_mut() = fields(c);
    render_chips(c);
}

/// Sends the draft in Drafts, with what the window changed saved to it first. The draft as saved comes back even
/// when the send then fails: the window stays open on it.
fn send_saved(
    client: &Client,
    id: String,
    edit: &DraftEdit,
) -> (Option<crate::api::Draft>, Result<SendResponse, String>) {
    if edit.is_empty() {
        return (None, client.send_draft(&id).map_err(|e| e.to_string()));
    }
    match client.update_draft(&id, edit) {
        Ok(saved) => {
            let sent = client.send_draft(&saved.id).map_err(|e| e.to_string());
            (Some(saved), sent)
        }
        Err(e) => (None, Err(e.to_string())),
    }
}

fn body_text(c: &Compose) -> String {
    let buffer = c.body.buffer();
    buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string()
}

fn send_message(c: &Rc<Compose>, ui: &Rc<Ui>) {
    if !c.send.is_sensitive() {
        return;
    }
    let Some(client) = ui.client.clone() else { return };
    let now = fields(c);
    let to = util::split_addresses(&now[0]);
    if to.is_empty() {
        c.error.set(|| tr("Add at least one recipient."));
        c.to.grab_focus();
        return;
    }
    if now[4].trim().is_empty() {
        c.error.set(|| tr("The message is empty."));
        return;
    }
    let work = match c.remote.borrow().clone() {
        Some(id) => Err((id, changes_from(c, &now))),
        None => {
            let [_, cc, bcc, subject, text] = now;
            Ok(SendRequest {
                from: from_now(c),
                to,
                cc: util::split_addresses(&cc),
                bcc: util::split_addresses(&bcc),
                subject,
                text,
                reply_to_message_id: c.reply_to_message_id.clone(),
                attachments: c.attachments.borrow().clone(),
            })
        }
    };
    c.error.set_plain("");
    c.save_failed.set(false);
    c.sending.set(true);
    c.send.set_sensitive(false);
    relabel(c);
    // The main window is held strongly, not weakly: this must run to its end even if that window has closed and
    // the app has been started again with a new one, or a failure would have nowhere to be said.
    util::write(
        move || {
            Ok::<_, String>(match work {
                Err((id, edit)) => send_saved(&client, id, &edit),
                Ok(req) => (None, client.send(&req).map_err(|e| e.to_string())),
            })
        },
        clone!(
            #[strong]
            ui,
            #[strong]
            c,
            move |result: Result<(Option<crate::api::Draft>, Result<SendResponse, String>), String>| {
                c.sending.set(false);
                relabel(&c);
                let (saved, result) = result.unwrap_or_else(|e| (None, Err(e)));
                if let Some(saved) = &saved {
                    adopt(&c, saved);
                }
                match result {
                    Ok(resp) => {
                        forget_draft(&c);
                        c.window.destroy();
                        match &resp.warning {
                            Some(w) => ui.shell.toast(&omui::tr!("Sent, but {}", w)),
                            None => ui.shell.toast(&tr("Sent")),
                        }
                        ui.after_send(resp.thread_id.as_deref());
                    }
                    Err(e) => {
                        c.send.set_sensitive(true);
                        let error = e.clone();
                        c.error.set(move || omui::tr!("Couldn't send: {}", error));
                        if !c.window.is_visible() {
                            send_failed_out_of_sight(&c, &ui, &e);
                        }
                    }
                }
            }
        ),
    );
}

/// A send failed after its window was closed on it. With the main window still there, the message comes back with
/// what went wrong. With that gone too the app is about to end, so the message stays as a draft for the next start
/// and a desktop notification says so; if it cannot even be kept, its window comes back alone rather than lose it.
fn send_failed_out_of_sight(c: &Rc<Compose>, ui: &Ui, error: &str) {
    if ui.window.is_visible() {
        c.window.present();
    } else if c.store.is_some() && save_now(c) {
        util::notify(
            &tr("Your message wasn't sent"),
            &omui::tr!(
                "{}\n\nIt is kept as a draft and opens when Cloudmail next starts.",
                error
            ),
        );
        c.window.destroy();
    } else {
        c.window.set_transient_for(gtk::Window::NONE);
        if let Some(app) = gio::Application::default().and_downcast::<gtk::Application>() {
            app.add_window(&c.window);
        }
        c.window.present();
    }
}

/// The window's fields as a draft to keep.
fn snapshot(c: &Compose) -> Draft {
    let [to, cc, bcc, subject, body] = fields(c);
    Draft {
        to,
        cc,
        bcc,
        subject,
        body,
        reply_to_message_id: c.reply_to_message_id.clone(),
        from: from_now(c),
        id: Some(c.draft_id.clone()),
        remote: c.remote.borrow().clone(),
        files: c.kept.borrow().clone(),
        opened: c.remote.borrow().is_some().then(|| util::Opened {
            fields: c.initial.borrow().clone(),
            from: c.from_filled.borrow().clone(),
            unkept: c.unkept.get(),
        }),
    }
}

/// Saves the message to Drafts and closes the window: a new draft where the message would be sent from, or the
/// change to the draft it was opened from. A failure stays in the window, with the message.
fn save_to_drafts(c: &Rc<Compose>) {
    if c.saving.replace(true) {
        return;
    }
    let client = c.client.clone();
    let req = request(c);
    let draft = c.remote.borrow().clone().map(|id| (id, changes(c)));
    c.error.set_plain("");
    c.save_failed.set(false);
    c.send.set_sensitive(false);
    relabel(c);
    util::write(
        move || match draft {
            Some((id, edit)) => client.update_draft(&id, &edit),
            None => client.create_draft(&req),
        },
        clone!(
            #[strong]
            c,
            move |result: Result<crate::api::Draft, String>| {
                c.saving.set(false);
                c.send.set_sensitive(true);
                relabel(&c);
                match result {
                    Ok(_) => {
                        forget_draft(&c);
                        c.window.destroy();
                        if let Some(ui) = c.ui.upgrade() {
                            ui.shell.toast(&tr("Saved to Drafts"));
                            ui.drafts_changed();
                        }
                    }
                    Err(e) => {
                        c.error.set(move || omui::tr!("Couldn't save the draft: {}", e));
                        c.window.present();
                    }
                }
            }
        ),
    );
}

/// Discards the message: the window and what the disk kept of it go, and so does the draft in Drafts it was opened
/// from.
fn discard(c: &Rc<Compose>) {
    forget_draft(c);
    c.window.destroy();
    let Some(id) = c.remote.borrow().clone() else { return };
    let client = c.client.clone();
    let ui = c.ui.clone();
    util::write(
        move || client.delete_draft(&id),
        move |result: Result<(), String>| {
            let Some(ui) = ui.upgrade() else { return };
            match result {
                Ok(()) => ui.shell.toast(&tr("Draft deleted")),
                Err(e) => ui.shell.toast(&omui::tr!("Couldn't delete the draft: {}", e)),
            }
            ui.drafts_changed();
        },
    );
}

/// Deletes the draft a forward was made as, closed without a change: nothing was written in it.
fn drop_fresh(c: &Rc<Compose>) {
    let Some(id) = c.remote.borrow().clone() else { return };
    let client = c.client.clone();
    let ui = c.ui.clone();
    util::write(
        move || client.delete_draft(&id),
        move |_: Result<(), String>| {
            if let Some(ui) = ui.upgrade() {
                ui.drafts_changed();
            }
        },
    );
}

/// Writes the draft once typing has paused, at most every [`SAVE_AFTER`].
fn save_soon(c: &Rc<Compose>) {
    if c.store.is_none() || c.save_timer.borrow().is_some() {
        return;
    }
    let timer = glib::timeout_add_local_once(
        SAVE_AFTER,
        clone!(
            #[weak]
            c,
            move || {
                // This timer has run, so there is nothing left of it to remove.
                c.save_timer.take();
                save_now(&c);
            }
        ),
    );
    c.save_timer.replace(Some(timer));
}

/// Brings the draft on disk in step with the window: written when there is text worth keeping, removed when the
/// text is back to what the window opened with. Says in the window when that fails, and answers whether it worked.
/// A draft is a few kilobytes, written here rather than on a worker thread so that a write, a later one and a
/// removal can never land out of order.
fn save_now(c: &Compose) -> bool {
    if let Some(timer) = c.save_timer.take() {
        timer.remove();
    }
    let Some(store) = &c.store else { return false };
    let result = if c.unkept.get() || dirty(&fields(c), &c.initial.borrow(), 0) {
        store.save(&c.draft_id, &snapshot(c))
    } else {
        store.remove(&c.draft_id)
    };
    match result {
        Ok(()) => {
            if c.save_failed.replace(false) {
                c.error.set_plain("");
            }
            true
        }
        Err(e) => {
            c.save_failed.set(true);
            c.error
                .set(move || omui::tr!("Couldn't keep this draft on disk: {}", e));
            false
        }
    }
}

/// Removes the draft from disk: it was sent, discarded, or never had anything in it.
fn forget_draft(c: &Compose) {
    if let Some(timer) = c.save_timer.take() {
        timer.remove();
    }
    if let Some(store) = &c.store {
        // A draft that cannot be removed opens again at the next start, where it can be discarded again.
        let _ = store.remove(&c.draft_id);
    }
}

thread_local! {
    /// Whether the kept drafts have been opened in this run of the app.
    static RESTORED: Cell<bool> = const { Cell::new(false) };
}

/// Opens every draft kept from an earlier run, each in a compose window of its own, and says how many. Once a run:
/// a main window opened again later in the same run would otherwise open the drafts of windows that are still up,
/// or of a message that is on its way.
pub fn restore(ui: &Rc<Ui>) {
    if ui.client.is_none() || RESTORED.replace(true) {
        return;
    }
    let drafts = drafts::Store::open().map(|store| store.load()).unwrap_or_default();
    if let Some(text) = restored_text(drafts.len()) {
        ui.shell.toast(&text);
    }
    for draft in drafts {
        open(ui, draft);
    }
}

/// What the main window says about the drafts it opened, if any.
fn restored_text(count: usize) -> Option<String> {
    (count > 0).then(|| omui::trn!("Opened the {n} drafts kept from last time", count))
}

fn is_dirty(c: &Compose) -> bool {
    c.unkept.get() || dirty(&fields(c), &c.initial.borrow(), c.attachments.borrow().len())
}

/// Whether closing would lose something: an edited, non-empty field, or any attached file.
fn dirty(now: &[String; 5], initial: &[String; 5], attachments: usize) -> bool {
    attachments > 0
        || (now.iter().zip(initial.iter()).any(|(a, b)| a.trim() != b.trim())
            && now.iter().any(|f| !f.trim().is_empty()))
}

/// "report.pdf" and "1.2 MB", for a chip.
fn chip_text(a: &OutgoingAttachment) -> (String, String) {
    (a.filename.clone(), crate::format::size(a.size() as i64))
}

/// Asks `picker` (the desktop portal's file chooser) for files to attach, and hands `done` the files chosen, or the
/// reason none were, for the window to say. Closing the chooser is no error.
fn pick_attachments(
    picker: &dyn omui::FilePicker,
    done: impl FnOnce(Result<Vec<std::path::PathBuf>, String>) + 'static,
) {
    let options = omui::PickOptions {
        accept_label: Some(tr("Attach")),
        multiple: true,
        ..omui::PickOptions::new(&tr("Attach files"))
    };
    picker.open(
        options,
        Box::new(move |picked| match picked {
            Ok(files) => done(Ok(files)),
            Err(omui::PickError::Cancelled) => {}
            Err(failed) => done(Err(failed.to_string())),
        }),
    );
}

fn choose_files(c: &Rc<Compose>, picker: &dyn omui::FilePicker) {
    let weak = Rc::downgrade(c);
    pick_attachments(picker, move |picked| {
        let Some(c) = weak.upgrade() else { return };
        match picked {
            Ok(paths) => add_files(&c, paths.iter().map(gio::File::for_path).collect()),
            Err(e) => c.error.set(move || omui::tr!("Couldn't open the file chooser: {}", e)),
        }
    });
}

fn on_drop(c: &Rc<Compose>, value: &glib::Value) -> bool {
    match value.get::<gdk::FileList>() {
        Ok(list) => {
            add_files(c, list.files());
            true
        }
        Err(_) => false,
    }
}

/// Reads the files off the main loop and adds a chip for each; the first that can't be read is
/// reported, the rest are still attached.
fn add_files(c: &Rc<Compose>, files: Vec<gio::File>) {
    if files.is_empty() {
        return;
    }
    let paths: Vec<Option<std::path::PathBuf>> = files.iter().map(|f| f.path()).collect();
    util::run(
        move || {
            Ok::<_, String>(
                paths
                    .into_iter()
                    .map(|p| match p {
                        Some(p) => OutgoingAttachment::from_path(&p).map_err(|e| e.message),
                        None => Err(tr("only files on this computer can be attached")),
                    })
                    .collect::<Vec<_>>(),
            )
        },
        clone!(
            #[weak]
            c,
            move |result: Result<Vec<Result<OutgoingAttachment, String>>, String>| {
                let mut problem = None;
                for r in result.unwrap_or_else(|e| vec![Err(e)]) {
                    match r {
                        Ok(a) => c.attachments.borrow_mut().push(a),
                        Err(e) => problem = problem.or(Some(e)),
                    }
                }
                match problem {
                    Some(e) => c.error.set(move || omui::tr!("Couldn't attach: {}", e)),
                    None => c.error.set_plain(""),
                }
                render_chips(&c);
            }
        ),
    );
}

fn render_chips(c: &Rc<Compose>) {
    c.chips.remove_all();
    // The draft's own files first, then the ones attached here; `i` counts through both.
    let kept: Vec<(String, String, String)> = c
        .kept
        .borrow()
        .iter()
        .map(|a| (a.filename.clone(), crate::format::size(a.size), a.mime_type.clone()))
        .collect();
    let added: Vec<(String, String, String)> = c
        .attachments
        .borrow()
        .iter()
        .map(|a| {
            let (name, size) = chip_text(a);
            (name, size, a.mime_type.clone())
        })
        .collect();
    let draft_files = kept.len();
    for (i, (name, size, mime_type)) in kept.into_iter().chain(added).enumerate() {
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        chip.add_css_class("attachment-chip");
        chip.set_halign(gtk::Align::Start);
        chip.set_tooltip_text(Some(&mime_type));
        chip.append(
            &gtk::Label::builder()
                .label(&name)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(32)
                .build(),
        );
        let size = gtk::Label::new(Some(&size));
        size.add_css_class("dim-label");
        chip.append(&size);
        let remove = omui::icon_button(omui::icons::name::CLOSE, &omui::tr!("Remove {}", name));
        remove.connect_clicked(clone!(
            #[weak]
            c,
            move |_| {
                if i < draft_files {
                    if i < c.kept.borrow().len() {
                        c.kept.borrow_mut().remove(i);
                        c.unkept.set(true);
                        save_soon(&c);
                    }
                } else if i - draft_files < c.attachments.borrow().len() {
                    c.attachments.borrow_mut().remove(i - draft_files);
                }
                render_chips(&c);
            }
        ));
        chip.append(&remove);
        c.chips.append(&chip);
    }
    c.chips.set_visible(c.chips.child_at_index(0).is_some());
}

/// Debug builds: drops `path` on the open compose window, as dragging it there would.
#[cfg(debug_assertions)]
pub fn drop_on_open(path: &str) -> bool {
    let open = OPEN.with(|o| {
        o.borrow()
            .iter()
            .rev()
            .filter_map(std::rc::Weak::upgrade)
            .find(|c| c.window.is_visible())
    });
    let Some(c) = open else { return false };
    on_drop(&c, &gdk::FileList::from_array(&[gio::File::for_path(path)]).to_value())
}

/// Debug builds: clicks the remove button on the open compose window's `i`th chip.
#[cfg(debug_assertions)]
pub fn unattach_on_open(i: usize) -> bool {
    let open = OPEN.with(|o| {
        o.borrow()
            .iter()
            .rev()
            .filter_map(std::rc::Weak::upgrade)
            .find(|c| c.window.is_visible())
    });
    let button = open
        .and_then(|c| c.chips.child_at_index(i as i32))
        .and_then(|chip| chip.child())
        .and_then(|b| b.last_child())
        .and_downcast::<gtk::Button>();
    button.map(|b| b.emit_clicked()).is_some()
}

/// Debug builds: the open compose window's attachments, and whether it has unsaved changes.
#[cfg(debug_assertions)]
pub fn open_state() -> Option<(Vec<String>, bool)> {
    let open = OPEN.with(|o| {
        o.borrow()
            .iter()
            .rev()
            .filter_map(std::rc::Weak::upgrade)
            .find(|c| c.window.is_visible())
    })?;
    let names = open.attachments.borrow().iter().map(|a| a.filename.clone()).collect();
    Some((names, is_dirty(&open)))
}

fn close(c: &Rc<Compose>) {
    if c.sending.get() {
        // The message is on its way and the application is held until it has gone (`util::write`), so the
        // window is only put away: sent, it closes for good; failed, it comes back saying why. The draft is written
        // first, in case the app is ended before either.
        save_now(c);
        c.window.set_visible(false);
        return;
    }
    if !is_dirty(c) {
        forget_draft(c);
        if c.fresh {
            drop_fresh(c);
        }
        c.window.destroy();
        return;
    }
    let attachments = !c.attachments.borrow().is_empty() || !c.kept.borrow().is_empty();
    let saved = c.remote.borrow().is_some();
    // `omui::confirm` with the first button named for what it does here, and a third that keeps the draft. Its words
    // are written again after a switch of language while it is open, as `confirm`'s are.
    let dialog = omui::Dialog::new(Some(""), Some(""));
    dialog.add_response("keep", "");
    dialog.add_response("save", "");
    dialog.add_response("discard", "");
    dialog.bind(move |dialog| {
        dialog.set_heading(&if attachments {
            tr("Discard this draft and its attachments?")
        } else {
            tr("Discard this draft?")
        });
        dialog.set_body(&close_detail(saved));
        dialog.set_response_label("keep", &tr("Keep editing"));
        dialog.set_response_label("save", &tr("Save draft"));
        dialog.set_response_label("discard", &tr("Discard"));
    });
    dialog.set_response_appearance("discard", omui::Appearance::Destructive);
    dialog.set_default_response("keep");
    dialog.set_close_response("keep");
    let weak = Rc::downgrade(c);
    dialog.connect_response(move |_, id| {
        let Some(c) = weak.upgrade() else { return };
        match id {
            "discard" => discard(&c),
            // A draft that could not be saved stays open, with the reason in its window.
            "save" => save_to_drafts(&c),
            // Keep editing, Escape, and any answer not named here: nothing is lost.
            _ => {}
        }
    });
    dialog.present(&c.window);
}

/// What the question about closing a draft says under its heading: where a saved draft goes, and, for a draft
/// opened from Drafts, that Discard is the end of it.
fn close_detail(saved: bool) -> String {
    if saved {
        tr("Save draft keeps your changes in Drafts. Discard deletes the draft.")
    } else {
        tr("A saved draft waits in Drafts, with its attached files.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(to: &str, body: &str) -> [String; 5] {
        [to.into(), String::new(), String::new(), String::new(), body.into()]
    }

    #[test]
    fn attachments_make_a_draft_worth_keeping() {
        let initial = f("a@b.c", "");
        assert!(!dirty(&initial, &initial, 0), "untouched");
        assert!(dirty(&initial, &initial, 1), "a file was attached");
        assert!(dirty(&f("a@b.c", "hi"), &initial, 0));
        assert!(!dirty(&f("", ""), &f("", ""), 0), "empty");
        assert!(!dirty(&f("", " "), &Default::default(), 0), "whitespace only");
        assert!(dirty(&f("", ""), &f("", ""), 2), "only files");
    }

    #[test]
    fn restored_drafts_are_announced() {
        crate::test_catalogs();
        assert_eq!(restored_text(0), None);
        assert_eq!(restored_text(1).unwrap(), "Opened the draft kept from last time");
        assert_eq!(
            restored_text(1200).unwrap(),
            "Opened the 1,200 drafts kept from last time"
        );
        assert_eq!(restored_text(3).unwrap(), "Opened the 3 drafts kept from last time");
    }

    #[test]
    fn files_are_chosen_through_the_picker_and_its_failures_are_said() {
        use std::cell::RefCell;
        let picker = omui::FakeFilePicker::new();
        type Answers = Rc<RefCell<Vec<Result<Vec<std::path::PathBuf>, String>>>>;
        let answers: Answers = Rc::default();
        let take = |answers: &Rc<RefCell<Vec<_>>>| {
            let answers = answers.clone();
            move |picked| answers.borrow_mut().push(picked)
        };
        picker.answer(Ok(vec!["/tmp/report.pdf".into(), "/tmp/map.gpx".into()]));
        pick_attachments(&picker, take(&answers));
        // Closing the chooser says nothing; the fake answers Cancelled once it has no answers left.
        pick_attachments(&picker, take(&answers));
        picker.answer(Err(omui::PickError::Failed("no portal".into())));
        pick_attachments(&picker, take(&answers));
        assert_eq!(
            *answers.borrow(),
            [
                Ok(vec!["/tmp/report.pdf".into(), "/tmp/map.gpx".into()]),
                Err("no portal".to_string())
            ]
        );
        let asked = picker.asked();
        assert_eq!(asked.len(), 3);
        let (saving, options) = &asked[0];
        assert!(!saving && options.multiple, "several files, to open");
        assert_eq!(options.title, "Attach files");
        assert_eq!(options.accept_label.as_deref(), Some("Attach"));
    }
}
