mod accounts;
pub mod compose;
#[cfg(debug_assertions)]
mod devscript;
mod html;
mod people;
mod rows;
mod shortcuts;

use gtk::{gdk, gio, glib, glib::clone, pango, prelude::*};
use omui::icons::name;
use omui::tr;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};
use webkit6::prelude::*;

use crate::api::unified::{merge, merge_senders};
use crate::api::{
    AccountWarning, Address, Client, Draft as Saved, Identities, Mail, PendingSender, ThreadDetail, ThreadQuery,
    ThreadSummary,
};
use crate::config::{self, Config};
use crate::util::{self, Draft};

const PAGE: u32 = 50;

/// How long an archive or a delete can be taken back from its toast.
const UNDO_SECONDS: u32 = 6;

/// The window coming back to the front is shown the news at once, unless it was already this recent: closing a
/// compose window or a dialog also brings it back, and that is no reason to ask the worker and every linked
/// account again.
const RETURN_REFRESH_AFTER: Duration = Duration::from_secs(10);

/// Whether the window, active again after a time away, should check for mail now rather than at the next tick.
fn refresh_on_return(since_last_poll: Option<Duration>) -> bool {
    since_last_poll.is_none_or(|since| since >= RETURN_REFRESH_AFTER)
}

/// Something done in the background, for the window itself rather than at the user's asking, that failed. Each is
/// said in a line above the list until it next works, where a log on stderr is read by no one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Trouble {
    List,
    NewMail,
    Counts,
    Addresses,
}

/// What the worker gives a view: its threads, the senders waiting (the Screener), and, of a worker from before
/// drafts asked for them, how to update it.
type WorkerPart = (Vec<ThreadSummary>, Vec<PendingSender>, Option<String>);

impl Trouble {
    /// The whole sentence for this having failed with `error`, in the language of the moment.
    fn sentence(self, error: &str) -> String {
        match self {
            Trouble::List => omui::tr!("Couldn't refresh the list: {}", error),
            Trouble::NewMail => omui::tr!("Couldn't check for new mail: {}", error),
            Trouble::Counts => omui::tr!("Couldn't update the counts: {}", error),
            Trouble::Addresses => omui::tr!("Couldn't load your addresses: {}", error),
        }
    }
}

/// The line for what is failing now, and the tooltip that has each failure's own sentence: one line per cause, since
/// a worker that cannot be reached fails everything at once with the same error. Each line is a whole sentence of
/// the catalog's, never one put together from pieces, so a cause behind several failures is said with their number.
fn trouble_text(troubles: &BTreeMap<Trouble, String>) -> (String, String) {
    let mut causes: Vec<(&str, Vec<Trouble>)> = Vec::new();
    for (trouble, error) in troubles {
        match causes.iter_mut().find(|(cause, _)| cause == error) {
            Some((_, whats)) => whats.push(*trouble),
            None => causes.push((error, vec![*trouble])),
        }
    }
    let line = causes
        .iter()
        .map(|(error, whats)| match whats.as_slice() {
            [one] => one.sentence(error),
            several => omui::trn!(
                "{n} things the window does in the background failed: {}",
                several.len(),
                error
            ),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let details = troubles
        .iter()
        .map(|(trouble, error)| trouble.sentence(error))
        .collect::<Vec<_>>()
        .join("\n");
    (line, details)
}

/// A thread put back among `threads`, which are newest first, where its date belongs; not twice.
fn insert_by_date(threads: &mut Vec<ThreadSummary>, thread: &ThreadSummary) {
    if threads.iter().any(|t| t.id == thread.id) {
        return;
    }
    let at = threads
        .iter()
        .position(|t| t.last_at < thread.last_at)
        .unwrap_or(threads.len());
    threads.insert(at, thread.clone());
}

/// A conversation taken out of the list or moved to another box, as it was before, so that Undo can put it back.
struct Taken {
    thread: ThreadSummary,
    /// Its row's place in the list.
    index: usize,
    view: View,
    /// It left the list on show, rather than only changing box within it (an archive from a search).
    left_view: bool,
}

/// An archive or a move to the Inbox that its toast can still undo. The move is sent at once, so Undo may be
/// pressed before the answer is in: the move back is then sent when it is, never ahead of the move it undoes.
struct Moved {
    taken: Taken,
    /// How the move went, once it has been answered.
    answered: Cell<Option<bool>>,
    undone: Cell<bool>,
}

/// A delete that its toast can still undo. Nothing can bring a conversation back once the worker has deleted it,
/// and the linked accounts offer no way out of their Trash here, so the delete itself waits for the toast to go:
/// until then the conversation is only out of the list.
struct Deleting {
    taken: Option<Taken>,
    id: String,
    /// Undone or sent: whichever comes first is the only one.
    settled: Cell<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum View {
    Screener,
    Inbox,
    Archive,
    Sent,
    /// Messages written and not sent: the worker's and each linked account's own drafts.
    Drafts,
    Search,
    // A linked HEY account's other boxes; only in the sidebar when one is linked.
    Feed,
    PaperTrail,
    SetAside,
    ReplyLater,
}

impl View {
    const NAV: [View; 5] = [View::Screener, View::Inbox, View::Archive, View::Sent, View::Drafts];
    const ACCOUNT_NAV: [View; 4] = [View::Feed, View::PaperTrail, View::SetAside, View::ReplyLater];

    fn folder(self) -> &'static str {
        match self {
            View::Screener => "screener",
            View::Inbox | View::Search => "inbox",
            View::Archive => "archive",
            View::Sent => "sent",
            View::Drafts => "drafts",
            View::Feed => "feed",
            View::PaperTrail => "paper_trail",
            View::SetAside => "set_aside",
            View::ReplyLater => "reply_later",
        }
    }

    /// The box's name, in the language of the moment. HEY's boxes are named as HEY names them in English, and are
    /// translated like any other name.
    fn title(self) -> String {
        match self {
            View::Screener => tr("The Screener"),
            View::Inbox => tr("Inbox"),
            View::Archive => tr("Archive"),
            View::Sent => tr("Sent"),
            View::Drafts => tr("Drafts"),
            View::Search => tr("Search"),
            View::Feed => tr("The Feed"),
            View::PaperTrail => tr("Paper Trail"),
            View::SetAside => tr("Set Aside"),
            View::ReplyLater => tr("Reply Later"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            View::Screener => Icon::Glyph("\u{f0b0}"),
            View::Inbox => INBOX,
            View::Archive => ARCHIVE,
            View::Sent => Icon::Glyph("\u{f1d8}"),
            View::Drafts => Icon::Glyph("\u{f044}"),
            View::Search => Icon::Om(name::SEARCH),
            View::Feed => Icon::Glyph("\u{f09e}"),
            View::PaperTrail => Icon::Om(name::DOCUMENT),
            View::SetAside => Icon::Glyph("\u{f02e}"),
            View::ReplyLater => Icon::Om(name::CLOCK),
        }
    }

    /// Only linked accounts have it: the worker isn't asked.
    fn account_only(self) -> bool {
        Self::ACCOUNT_NAV.contains(&self)
    }
}

/// A list's two sources, which arrive separately: the worker's (fast) and the linked accounts'
/// (a subprocess each). Rows show once the worker's part is in; the accounts' merge in when ready.
#[derive(Default)]
struct Parts {
    worker: Option<Part>,
    accounts: Option<Part>,
}

/// One source's threads, and for the Screener its waiting senders.
type Part = (Vec<ThreadSummary>, Vec<PendingSender>);

impl Parts {
    /// In both sources: the list is built again from them whenever the later one answers.
    fn set_unread(&mut self, id: &str, unread: bool) {
        for (threads, _) in self.worker.iter_mut().chain(self.accounts.iter_mut()) {
            for t in threads.iter_mut().filter(|t| t.id == id) {
                t.unread = unread;
            }
        }
    }
}
/// The linked accounts' part of a list, with what went wrong on the way.
type AccountPart = (Vec<ThreadSummary>, Vec<PendingSender>, Vec<AccountWarning>);
/// New-mail check: Inbox threads, waiting senders, and the accounts' (Screener, unread) counts.
type NewMail = (Vec<ThreadSummary>, Vec<PendingSender>, (i64, i64), Vec<AccountWarning>);

/// Where a thread is, for which of archive / move-to-Inbox applies.
fn is_archived(folder: &str) -> bool {
    matches!(folder, "archive" | "paper_trail")
}

/// Folders a thread can be archived from or brought back to the Inbox from.
fn is_movable(folder: &str) -> bool {
    matches!(
        folder,
        "inbox" | "archive" | "paper_trail" | "feed" | "set_aside" | "reply_later"
    )
}

/// A linked account's warning that its sign-in expired or was revoked.
fn signed_out(w: &AccountWarning) -> bool {
    w.code == crate::api::ErrorKind::AccountAuth.code()
}

struct Seen {
    inbox: HashMap<String, i64>,
    screener: HashSet<String>,
}

pub struct Ui {
    pub window: gtk::ApplicationWindow,
    pub client: Option<Client>,
    /// The worker plus linked accounts; every action on a thread goes through it by ID.
    pub mail: Option<Mail>,
    pub identities: RefCell<Option<Identities>>,
    /// Linked accounts' send-from addresses, by account name.
    pub account_identities: RefCell<Vec<(String, Address)>>,
    nav_views: Vec<View>,
    parts: RefCell<Parts>,
    /// The accounts' part of each view as last seen, shown at once while it refreshes.
    account_cache: RefCell<HashMap<View, Part>>,
    /// Waiting senders in the accounts' Screeners and unread threads in their Inboxes, for the sidebar badges.
    account_counts: Cell<(i64, i64)>,
    warning: gtk::Label,
    /// The linked accounts' warnings on show in `warning`, to say again after a switch of language.
    warnings: RefCell<Vec<AccountWarning>>,
    /// What the window could not do in the background, and the line under `warning` that says so.
    troubles: RefCell<BTreeMap<Trouble, String>>,
    trouble: gtk::Label,
    /// Deletes waiting out their undo toast; the window closing sends them.
    deleting: RefCell<Vec<Rc<Deleting>>>,
    /// How often mail is checked for while the window is active, the timer that does it, and when it last was.
    poll_seconds: u32,
    poll_timer: RefCell<Option<glib::SourceId>>,
    last_poll: Cell<Option<Instant>>,
    /// A "Sign in to …" button for each linked account whose sign-in expired.
    sign_in: gtk::Box,
    /// Accounts with a browser sign-in under way.
    signing_in: RefCell<HashSet<String>>,
    /// Accounts already announced as signed out, so the desktop notification comes once.
    signed_out_notified: RefCell<HashSet<String>>,
    /// Open compose windows, so closing the main window goes through their discard prompts.
    pub composes: RefCell<Vec<glib::WeakRef<gtk::Window>>>,
    /// The drafts open in a compose window, by ID, so that opening one again shows its window.
    pub draft_windows: RefCell<Vec<(String, glib::WeakRef<gtk::Window>)>>,
    /// Drafts being fetched for a compose window that is not up yet.
    draft_opening: RefCell<HashSet<String>>,
    view: Cell<View>,
    before_search: Cell<View>,
    query: RefCell<String>,
    semantic_base: RefCell<Vec<ThreadSummary>>,
    threads: RefCell<Vec<ThreadSummary>>,
    senders: RefCell<Vec<PendingSender>>,
    screener_threads: RefCell<Vec<ThreadSummary>>,
    current: RefCell<Option<ThreadDetail>>,
    /// The thread the user allowed remote images for (L). Tied to one thread, so a press while
    /// another thread is still loading can't unblock that one's trackers.
    images_for: RefCell<Option<(String, HashSet<String>)>>,
    /// The thread an open is in flight for, so a list rebuild keeps that row selected rather
    /// than the one still on screen (which would let e/i/u act on the wrong thread).
    opening: RefCell<Option<String>>,
    list_gen: Cell<u64>,
    /// A full (non-soft) list load is in flight: its rows aren't there yet, so nothing else should
    /// rebuild the list from stale data meanwhile.
    list_loading: Cell<bool>,
    open_gen: Cell<u64>,
    loading_more: Cell<bool>,
    exhausted: Cell<bool>,
    suppress: Cell<bool>,
    seen: RefCell<Option<Seen>>,
    nav: gtk::ListBox,
    badges: Vec<gtk::Label>,
    /// The worker's counts as last heard, for the badges and the window's title to be written again from.
    counts: RefCell<crate::api::Counts>,
    wide_only: Vec<gtk::Widget>,
    sidebar: gtk::Box,
    paned: gtk::Paned,
    compact: Cell<Option<bool>>,
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    /// What the list's place says while it has no rows ("Loading…", "Inbox zero."), written again after a switch of
    /// language, as `title` and `subtitle` are.
    empty: Live,
    list_stack: gtk::Stack,
    /// The icon of the box on show, beside `title`; nothing for a search by meaning.
    title_icon: gtk::Box,
    title: Live,
    subtitle: Live,
    /// The window's overlay, for toasts and the delete question.
    pub shell: Rc<omui::Shell>,
    search: gtk::SearchEntry,
    reader_stack: gtk::Stack,
    reader_subject: gtk::Label,
    archive_btn: gtk::Button,
    inbox_btn: gtk::Button,
    webview: webkit6::WebView,
    /// The window's single keys, which do nothing while the search field has the keyboard.
    pub keys: omui::Keys,
    /// Where an attachment is chosen: the desktop portal's dialog, or a stand-in in tests and scripted QA.
    pub picker: Rc<dyn omui::FilePicker>,
}

/// A label whose text a function writes, now and again after every switch of language: for text built from
/// translated strings and kept (a status line, an error), which would otherwise stay in the language it was made in.
#[derive(Clone)]
pub(super) struct Live {
    pub label: gtk::Label,
    text: Rc<RefCell<Rc<dyn Fn() -> String>>>,
}

impl Live {
    pub fn new(label: gtk::Label) -> Self {
        let text: Rc<RefCell<Rc<dyn Fn() -> String>>> = Rc::new(RefCell::new(Rc::new(String::new)));
        let (weak, write) = (label.downgrade(), text.clone());
        omui::i18n::on_change(&label, move || {
            if let Some(label) = weak.upgrade() {
                let text = write.borrow().clone();
                label.set_label(&text());
            }
        });
        Self { label, text }
    }

    /// Writes `text()` into the label, and again whenever the language changes.
    pub fn set(&self, text: impl Fn() -> String + 'static) {
        let text: Rc<dyn Fn() -> String> = Rc::new(text);
        self.label.set_label(&text());
        *self.text.borrow_mut() = text;
    }

    /// Text that is not the app's to translate (an error from the worker, a name), or nothing.
    pub fn set_plain(&self, text: &str) {
        let text = text.to_owned();
        self.set(move || text.clone());
    }
}

/// Makes `text`, translated, the tooltip and accessible name of `widget`, now and after each switch of language: for
/// what is not a literal at the call (a wrapper's argument, which the catalog test is told of).
fn bind_tooltip_text(widget: &gtk::Widget, text: &'static str) {
    omui::i18n::bind(widget, move |widget| {
        let text = omui::i18n::translate(text);
        widget.set_tooltip_text(Some(&text));
        widget.update_property(&[gtk::accessible::Property::Label(&text)]);
    });
}

/// A window's title, translated now and after each switch of language.
pub(super) fn bind_title(window: &gtk::Window, text: &'static str) {
    omui::i18n::bind(window, move |window| {
        window.set_title(Some(&omui::i18n::translate(text)))
    });
}

/// An icon of omui's, or the Nerd Font glyph the app drew before omui for the ones omui does not bundle yet.
#[derive(Clone, Copy)]
enum Icon {
    Om(&'static str),
    Glyph(&'static str),
}

const INBOX: Icon = Icon::Glyph("\u{f01c}");
const ARCHIVE: Icon = Icon::Glyph("\u{f187}");

impl Icon {
    fn widget(self) -> gtk::Widget {
        match self {
            Icon::Om(name) => omui::icon(name).upcast(),
            Icon::Glyph(glyph) => gtk::Label::builder()
                .label(glyph)
                .css_classes(["glyph"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build()
                .upcast(),
        }
    }
}

/// A borderless button showing `icon`; `tooltip`, translated and followed, is also its accessible name.
fn tip_button(icon: Icon, tooltip: &'static str) -> gtk::Button {
    let button = match icon {
        Icon::Om(name) => omui::icon_button(name, ""),
        Icon::Glyph(glyph) => gtk::Button::builder()
            .label(glyph)
            .css_classes(["header-action", "glyph"])
            .build(),
    };
    bind_tooltip_text(button.upcast_ref(), tooltip);
    button
}

/// `omui::confirm` for a question with a name in it (`Unlink {}?`), which `confirm` cannot translate from its English:
/// `texts` gives the heading, the body and the action's label, translated, and is asked again after each switch of
/// language while the dialog is open. Destructive, as every such question here is, so Enter cancels as Escape does.
pub(crate) fn ask_destructive(
    parent: &impl IsA<gtk::Widget>,
    texts: impl Fn() -> (String, String, String) + 'static,
    yes: impl FnOnce() + 'static,
) {
    let dialog = omui::Dialog::new(Some(""), Some(""));
    dialog.add_response("cancel", "");
    dialog.add_response("confirm", "");
    dialog.bind(move |dialog| {
        let (heading, body, action) = texts();
        dialog.set_heading(&heading);
        dialog.set_body(&body);
        // omui's own word, from omui's catalog, as `confirm` has it.
        dialog.set_response_label("cancel", &omui::i18n::translate("_Cancel"));
        dialog.set_response_label("confirm", &action);
    });
    dialog.set_response_appearance("confirm", omui::Appearance::Destructive);
    dialog.set_default_response("cancel");
    dialog.set_close_response("cancel");
    let yes = Cell::new(Some(yes));
    dialog.connect_response(move |_, id| {
        if id == "confirm"
            && let Some(yes) = yes.take()
        {
            yes();
        }
    });
    dialog.present(parent);
}

/// A sidebar button with an icon and a label, which the caller names; the label is hidden when the window is narrow.
fn sidebar_button(icon: Icon, wide_only: &mut Vec<gtk::Widget>) -> (gtk::Button, gtk::Label) {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&icon.widget());
    let label = gtk::Label::builder().xalign(0.0).build();
    content.append(&label);
    wide_only.push(label.clone().upcast());
    let b = gtk::Button::builder().child(&content).build();
    b.add_css_class("sidebar-footer");
    (b, label)
}

/// A window over the main one for managing something (Accounts, People): the window, with a `class` for scripts to
/// find it by, its root box, and the heading at the top of it, which the caller names (as it does the window).
pub(super) fn tool_window(ui: &Ui, class: &str, width: i32) -> (gtk::Window, gtk::Box, gtk::Label) {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.add_css_class("accounts");
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);
    let heading = omui::label("", "column-title");
    root.append(&heading);
    let window = gtk::Window::builder()
        .transient_for(&ui.window)
        .modal(true)
        .default_width(width)
        .child(&root)
        .build();
    window.add_css_class(class);
    // Ctrl+W closes it and Ctrl+Q the app, as in the main window.
    omui::quit_keys(&window);
    (window, root, heading)
}

/// Keeps a window's state alive until the window closes, so its handlers can hold it weakly.
pub(super) fn keep_until_closed<T: 'static>(window: &gtk::Window, state: &Rc<T>) {
    let keep = RefCell::new(Some(state.clone()));
    window.connect_destroy(move |_| drop(keep.take()));
}

impl Ui {
    pub fn new(app: &gtk::Application, config: Result<Config, crate::api::Error>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Cloudmail")
            .default_width(1320)
            .default_height(840)
            .build();
        window.set_icon_name(Some(crate::NAME));

        // Sidebar
        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sidebar.add_css_class("sidebar");
        sidebar.set_width_request(200);
        let brand = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        brand.add_css_class("brand");
        brand.append(&omui::icon(name::MAIL));
        brand.append(&gtk::Label::new(Some("cloudmail")));
        sidebar.append(&brand);
        let compose_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        compose_box.append(&omui::icon(name::COMPOSE));
        let compose_label = gtk::Label::builder().xalign(0.0).build();
        omui::i18n::bind_label(&compose_label, "Compose");
        compose_box.append(&compose_label);
        let compose_btn = gtk::Button::builder().child(&compose_box).build();
        omui::i18n::bind_tooltip(&compose_btn, "New message (c)");
        compose_btn.add_css_class("suggested-action");
        compose_btn.add_css_class("compose");
        sidebar.append(&compose_btn);
        let nav = gtk::ListBox::new();
        nav.set_selection_mode(gtk::SelectionMode::Single);
        let mut badges = Vec::new();
        let mut wide_only: Vec<gtk::Widget> = Vec::new();
        let mail = config.as_ref().ok().map(Mail::from_config);
        let mut nav_views = View::NAV.to_vec();
        // HEY's other boxes, under their own small heading; an account without extra folders
        // (Gmail) just merges into the four above.
        let boxes_from = mail.as_ref().and_then(|m| {
            m.accounts
                .iter()
                .find(|p| p.has_folder(View::Feed.folder()))
                .map(|p| p.label().to_string())
        });
        if let Some(heading) = boxes_from {
            nav_views.extend(View::ACCOUNT_NAV);
            nav.set_header_func(move |row, _| {
                if row.index() == View::NAV.len() as i32 {
                    let heading = gtk::Label::builder().label(&heading).xalign(0.0).build();
                    heading.add_css_class("nav-heading");
                    row.set_header(Some(&heading));
                } else {
                    row.set_header(gtk::Widget::NONE);
                }
            });
        }
        for (i, view) in nav_views.iter().enumerate() {
            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row_box.append(&view.icon().widget());
            let name = gtk::Label::builder().xalign(0.0).hexpand(true).build();
            let view = *view;
            omui::i18n::bind(&name, move |name| name.set_label(&view.title()));
            row_box.append(&name);
            wide_only.push(name.upcast());
            // The Screener's count asks for a decision; the others only say how much is unread.
            let badge = if i == 0 {
                omui::badge("", "")
            } else {
                gtk::Label::builder().css_classes(["count", "numeric"]).build()
            };
            badge.set_visible(false);
            row_box.append(&badge);
            badges.push(badge);
            nav.append(
                &gtk::ListBoxRow::builder()
                    .css_classes(["sidebar-row"])
                    .child(&row_box)
                    .build(),
            );
        }
        sidebar.append(&nav);
        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        spacer.set_vexpand(true);
        sidebar.append(&spacer);
        // Shown once the worker says you're its admin.
        let (people_btn, people_label) = sidebar_button(Icon::Om(name::USERS), &mut wide_only);
        omui::i18n::bind_label(&people_label, "People");
        omui::i18n::bind_tooltip(&people_btn, "Who else reads their mail on your worker; invite someone");
        people_btn.set_visible(false);
        sidebar.append(&people_btn);
        let (accounts_btn, accounts_label) = sidebar_button(Icon::Om(name::USER), &mut wide_only);
        omui::i18n::bind_label(&accounts_label, "Accounts");
        omui::i18n::bind_tooltip(&accounts_btn, "Linked accounts: HEY, Gmail, iCloud Mail");
        sidebar.append(&accounts_btn);
        let hint = gtk::Label::builder().xalign(0.0).build();
        omui::i18n::bind_label(&hint, "? all shortcuts");
        hint.add_css_class("hint");
        hint.add_css_class("dim-label");
        hint.add_css_class("caption");
        sidebar.append(&hint);
        wide_only.push(hint.upcast());
        wide_only.push(compose_label.upcast());
        wide_only.push(brand.upcast());

        // Thread list column
        let middle = gtk::Box::new(gtk::Orientation::Vertical, 0);
        middle.set_width_request(260);
        let search = gtk::SearchEntry::new();
        omui::i18n::bind(&search, |search| {
            search.set_placeholder_text(Some(&tr("Search mail · ~ meaning")));
        });
        search.add_css_class("mail-search");
        middle.append(&search);
        let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        title_row.add_css_class("column-title");
        let title_icon = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        title_row.append(&title_icon);
        let title = Live::new(gtk::Label::builder().xalign(0.0).build());
        title_row.append(&title.label);
        middle.append(&title_row);
        let subtitle = Live::new(
            gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .build(),
        );
        subtitle.label.add_css_class("column-sub");
        middle.append(&subtitle.label);
        // A linked account that failed: said once here, while the rest of the mail carries on.
        let warning = gtk::Label::builder().xalign(0.0).wrap(true).build();
        warning.add_css_class("account-warning");
        warning.set_visible(false);
        middle.append(&warning);
        let trouble = gtk::Label::builder().xalign(0.0).wrap(true).build();
        trouble.add_css_class("account-warning");
        trouble.set_visible(false);
        middle.append(&trouble);
        let sign_in = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        sign_in.add_css_class("account-sign-in");
        sign_in.set_visible(false);
        middle.append(&sign_in);
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Single);
        list.add_css_class("threadlist");
        let empty = Live::new(
            gtk::Label::builder()
                .wrap(true)
                .justify(gtk::Justification::Center)
                .build(),
        );
        empty.label.add_css_class("status-line");
        empty.label.add_css_class("empty");
        empty.label.set_valign(gtk::Align::Start);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        scroller.add_css_class("threadlist");
        // ListBox::remove_all() also drops a placeholder, so the empty state is a stack page.
        let list_stack = gtk::Stack::new();
        list_stack.set_vexpand(true);
        list_stack.add_named(&scroller, Some("list"));
        list_stack.add_named(&empty.label, Some("empty"));
        middle.append(&list_stack);

        // Reader
        let reader = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.add_css_class("toolbar");
        bar.add_css_class("reader-bar");
        // An empty spacer that pushes the buttons to the end and carries the subject as its tooltip.
        let reader_subject = gtk::Label::builder().hexpand(true).build();
        bar.append(&reader_subject);
        let reply_btn = tip_button(Icon::Glyph("\u{f112}"), "Reply (r)");
        let reply_all_btn = tip_button(Icon::Glyph("\u{f122}"), "Reply all (a)");
        let archive_btn = tip_button(ARCHIVE, "Archive (e)");
        let inbox_btn = tip_button(INBOX, "Move to Inbox (i)");
        let delete_btn = tip_button(Icon::Om(name::DELETE), "Delete (#)");
        let unread_btn = tip_button(Icon::Om(name::MAIL), "Mark unread (u)");
        let images_btn = tip_button(Icon::Om(name::IMAGE), "Load remote images (L)");
        for b in [
            &reply_btn,
            &reply_all_btn,
            &archive_btn,
            &inbox_btn,
            &delete_btn,
            &unread_btn,
            &images_btn,
        ] {
            bar.append(b);
        }
        reader.append(&bar);

        let settings = webkit6::Settings::new();
        settings.set_enable_javascript(false);
        settings.set_enable_javascript_markup(false);
        settings.set_enable_developer_extras(false);
        settings.set_enable_back_forward_navigation_gestures(false);
        let webview = webkit6::WebView::builder()
            .network_session(&webkit6::NetworkSession::new_ephemeral())
            .settings(&settings)
            .vexpand(true)
            .hexpand(true)
            .build();
        reader.append(&webview);

        let placeholder = Rc::new(omui::EmptyState::new(Some(name::MAIL), "", None));
        let write_placeholder = {
            let placeholder = placeholder.clone();
            move || {
                placeholder.set_title(&tr("Nothing selected"));
                placeholder.set_description(&tr("j / k to move · 1–5 to switch boxes\n? for all keys"));
            }
        };
        write_placeholder();
        omui::i18n::on_change(&placeholder.widget, write_placeholder);
        let reader_stack = gtk::Stack::new();
        reader_stack.add_named(&placeholder.widget, Some("empty"));
        reader_stack.add_named(&reader, Some("thread"));
        reader_stack.set_visible_child_name("empty");

        let paned = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&middle)
            .end_child(&reader_stack)
            .position(430)
            .shrink_start_child(false)
            .resize_start_child(false)
            .hexpand(true)
            .build();

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.append(&sidebar);
        match &config {
            Ok(_) => root.append(&paned),
            Err(e) => root.append(&setup_page(e)),
        }
        let shell = omui::Shell::new(&window, &root);
        let keys = omui::Keys::new(&window);
        // A QA script answers the portal's requests itself, with files or a failure (omui's `picker` command).
        let picker: Rc<dyn omui::FilePicker> = Rc::new(omui::PortalFilePicker::new());

        let poll_seconds = config
            .as_ref()
            .map(|c| c.poll_seconds)
            .unwrap_or(config::DEFAULT_POLL_SECONDS);
        let ui = Rc::new(Self {
            window,
            client: mail.as_ref().and_then(|m| m.client.clone()),
            mail,
            identities: RefCell::new(None),
            account_identities: RefCell::new(Vec::new()),
            nav_views,
            parts: RefCell::new(Parts::default()),
            account_cache: RefCell::new(HashMap::new()),
            account_counts: Cell::new((0, 0)),
            warning,
            warnings: RefCell::new(Vec::new()),
            troubles: RefCell::new(BTreeMap::new()),
            trouble,
            deleting: RefCell::new(Vec::new()),
            poll_seconds,
            poll_timer: RefCell::new(None),
            last_poll: Cell::new(None),
            sign_in,
            signing_in: RefCell::new(HashSet::new()),
            signed_out_notified: RefCell::new(HashSet::new()),
            composes: RefCell::new(Vec::new()),
            draft_windows: Default::default(),
            draft_opening: Default::default(),
            view: Cell::new(View::Inbox),
            before_search: Cell::new(View::Inbox),
            query: RefCell::new(String::new()),
            semantic_base: RefCell::new(Vec::new()),
            threads: RefCell::new(Vec::new()),
            senders: RefCell::new(Vec::new()),
            screener_threads: RefCell::new(Vec::new()),
            current: RefCell::new(None),
            images_for: RefCell::new(None),
            opening: RefCell::new(None),
            list_gen: Cell::new(0),
            list_loading: Cell::new(false),
            open_gen: Cell::new(0),
            loading_more: Cell::new(false),
            exhausted: Cell::new(false),
            suppress: Cell::new(false),
            seen: RefCell::new(None),
            nav,
            badges,
            counts: RefCell::new(Default::default()),
            wide_only,
            sidebar,
            paned,
            compact: Cell::new(None),
            list,
            scroller,
            empty,
            list_stack,
            title_icon,
            title,
            subtitle,
            shell,
            search,
            reader_stack,
            reader_subject,
            archive_btn,
            inbox_btn,
            webview,
            keys,
            picker,
        });
        ui.apply_webview_background();
        // GTK4 has no resize signal on windows; checking per frame is cheap and
        // catches tiling WM resizes.
        ui.window.add_tick_callback(clone!(
            #[weak]
            ui,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move |w, _| {
                ui.apply_width(w.width());
                glib::ControlFlow::Continue
            }
        ));

        ui.nav.connect_row_selected(clone!(
            #[weak]
            ui,
            move |_, row| {
                if ui.suppress.get() {
                    return;
                }
                if let Some(view) = row.and_then(|r| ui.nav_views.get(r.index() as usize))
                    && *view != ui.view.get()
                {
                    ui.set_view(*view);
                }
            }
        ));
        ui.list.connect_row_selected(clone!(
            #[weak]
            ui,
            move |_, row| {
                if ui.suppress.get() {
                    return;
                }
                if let Some(row) = row {
                    ui.open_index(row.index() as usize);
                }
            }
        ));
        // A click on a draft opens it, as Enter does; the keyboard's j and k only move along the list.
        ui.list.connect_row_activated(clone!(
            #[weak]
            ui,
            move |_, row| {
                if ui.view.get() == View::Drafts {
                    ui.open_draft(row.index() as usize);
                }
            }
        ));
        ui.scroller.connect_edge_reached(clone!(
            #[weak]
            ui,
            move |_, pos| {
                if pos == gtk::PositionType::Bottom {
                    ui.load_more();
                }
            }
        ));
        ui.search.connect_activate(clone!(
            #[weak]
            ui,
            move |entry| {
                let q = entry.text().trim().to_string();
                if q.is_empty() {
                    ui.exit_search();
                } else {
                    ui.start_search(q);
                }
            }
        ));

        // Quitting would take open drafts with it. Close each through its own close-request:
        // untouched ones just close, edited ones ask, and the main window waits for them.
        ui.window.connect_close_request(clone!(
            #[weak]
            ui,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                let open: Vec<gtk::Window> = ui.composes.borrow().iter().filter_map(|w| w.upgrade()).collect();
                for w in &open {
                    w.close();
                }
                let still_open = ui
                    .composes
                    .borrow()
                    .iter()
                    .filter_map(|w| w.upgrade())
                    .any(|w| w.is_visible());
                if still_open {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        ));
        compose_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| compose::open(&ui, Draft::default())
        ));
        reply_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| ui.reply(false)
        ));
        reply_all_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| ui.reply(true)
        ));
        ui.archive_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| ui.move_current("archive")
        ));
        ui.inbox_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| ui.move_current("inbox")
        ));
        delete_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| ui.delete_current()
        ));
        unread_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| ui.toggle_unread()
        ));
        images_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| ui.load_images()
        ));

        ui.webview.connect_decide_policy(clone!(
            #[weak]
            ui,
            #[upgrade_or]
            false,
            move |_, decision, kind| ui.decide_policy(decision, kind)
        ));

        accounts_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| accounts::show(&ui)
        ));
        people_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| people::show(&ui)
        ));
        if let Some(client) = ui.client.clone() {
            util::run(
                move || client.me().map_err(|e| e.to_string()),
                move |me: Result<crate::api::Me, String>| people_btn.set_visible(me.is_ok_and(|m| m.is_admin())),
            );
        }

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak]
            ui,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, mods| ui.on_key(key, mods)
        ));
        ui.window.add_controller(keys);
        ui.add_keys();
        shortcuts::install(&ui.window, false);
        // Ctrl+Q closes every window and Ctrl+W this one, each through its close-request: a draft asks first.
        omui::quit_keys(&ui.window);

        // What was written from translated text is written again in the new language, with the dates and numbers
        // in its forms; the message on show too, whose page holds the app's own words around the mail.
        omui::i18n::on_change(
            &ui.window,
            clone!(
                #[weak]
                ui,
                move || ui.relabel()
            ),
        );

        // The page in the web view is drawn from the theme's colours, which CSS does not reach.
        if let Some(theme) = omui::Theme::get() {
            theme.on_change(
                &ui.window,
                clone!(
                    #[weak]
                    ui,
                    move |_| {
                        ui.apply_webview_background();
                        ui.render_current();
                    }
                ),
            );
        }

        // A window that is closing takes its toasts with it: the deletes still waiting on one are sent now.
        ui.window.connect_destroy(clone!(
            #[weak]
            ui,
            move |_| {
                ui.stop_polling();
                let waiting: Vec<Rc<Deleting>> = ui.deleting.borrow().clone();
                for delete in &waiting {
                    ui.send_delete(delete);
                }
            }
        ));

        if ui.mail.is_some() {
            ui.set_view(View::Inbox);
            ui.check_new();
            ui.load_identities();
            ui.last_poll.set(Some(Instant::now()));
            // Mail is only checked for while the window is the active one: the timer stops when it is not (behind
            // another window, on another workspace, minimised), and coming back checks at once.
            ui.window.connect_is_active_notify(clone!(
                #[weak]
                ui,
                move |_| ui.sync_polling()
            ));
            ui.sync_polling();
            // Once the main window is up, so that the drafts' windows open over it.
            glib::idle_add_local_once(clone!(
                #[weak]
                ui,
                move || compose::restore(&ui)
            ));
        } else {
            ui.select_nav(View::Inbox);
        }
        #[cfg(debug_assertions)]
        devscript::start(&ui);
        ui
    }

    /// The single keys, which act unless a text field has the keyboard (where they are characters) or a dialog is
    /// open. A bare letter is that key alone and `<Shift>` names its upper case, which here is a different action.
    fn add_keys(self: &Rc<Self>) {
        let on = |key: &str, action: fn(&Rc<Ui>)| {
            let ui = Rc::downgrade(self);
            self.keys.on(key, move || {
                if let Some(ui) = ui.upgrade().filter(|ui| ui.mail.is_some()) {
                    action(&ui);
                }
            });
        };
        on("j", |ui| ui.move_selection(1));
        on("k", |ui| ui.move_selection(-1));
        on("o", |ui| {
            if ui.current.borrow().is_some() {
                ui.webview.grab_focus();
            }
        });
        on("e", |ui| ui.move_current("archive"));
        on("#", |ui| ui.delete_current());
        on("i", |ui| ui.move_current("inbox"));
        on("u", |ui| ui.toggle_unread());
        on("r", |ui| ui.reply(false));
        on("a", |ui| ui.reply(true));
        on("c", |ui| compose::open(ui, Draft::default()));
        on("/", |ui| {
            ui.search.grab_focus();
        });
        on("y", |ui| ui.decide_selected("approved"));
        on("n", |ui| ui.decide_selected("blocked"));
        on("<Shift>r", |ui| {
            // Everything the trouble line can report on is asked again, so that a line saying the window could not
            // check for mail goes as soon as it can, rather than at the next tick of the poll.
            ui.load_list(false);
            ui.last_poll.set(Some(Instant::now()));
            ui.check_new();
            ui.shell.toast(&tr("Refreshed"));
        });
        on("<Shift>l", |ui| ui.load_images());
        for digit in 1..=9u8 {
            let ui = Rc::downgrade(self);
            self.keys.on(&digit.to_string(), move || {
                if let Some(ui) = ui.upgrade().filter(|ui| ui.mail.is_some())
                    && let Some(view) = ui.nav_views.get(usize::from(digit - 1))
                {
                    ui.set_view(*view);
                }
            });
        }
    }

    /// Writes again, in the language now in use, whatever was built from translated text and kept.
    fn relabel(self: &Rc<Self>) {
        self.set_trouble_text();
        let warnings = self.warnings.borrow().clone();
        self.show_warnings(&warnings);
        let counts = self.counts.borrow().clone();
        self.show_counts(&counts);
        // The rows carry dates and "(no subject)"; a load under way builds them itself.
        if self.mail.is_some() && !self.list_loading.get() {
            self.rebuild_rows();
        }
        self.render_current();
    }

    pub fn present(&self) {
        self.window.present();
    }

    /// Shows the Screener, as a click on it in the sidebar does: for `cloudmail open cloudmail:screener`. Without an
    /// account there is none to show, and the window stays as it is.
    pub fn show_screener(self: &Rc<Self>) {
        if self.mail.is_some() {
            self.set_view(View::Screener);
        }
    }

    /// Shows one thread by its ID, as a click on its row does: for `cloudmail open <thread id>`, which a card under
    /// one of Ghost's answers runs. The list stays where it is when the thread is in it, and is the Inbox otherwise;
    /// the thread's row is the selected one wherever the list has it.
    pub fn show_thread(self: &Rc<Self>, id: &str) {
        if self.mail.is_none() {
            return;
        }
        let view = self.view.get();
        let listed = !matches!(view, View::Screener | View::Drafts) && self.threads.borrow().iter().any(|t| t.id == id);
        if !listed && view != View::Inbox {
            self.set_view(View::Inbox);
        }
        self.open_thread(id, false);
        // The row follows what is opening, here or when the list arrives.
        if !self.list_loading.get() {
            self.rebuild_rows();
        }
    }

    /// Opens one draft by its ID in a compose window, as Enter on its row in Drafts does: for
    /// `cloudmail open <draft id>`.
    pub fn show_draft(self: &Rc<Self>, id: &str) {
        self.open_draft_id(id.to_string());
    }

    /// Whether the window is still there. Closed, it is gone for good, though the app may live a little longer for
    /// work that is under way.
    pub fn is_open(&self) -> bool {
        self.window.application().is_some()
    }

    /// Says in the window that something done in the background failed, or with `None` that it works again.
    fn set_trouble(&self, trouble: Trouble, error: Option<String>) {
        {
            let mut troubles = self.troubles.borrow_mut();
            match error {
                Some(error) => troubles.insert(trouble, error),
                None => troubles.remove(&trouble),
            };
        }
        self.set_trouble_text();
    }

    fn set_trouble_text(&self) {
        let (text, details) = trouble_text(&self.troubles.borrow());
        self.trouble.set_label(&text);
        self.trouble
            .set_tooltip_text(Some(&details).filter(|d| !d.is_empty()).map(String::as_str));
        self.trouble.set_visible(!text.is_empty());
    }

    /// Tiled at half a laptop screen the three panes don't fit, so the sidebar
    /// collapses to icons and the list narrows.
    fn apply_width(&self, width: i32) {
        let compact = width > 0 && width < 1000;
        if self.compact.get() == Some(compact) {
            return;
        }
        self.compact.set(Some(compact));
        for w in &self.wide_only {
            w.set_visible(!compact);
        }
        self.sidebar.set_width_request(if compact { 56 } else { 200 });
        self.paned.set_position(if compact { 280 } else { 430 });
    }

    fn apply_webview_background(&self) {
        if let Ok(rgba) = gdk::RGBA::parse(tokens().background) {
            self.webview.set_background_color(&rgba);
        }
    }

    // ---- views & lists ---------------------------------------------------

    fn set_title(&self, icon: Option<Icon>, title: impl Fn() -> String + 'static) {
        omui::clear(&self.title_icon);
        if let Some(icon) = icon {
            self.title_icon.append(&icon.widget());
        }
        self.title.set(title);
    }

    fn select_nav(&self, view: View) {
        self.suppress.set(true);
        match self
            .nav_views
            .iter()
            .position(|v| *v == view)
            .and_then(|i| self.nav.row_at_index(i as i32))
        {
            Some(row) => self.nav.select_row(Some(&row)),
            None => self.nav.unselect_all(),
        }
        self.suppress.set(false);
    }

    fn set_view(self: &Rc<Self>, view: View) {
        self.view.set(view);
        self.select_nav(view);
        if view != View::Search {
            self.search.set_text("");
        }
        self.set_title(Some(view.icon()), move || view.title());
        self.subtitle.set_plain("");
        self.clear_reader();
        self.load_list(false);
    }

    fn start_search(self: &Rc<Self>, q: String) {
        if let Some(query) = q.strip_prefix('~').map(str::trim).filter(|q| !q.is_empty()) {
            self.semantic_search(query.to_owned());
            return;
        }
        if self.view.get() != View::Search {
            self.before_search.set(self.view.get());
        }
        *self.query.borrow_mut() = q;
        self.set_view(View::Search);
        self.list_focus();
    }

    fn semantic_search(self: &Rc<Self>, query: String) {
        if self.view.get() != View::Search {
            self.before_search.set(self.view.get());
            *self.semantic_base.borrow_mut() = self.threads.borrow().clone();
        } else if self.semantic_base.borrow().is_empty() {
            *self.semantic_base.borrow_mut() = self.threads.borrow().clone();
        }
        let candidates = self.semantic_base.borrow().clone();
        let records: Vec<_> = candidates.iter().map(|thread| serde_json::json!({"id":thread.id,"title":thread.subject,"text":format!("{} {}",thread.sender().unwrap_or_default(),thread.snippet).chars().take(4000).collect::<String>()})).collect();
        let generation = self.list_gen.get() + 1;
        self.list_gen.set(generation);
        self.view.set(View::Search);
        self.select_nav(View::Search);
        self.clear_reader();
        self.exhausted.set(true);
        self.list_loading.set(false);
        self.set_title(None, || tr("Semantic search"));
        self.subtitle.set(|| tr("Searching locally loaded conversations…"));
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let worded = query.clone();
            let ranked = gio::spawn_blocking(move || crate::recall_client::rank("cloudmail", &worded, &records, 20))
                .await
                .ok()
                .flatten();
            let Some(ui) = ui.upgrade() else { return };
            if ui.list_gen.get() != generation {
                return;
            }
            match ranked {
                Some(ids) => {
                    *ui.threads.borrow_mut() = ids
                        .iter()
                        .filter_map(|id| candidates.iter().find(|thread| &thread.id == id).cloned())
                        .collect();
                    ui.rebuild_rows();
                    ui.subtitle.set(|| tr("Semantic matches in loaded mail · local Recall"));
                }
                None => {
                    ui.start_search(query);
                    ui.shell
                        .toast(&tr("Recall unavailable or warming up; using mail’s text search"));
                }
            }
        });
    }

    fn exit_search(self: &Rc<Self>) {
        self.search.set_text("");
        if self.view.get() == View::Search {
            self.set_view(self.before_search.get());
        }
        self.list_focus();
    }

    fn list_focus(&self) {
        match self.list.selected_row() {
            Some(row) => row.grab_focus(),
            None => self.list.grab_focus(),
        };
    }

    fn load_list(self: &Rc<Self>, soft: bool) {
        self.semantic_base.borrow_mut().clear();
        if self.mail.is_none() {
            return;
        }
        let generation = self.list_gen.get() + 1;
        self.list_gen.set(generation);
        self.exhausted.set(false);
        self.loading_more.set(false);
        let view = self.view.get();
        self.list_loading.set(!soft);
        if !soft {
            self.empty.set(|| tr("Loading…"));
            self.list_stack.set_visible_child_name("empty");
            self.suppress.set(true);
            self.list.remove_all();
            self.suppress.set(false);
            // Start from what the accounts showed last time; it's replaced when they answer.
            let cached = self.account_cache.borrow().get(&view).cloned();
            *self.parts.borrow_mut() = Parts {
                worker: None,
                accounts: cached,
            };
        }
        let query = self.query.borrow().clone();
        let accounts = self.mail.clone().filter(|m| m.has_accounts());
        if accounts.is_none() {
            self.parts.borrow_mut().accounts = Some(Default::default());
        }
        // Without a worker every view is the accounts' alone.
        let worker = self.client.clone().filter(|_| !view.account_only());
        if let Some(client) = worker {
            let query = query.clone();
            util::run(
                move || -> Result<WorkerPart, String> {
                    match view {
                        View::Screener => Ok((client.threads("screener", None, None, 200)?, client.screener()?, None)),
                        View::Search => Ok((client.threads("inbox", Some(&query), None, PAGE)?, Vec::new(), None)),
                        View::Drafts => match client.drafts() {
                            Ok(drafts) => Ok((drafts.iter().map(Saved::summary).collect(), Vec::new(), None)),
                            // A worker from before drafts keeps none: the accounts' own are still shown, under
                            // a line that says how to update it.
                            Err(e) if e.kind == cloudmail_api::ErrorKind::WorkerOutdated => {
                                Ok((Vec::new(), Vec::new(), Some(e.to_string())))
                            }
                            Err(e) => Err(e.to_string()),
                        },
                        _ => Ok((client.threads(view.folder(), None, None, PAGE)?, Vec::new(), None)),
                    }
                },
                clone!(
                    #[weak(rename_to = ui)]
                    self,
                    move |result: Result<WorkerPart, String>| {
                        if ui.list_gen.get() != generation {
                            return;
                        }
                        match result {
                            Ok((threads, senders, outdated)) => {
                                if view != View::Screener {
                                    // Drafts come whole, not a page at a time.
                                    ui.exhausted.set(view == View::Drafts || threads.len() < PAGE as usize);
                                }
                                ui.parts.borrow_mut().worker = Some((threads, senders));
                                ui.set_trouble(Trouble::List, outdated);
                                ui.apply_parts();
                            }
                            Err(e) => {
                                ui.list_loading.set(false);
                                if soft {
                                    // The rows on show stay, with a line over them saying they may be stale.
                                    ui.set_trouble(Trouble::List, Some(e));
                                } else {
                                    // The page that takes the list's place says it; once is enough.
                                    ui.set_trouble(Trouble::List, None);
                                    ui.empty
                                        .set(move || omui::tr!("Couldn't load mail\n\n{}\n\nPress R to retry", e));
                                    ui.empty.label.add_css_class("error");
                                    ui.sync_empty();
                                }
                            }
                        }
                    }
                ),
            );
        } else {
            self.exhausted.set(true);
            self.parts.borrow_mut().worker = Some(Default::default());
        }
        if let Some(mail) = accounts {
            util::run(
                move || -> Result<_, String> {
                    let q = ThreadQuery {
                        folder: view.folder().into(),
                        limit: PAGE,
                        ..Default::default()
                    };
                    Ok(match view {
                        View::Screener => {
                            let (threads, mut warnings, _) = mail.accounts_list(&ThreadQuery { limit: 200, ..q });
                            let (senders, more) = mail.accounts_screener();
                            warnings.extend(more);
                            (threads, senders, warnings)
                        }
                        View::Search => {
                            let (threads, warnings, ..) =
                                mail.accounts_search(&cloudmail_api::SearchQuery::words(&query, PAGE));
                            (threads, Vec::new(), warnings)
                        }
                        View::Drafts => {
                            let (drafts, warnings) = mail.accounts_drafts();
                            (drafts.iter().map(Saved::summary).collect(), Vec::new(), warnings)
                        }
                        _ => {
                            let (threads, warnings, _) = mail.accounts_list(&q);
                            (threads, Vec::new(), warnings)
                        }
                    })
                },
                clone!(
                    #[weak(rename_to = ui)]
                    self,
                    move |result: Result<AccountPart, String>| {
                        if ui.list_gen.get() != generation {
                            return;
                        }
                        let Ok((threads, senders, warnings)) = result else {
                            return;
                        };
                        ui.show_warnings(&warnings);
                        // A failed account keeps its last good rows rather than blanking them.
                        let failed = !warnings.is_empty() && threads.is_empty() && senders.is_empty();
                        if !failed || ui.parts.borrow().accounts.is_none() {
                            if view != View::Search && !failed {
                                ui.account_cache
                                    .borrow_mut()
                                    .insert(view, (threads.clone(), senders.clone()));
                            }
                            ui.parts.borrow_mut().accounts = Some((threads, senders));
                        }
                        ui.apply_parts();
                    }
                ),
            );
        }
        if self.accounts_alone(view) {
            self.apply_parts();
        }
    }

    /// A view showing only the linked accounts' threads: a HEY box, or any view without a worker.
    fn accounts_alone(&self, view: View) -> bool {
        view.account_only() || self.client.is_none()
    }

    /// Builds the list from the parts in: nothing until the worker's (or, for a HEY box, the
    /// accounts') part is there. A page that isn't the worker's last holds back account threads
    /// older than it, so loading more only ever appends.
    fn apply_parts(self: &Rc<Self>) {
        let view = self.view.get();
        let (worker, accounts) = {
            let parts = self.parts.borrow();
            let Some(worker) = parts.worker.clone() else { return };
            if self.accounts_alone(view) && parts.accounts.is_none() {
                return;
            }
            (worker, parts.accounts.clone().unwrap_or_default())
        };
        self.list_loading.set(false);
        if view == View::Screener {
            let mut threads = worker.0;
            threads.extend(accounts.0);
            *self.screener_threads.borrow_mut() = threads;
            *self.senders.borrow_mut() = merge_senders(worker.1, accounts.1);
        } else {
            let oldest = if self.exhausted.get() {
                None
            } else {
                worker.0.last().map(|t| t.last_at)
            };
            let extra: Vec<ThreadSummary> = accounts
                .0
                .into_iter()
                .filter(|t| oldest.is_none_or(|o| t.last_at >= o))
                .collect();
            let mut threads = merge(worker.0, extra, u32::MAX);
            // A refresh while a delete waits out its undo still has the conversation; it stays out of the list.
            let deleting = self.deleting.borrow();
            threads.retain(|t| !deleting.iter().any(|d| d.id == t.id));
            *self.threads.borrow_mut() = threads;
        }
        self.rebuild_rows();
    }

    /// Says which linked account failed and why, or hides the note when none did. An account
    /// whose sign-in expired gets a button that signs it in again.
    fn show_warnings(self: &Rc<Self>, warnings: &[AccountWarning]) {
        *self.warnings.borrow_mut() = warnings.to_vec();
        let text = warnings
            .iter()
            .map(|w| {
                if signed_out(w) {
                    omui::tr!(
                        "{}: signed out (the sign-in expired or was revoked)",
                        self.account_label(&w.account)
                    )
                } else {
                    w.message.clone()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let details = warnings
            .iter()
            .map(|w| w.message.clone())
            .collect::<Vec<_>>()
            .join("\n");
        self.warning.set_label(&text);
        self.warning.set_tooltip_text(Some(&details));
        self.warning.set_visible(!text.is_empty());
        omui::clear(&self.sign_in);
        let expired: Vec<&AccountWarning> = warnings.iter().filter(|w| signed_out(w)).collect();
        for w in &expired {
            let name = w.account.clone();
            let label = self.account_label(&name);
            let button = gtk::Button::with_label(&omui::tr!("Sign in to {}", label));
            if self.signing_in.borrow().contains(&name) {
                button.set_label(&tr("Waiting for the sign-in…"));
                button.set_sensitive(false);
            }
            button.connect_clicked(clone!(
                #[weak(rename_to = ui)]
                self,
                move |b| {
                    b.set_label(&tr("Waiting for the sign-in…"));
                    b.set_sensitive(false);
                    ui.sign_in_account(&name);
                }
            ));
            self.sign_in.append(&button);
        }
        self.sign_in.set_visible(!expired.is_empty());
    }

    /// A linked account's service name ("Gmail"), or its config name when it isn't open.
    fn account_label(&self, name: &str) -> String {
        self.mail
            .as_ref()
            .and_then(|m| m.accounts.iter().find(|p| p.name() == name))
            .map(|p| p.label().to_string())
            .unwrap_or_else(|| name.to_string())
    }

    /// Runs the account's browser sign-in, then reloads so its mail comes back.
    fn sign_in_account(self: &Rc<Self>, name: &str) {
        let Some(account) = self
            .mail
            .as_ref()
            .and_then(|m| m.accounts.iter().find(|p| p.name() == name))
            .cloned()
        else {
            return;
        };
        if !self.signing_in.borrow_mut().insert(name.to_string()) {
            return;
        }
        let label = account.label().to_string();
        self.shell.toast(&omui::tr!(
            "Finish signing in to {} (in the browser or sign-in window)",
            label
        ));
        let name = name.to_string();
        // Not held as a write is: a sign-in waits on the browser for as long as the user takes, and closing the app
        // abandons it rather than leaving the app running out of sight until it gives up.
        util::run(
            move || account.sign_in(),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<(), String>| {
                    ui.signing_in.borrow_mut().remove(&name);
                    match result {
                        Ok(()) => {
                            ui.signed_out_notified.borrow_mut().remove(&name);
                            ui.shell.toast(&omui::tr!("Signed in to {}", label));
                            ui.load_identities();
                        }
                        Err(e) => ui.shell.toast(&e),
                    }
                    ui.load_list(true);
                    ui.check_new();
                }
            ),
        );
    }

    /// One desktop notification per account when its sign-in stops working (again after it's
    /// fixed and breaks once more), so a signed-out account isn't missed while the window is away.
    fn notify_signed_out(&self, warnings: &[AccountWarning]) {
        let expired: HashSet<&str> = warnings
            .iter()
            .filter(|w| signed_out(w))
            .map(|w| w.account.as_str())
            .collect();
        let mut notified = self.signed_out_notified.borrow_mut();
        notified.retain(|n| expired.contains(n.as_str()));
        for name in expired {
            if notified.insert(name.to_string()) {
                let label = self.account_label(name);
                util::notify(
                    &omui::tr!("Sign in to {} again", label),
                    &omui::tr!(
                        "{0}'s sign-in expired or was revoked, so its mail isn't showing. Open Cloudmail and choose Sign in to {0}.",
                        label
                    ),
                );
            }
        }
    }

    fn load_more(self: &Rc<Self>) {
        let view = self.view.get();
        if matches!(view, View::Screener | View::Drafts) || self.exhausted.get() || self.loading_more.get() {
            return;
        }
        let Some(client) = self.client.clone() else { return };
        // Pages follow the worker's own threads; held-back account threads slot in between.
        let Some(before) = self
            .parts
            .borrow()
            .worker
            .as_ref()
            .and_then(|w| w.0.last())
            .map(|t| t.last_at)
        else {
            return;
        };
        self.loading_more.set(true);
        let generation = self.list_gen.get();
        let query = self.query.borrow().clone();
        util::run(
            move || {
                let q = (view == View::Search).then_some(query.as_str());
                client.threads(view.folder(), q, Some(before), PAGE)
            },
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<Vec<ThreadSummary>, String>| {
                    ui.loading_more.set(false);
                    if ui.list_gen.get() != generation {
                        return;
                    }
                    match result {
                        Ok(more) => {
                            let exhausted = more.len() < PAGE as usize;
                            ui.exhausted.set(exhausted);
                            let known: HashSet<String> = ui.threads.borrow().iter().map(|t| t.id.clone()).collect();
                            let fresh: Vec<ThreadSummary> =
                                more.into_iter().filter(|t| !known.contains(&t.id)).collect();
                            let floor = if exhausted {
                                i64::MIN
                            } else {
                                fresh.last().map_or(i64::MIN, |t| t.last_at)
                            };
                            let held: Vec<ThreadSummary> = {
                                let mut parts = ui.parts.borrow_mut();
                                if let Some(w) = parts.worker.as_mut() {
                                    w.0.extend(fresh.iter().cloned());
                                }
                                parts
                                    .accounts
                                    .as_ref()
                                    .map(|a| {
                                        a.0.iter()
                                            .filter(|t| {
                                                t.last_at < before && t.last_at >= floor && !known.contains(&t.id)
                                            })
                                            .cloned()
                                            .collect()
                                    })
                                    .unwrap_or_default()
                            };
                            let sent = view == View::Sent;
                            let default_email = ui.default_email();
                            for t in merge(fresh, held, u32::MAX) {
                                ui.list.append(&rows::thread_row(&t, sent, default_email.as_deref()));
                                ui.threads.borrow_mut().push(t);
                            }
                            ui.update_subtitle();
                        }
                        Err(e) => ui.shell.toast(&e),
                    }
                }
            ),
        );
    }

    fn rebuild_rows(self: &Rc<Self>) {
        if self.mail.is_none() {
            return;
        }
        let keep = self
            .opening
            .borrow()
            .clone()
            .or_else(|| self.current.borrow().as_ref().map(|d| d.thread.id.clone()));
        let had_focus = self.list.focus_child().is_some();
        self.empty.label.remove_css_class("error");
        self.suppress.set(true);
        self.list.remove_all();
        let mut select = None;
        if self.view.get() == View::Screener {
            let screener_threads = self.screener_threads.borrow();
            for (i, s) in self.senders.borrow().iter().enumerate() {
                let r = rows::sender_row(s);
                let key = sender_key(s);
                r.approve.connect_clicked(clone!(
                    #[weak(rename_to = ui)]
                    self,
                    #[strong]
                    key,
                    move |_| ui.decide(&key, "approved")
                ));
                r.block.connect_clicked(clone!(
                    #[weak(rename_to = ui)]
                    self,
                    #[strong]
                    key,
                    move |_| ui.decide(&key, "blocked")
                ));
                self.list.append(&r.row);
                let latest = latest_thread_for(&screener_threads, &s.email);
                if keep.is_some() && latest.map(|t| &t.id) == keep.as_ref() {
                    select = Some(i);
                }
            }
            self.empty
                .set(|| tr("The Screener is empty.\n\nNew senders show up here first."));
        } else {
            let drafts = self.view.get() == View::Drafts;
            // Mail you wrote is headed by whom it is to; the address it is from is no news.
            let sent = self.view.get() == View::Sent || drafts;
            let default_email = self.default_email();
            for (i, t) in self.threads.borrow().iter().enumerate() {
                if drafts && t.from.is_none() {
                    let nobody = Address {
                        name: Some(tr("(no recipient yet)")),
                        email: String::new(),
                    };
                    let t = ThreadSummary {
                        from: Some(nobody),
                        ..t.clone()
                    };
                    self.list.append(&rows::thread_row(&t, sent, default_email.as_deref()));
                } else {
                    self.list.append(&rows::thread_row(t, sent, default_email.as_deref()));
                }
                if keep.as_deref() == Some(t.id.as_str()) {
                    select = Some(i);
                }
            }
            let text: fn() -> String = match self.view.get() {
                View::Inbox => || tr("Inbox zero.\n\nNothing needs you right now.\nPress c or Compose to write."),
                View::Search => || tr("No matches."),
                View::Drafts => || {
                    tr(
                        "No drafts.\n\nA message you save instead of sending waits here.\nEnter opens one to change or send it.",
                    )
                },
                View::PaperTrail => || tr("Nothing in Paper Trail.\n\nArchiving a HEY thread (e) puts it here."),
                _ => || tr("Nothing here."),
            };
            self.empty.set(text);
        }
        if let Some(row) = select.and_then(|i| self.list.row_at_index(i as i32)) {
            self.list.select_row(Some(&row));
            if had_focus {
                row.grab_focus();
            }
        }
        self.suppress.set(false);
        self.update_subtitle();
    }

    fn sync_empty(&self) {
        let page = if self.list.row_at_index(0).is_some() {
            "list"
        } else {
            "empty"
        };
        self.list_stack.set_visible_child_name(page);
    }

    fn update_subtitle(&self) {
        let view = self.view.get();
        let senders = self.senders.borrow().len();
        let query = self.query.borrow().clone();
        let (count, unread) = {
            let threads = self.threads.borrow();
            (threads.len(), threads.iter().filter(|t| t.unread).count())
        };
        let more = !self.exhausted.get();
        self.subtitle
            .set(move || subtitle_text(view, senders, &query, count, unread, more));
        self.sync_empty();
    }

    // ---- reading ----------------------------------------------------------

    fn clear_reader(&self) {
        self.open_gen.set(self.open_gen.get() + 1);
        *self.current.borrow_mut() = None;
        self.reader_stack.set_visible_child_name("empty");
    }

    fn open_index(self: &Rc<Self>, idx: usize) {
        // A draft is opened to be written on (Enter or a click: `open_draft`), not read here.
        if self.view.get() == View::Drafts {
            self.clear_reader();
            return;
        }
        let id = if self.view.get() == View::Screener {
            let senders = self.senders.borrow();
            let Some(sender) = senders.get(idx) else { return };
            latest_thread_for(&self.screener_threads.borrow(), &sender.email).map(|t| t.id.clone())
        } else {
            self.threads.borrow().get(idx).map(|t| t.id.clone())
        };
        match id {
            Some(id) => self.open_thread(&id, false),
            None => self.clear_reader(),
        }
    }

    fn open_thread(self: &Rc<Self>, id: &str, force: bool) {
        // Every open supersedes any load still in flight, including a quick j-then-k back to the
        // thread already shown; otherwise the late response would replace it under the highlight.
        let generation = self.open_gen.get() + 1;
        self.open_gen.set(generation);
        if !force && self.current.borrow().as_ref().is_some_and(|d| d.thread.id == id) {
            *self.opening.borrow_mut() = None;
            return;
        }
        let Some(mail) = self.mail.clone() else { return };
        *self.opening.borrow_mut() = Some(id.to_string());
        let id = id.to_string();
        util::run(
            move || mail.provider(&id)?.thread(&id, true),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<ThreadDetail, String>| {
                    if ui.open_gen.get() != generation {
                        return;
                    }
                    *ui.opening.borrow_mut() = None;
                    match result {
                        Ok(detail) => {
                            let unread = detail.thread.unread;
                            let id = detail.thread.id.clone();
                            *ui.current.borrow_mut() = Some(detail);
                            ui.render_current();
                            // A thread still waiting in the Screener stays unread until its sender is let in,
                            // whether it was opened from there or by its ID (`cloudmail open`).
                            let waiting = ui.view.get() == View::Screener
                                || ui
                                    .current
                                    .borrow()
                                    .as_ref()
                                    .is_some_and(|d| d.thread.folder == "screener");
                            if unread && !waiting {
                                ui.set_unread(&id, false);
                            }
                        }
                        Err(e) => ui.shell.toast(&omui::tr!("Couldn't open conversation: {}", e)),
                    }
                }
            ),
        );
    }

    /// Opens the draft in row `idx` of Drafts in a compose window, where it is changed, sent or discarded; the
    /// window it already has, if it is open.
    fn open_draft(self: &Rc<Self>, idx: usize) {
        let Some(id) = self.threads.borrow().get(idx).map(|t| t.id.clone()) else {
            return;
        };
        self.open_draft_id(id);
    }

    fn open_draft_id(self: &Rc<Self>, id: String) {
        let Some(mail) = self.mail.clone() else { return };
        self.draft_windows
            .borrow_mut()
            .retain(|(_, w)| w.upgrade().is_some_and(|w| w.is_visible()));
        let open = self
            .draft_windows
            .borrow()
            .iter()
            .find(|(open, _)| *open == id)
            .and_then(|(_, w)| w.upgrade());
        if let Some(window) = open {
            window.present();
            return;
        }
        // Enter and a click both ask; one window is enough.
        if !self.draft_opening.borrow_mut().insert(id.clone()) {
            return;
        }
        let opening = id.clone();
        util::run(
            move || mail.draft(&id),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<Saved, String>| {
                    ui.draft_opening.borrow_mut().remove(&opening);
                    match result {
                        Ok(draft) => compose::open(&ui, Draft::from_saved(&draft)),
                        Err(e) => {
                            ui.shell.toast(&omui::tr!("Couldn't open the draft: {}", e));
                            ui.load_list(true);
                        }
                    }
                }
            ),
        );
    }

    /// A draft was saved, sent or deleted: Drafts is read again if it is on show.
    pub fn drafts_changed(self: &Rc<Self>) {
        self.account_cache.borrow_mut().remove(&View::Drafts);
        if self.view.get() == View::Drafts {
            self.load_list(true);
        }
    }

    /// Deletes the selected draft, after asking: nothing brings it back from the worker, Gmail or HEY.
    fn delete_draft(self: &Rc<Self>) {
        let Some(id) = self
            .selected_index()
            .and_then(|i| self.threads.borrow().get(i).map(|t| t.id.clone()))
        else {
            return;
        };
        let ui = Rc::downgrade(self);
        // In English: `confirm` translates it, now and after a switch of language while it is open.
        omui::confirm(
            &self.window,
            "Delete this draft?",
            "It has not been sent.",
            "Delete",
            omui::Appearance::Destructive,
            move || {
                let Some(ui) = ui.upgrade() else { return };
                let Some(mail) = ui.mail.clone() else { return };
                let idx = ui.threads.borrow().iter().position(|t| t.id == id);
                if let Some(idx) = idx {
                    ui.threads.borrow_mut().remove(idx);
                    ui.remove_row(idx);
                }
                util::write(
                    move || mail.delete_draft(&id),
                    clone!(
                        #[weak]
                        ui,
                        move |result: Result<(), String>| {
                            match result {
                                Ok(()) => ui.shell.toast(&tr("Draft deleted")),
                                Err(e) => ui.shell.toast(&omui::tr!("Couldn't delete the draft: {}", e)),
                            }
                            ui.drafts_changed();
                        }
                    ),
                );
            },
        );
    }

    fn render_current(&self) {
        let current = self.current.borrow();
        let Some(detail) = current.as_ref() else { return };
        let subject = util::subject_or_placeholder(&detail.thread.subject);
        // The full subject heads the message pane; the toolbar keeps only its buttons.
        self.reader_subject.set_tooltip_text(Some(&subject));
        let folder = detail.thread.folder.as_str();
        self.archive_btn.set_visible(is_movable(folder) && !is_archived(folder));
        self.inbox_btn.set_visible(is_movable(folder) && folder != "inbox");
        // Consent covers the messages that were on screen when L was pressed; moving to another
        // thread ends it, and a message that arrived since stays blocked until L is pressed again.
        if self
            .images_for
            .borrow()
            .as_ref()
            .is_some_and(|(id, _)| *id != detail.thread.id)
        {
            *self.images_for.borrow_mut() = None;
        }
        let images = self
            .images_for
            .borrow()
            .as_ref()
            .is_some_and(|(_, allowed)| detail.messages.iter().all(|m| allowed.contains(&m.id)));
        let radius = omui::Theme::get().map_or(0, |theme| theme.radius());
        let html = html::thread(detail, &tokens(), radius, images);
        self.webview.load_html(&html, Some("about:blank"));
        self.reader_stack.set_visible_child_name("thread");
    }

    fn load_images(&self) {
        // For the messages on screen, which are what the user is looking at when they press L.
        let consent = self.current.borrow().as_ref().map(|d| {
            (
                d.thread.id.clone(),
                d.messages.iter().map(|m| m.id.clone()).collect::<HashSet<_>>(),
            )
        });
        let Some(consent) = consent else { return };
        if self.images_for.borrow().as_ref() != Some(&consent) {
            *self.images_for.borrow_mut() = Some(consent);
            self.render_current();
        }
    }

    fn decide_policy(self: &Rc<Self>, decision: &webkit6::PolicyDecision, kind: webkit6::PolicyDecisionType) -> bool {
        if !matches!(
            kind,
            webkit6::PolicyDecisionType::NavigationAction | webkit6::PolicyDecisionType::NewWindowAction
        ) {
            return false;
        }
        let Some(nav) = decision.downcast_ref::<webkit6::NavigationPolicyDecision>() else {
            return false;
        };
        let uri = nav
            .navigation_action()
            .and_then(|a| a.request())
            .and_then(|r| r.uri())
            .map(|u| u.to_string())
            .unwrap_or_default();
        if uri.is_empty() || uri.starts_with("about:") {
            return false;
        }
        decision.ignore();
        if let Some(id) = uri.strip_prefix(html::ATTACHMENT_SCHEME) {
            self.download_attachment(id);
        } else if uri.starts_with("mailto:") {
            compose::open(self, util::parse_mailto(&uri));
        } else if uri.starts_with("http://") || uri.starts_with("https://") {
            util::open_uri(&uri);
        }
        true
    }

    fn download_attachment(self: &Rc<Self>, id: &str) {
        let Some(mail) = self.mail.clone() else { return };
        // Only this thread's own attachments: a link in a message body can't fetch and open
        // some other file by naming its id.
        let Some(filename) = self.current.borrow().as_ref().and_then(|d| {
            d.messages
                .iter()
                .flat_map(|m| &m.attachments)
                .find(|a| a.id == id && !a.inline)
                .map(|a| a.filename.clone())
        }) else {
            return;
        };
        let id = id.to_string();
        self.shell.toast(&omui::tr!("Downloading {}…", filename));
        util::write(
            move || {
                let bytes = mail.provider(&id)?.download_attachment(&id)?.bytes;
                let dir = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                // Whole or not at all, and never over a file that is already there.
                crate::files::save_new(&dir, &attachment_file_name(&filename), &bytes).map_err(|e| e.to_string())
            },
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<std::path::PathBuf, String>| match result {
                    Ok(path) => {
                        ui.shell.toast(&omui::tr!("Saved {}", path.display()));
                        util::open_uri(&gio::File::for_path(&path).uri());
                    }
                    Err(e) => ui.shell.toast(&omui::tr!("Download failed: {}", e)),
                }
            ),
        );
    }

    // ---- actions ----------------------------------------------------------

    fn selected_index(&self) -> Option<usize> {
        self.list.selected_row().map(|r| r.index() as usize)
    }

    fn move_selection(&self, delta: i32) {
        let count = if self.view.get() == View::Screener {
            self.senders.borrow().len()
        } else {
            self.threads.borrow().len()
        } as i32;
        if count == 0 {
            return;
        }
        let next = match self.selected_index() {
            Some(i) => (i as i32 + delta).clamp(0, count - 1),
            None => 0,
        };
        if let Some(row) = self.list.row_at_index(next) {
            self.list.select_row(Some(&row));
            row.grab_focus();
        }
    }

    fn remove_row(self: &Rc<Self>, idx: usize) {
        if let Some(row) = self.list.row_at_index(idx as i32) {
            self.suppress.set(true);
            self.list.remove(&row);
            self.suppress.set(false);
        }
        let next = self
            .list
            .row_at_index(idx as i32)
            .or_else(|| idx.checked_sub(1).and_then(|i| self.list.row_at_index(i as i32)));
        match next {
            Some(row) => {
                self.list.select_row(Some(&row));
                row.grab_focus();
            }
            None => {
                self.clear_reader();
                self.list.grab_focus();
            }
        }
        self.update_subtitle();
    }

    /// Deletes the open conversation: your own mail for good (after asking), a linked account's
    /// to that account's Trash, where it can be restored.
    fn delete_current(self: &Rc<Self>) {
        if self.view.get() == View::Screener {
            return;
        }
        if self.view.get() == View::Drafts {
            self.delete_draft();
            return;
        }
        let Some(mail) = self.mail.clone() else { return };
        let id = {
            let threads = self.threads.borrow();
            let current = self.current.borrow();
            let Some(id) = self
                .selected_index()
                .and_then(|i| threads.get(i))
                .map(|t| t.id.clone())
                .or_else(|| current.as_ref().map(|d| d.thread.id.clone()))
            else {
                return;
            };
            id
        };
        if !mail.provider(&id).is_ok_and(|p| p.deletes_permanently()) {
            self.finish_delete(id);
            return;
        }
        let ui = Rc::downgrade(self);
        // In English: `confirm` translates it, now and after a switch of language while it is open.
        omui::confirm(
            &self.window,
            "Delete this conversation?",
            "It's deleted for good, with its attachments.",
            "Delete",
            omui::Appearance::Destructive,
            move || {
                if let Some(ui) = ui.upgrade() {
                    ui.finish_delete(id);
                }
            },
        );
    }

    fn finish_delete(self: &Rc<Self>, id: String) {
        let Some(mail) = self.mail.clone() else { return };
        let permanent = mail.provider(&id).is_ok_and(|p| p.deletes_permanently());
        let label = mail.provider(&id).map(|p| p.label().to_string()).unwrap_or_default();
        let idx = self.threads.borrow().iter().position(|t| t.id == id);
        let taken = idx.map(|index| Taken {
            thread: self.threads.borrow_mut().remove(index),
            index,
            view: self.view.get(),
            left_view: true,
        });
        if let Some(idx) = idx {
            self.remove_row(idx);
        }
        // So a late answer from the other source can't put it back.
        let mut guard = self.parts.borrow_mut();
        let parts = &mut *guard;
        for (threads, _) in parts.worker.iter_mut().chain(parts.accounts.iter_mut()) {
            threads.retain(|t| t.id != id);
        }
        drop(guard);
        if self.current.borrow().as_ref().is_some_and(|d| d.thread.id == id) {
            self.clear_reader();
        }
        self.forget_account_rows();
        let text = if permanent {
            tr("Deleted")
        } else {
            omui::tr!("Moved to {}'s Trash", label)
        };
        let delete = Rc::new(Deleting {
            taken,
            id,
            settled: Cell::new(false),
        });
        self.deleting.borrow_mut().push(delete.clone());
        // The toast's going, however it goes, is what sends the delete; Undo settles it first.
        self.shell.add_toast(
            omui::Toast::new(&text)
                .seconds(UNDO_SECONDS)
                .action(
                    &tr("Undo"),
                    clone!(
                        #[weak(rename_to = ui)]
                        self,
                        #[strong]
                        delete,
                        move || ui.undo_delete(&delete)
                    ),
                )
                .on_dismissed(clone!(
                    #[weak(rename_to = ui)]
                    self,
                    #[strong]
                    delete,
                    move || ui.send_delete(&delete)
                )),
        );
    }

    /// Whether `delete` is still waiting, which it then no longer is: the first of Undo and the send wins.
    fn settle_delete(&self, delete: &Rc<Deleting>) -> bool {
        self.deleting.borrow_mut().retain(|d| !Rc::ptr_eq(d, delete));
        !delete.settled.replace(true)
    }

    fn send_delete(self: &Rc<Self>, delete: &Rc<Deleting>) {
        if !self.settle_delete(delete) {
            return;
        }
        let Some(mail) = self.mail.clone() else { return };
        let id = delete.id.clone();
        util::write(
            move || mail.provider(&id)?.delete_thread(&id),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result| {
                    if let Err(e) = result {
                        ui.shell.toast(&omui::tr!("Couldn't delete conversation: {}", e));
                        ui.load_list(true);
                    }
                    ui.refresh_counts();
                }
            ),
        );
    }

    fn undo_delete(self: &Rc<Self>, delete: &Rc<Deleting>) {
        if !self.settle_delete(delete) {
            return;
        }
        // Nothing was sent, so the conversation is where it was: back in the list if that is still on show, and
        // otherwise there when its box is next opened.
        match &delete.taken {
            Some(taken) if taken.view == self.view.get() => self.put_back(taken),
            _ => self.load_list(true),
        }
        self.shell.toast(&tr("Undone"));
    }

    /// Puts a conversation that was taken out of the list on show, or changed box within it, back as it was, and
    /// opens it again.
    fn put_back(self: &Rc<Self>, taken: &Taken) {
        let thread = &taken.thread;
        if taken.left_view {
            {
                // In its source's part too, so that the other source answering does not drop it again.
                let account = self.mail.as_ref().is_some_and(|m| m.account_for(&thread.id).is_some());
                let mut parts = self.parts.borrow_mut();
                let part = if account {
                    &mut parts.accounts
                } else {
                    &mut parts.worker
                };
                if let Some((threads, _)) = part {
                    insert_by_date(threads, thread);
                }
            }
            {
                let mut threads = self.threads.borrow_mut();
                if !threads.iter().any(|t| t.id == thread.id) {
                    let at = taken.index.min(threads.len());
                    threads.insert(at, thread.clone());
                }
            }
            self.rebuild_rows();
            let index = self.threads.borrow().iter().position(|t| t.id == thread.id);
            if let Some(row) = index.and_then(|i| self.list.row_at_index(i as i32)) {
                self.list.select_row(Some(&row));
                row.grab_focus();
            }
        } else {
            for t in self.threads.borrow_mut().iter_mut().filter(|t| t.id == thread.id) {
                t.folder = thread.folder.clone();
            }
            if let Some(d) = self.current.borrow_mut().as_mut().filter(|d| d.thread.id == thread.id) {
                d.thread.folder = thread.folder.clone();
            }
            self.render_current();
        }
        self.forget_account_rows();
    }

    fn move_current(self: &Rc<Self>, folder: &'static str) {
        let view = self.view.get();
        if view == View::Screener {
            return;
        }
        let Some(mail) = self.mail.clone() else { return };
        let (idx, id, current_folder) = {
            let threads = self.threads.borrow();
            let idx = self.selected_index().filter(|&i| i < threads.len()).or_else(|| {
                let current = self.current.borrow();
                let current = &current.as_ref()?.thread.id;
                threads.iter().position(|t| t.id == *current)
            });
            let Some(idx) = idx else { return };
            (idx, threads[idx].id.clone(), threads[idx].folder.clone())
        };
        // Only between Inbox and Archive (for HEY: its boxes and Paper Trail; Gmail's are labels), like the toolbar
        // buttons: a Screener thread (reachable from Search) is moved by screening its sender.
        let already = if folder == "archive" {
            is_archived(&current_folder)
        } else {
            current_folder == folder
        };
        if already || !is_movable(&current_folder) {
            return;
        }
        let leaves_view =
            matches!((view, folder), (View::Inbox, "archive") | (View::Archive, "inbox")) || view.account_only();
        let new_folder = if folder == "archive" {
            mail.provider(&id).map_or("archive", |p| p.archive_folder()).to_string()
        } else {
            folder.to_string()
        };
        let new_folder = new_folder.as_str();
        let moved = Rc::new(Moved {
            taken: Taken {
                thread: self.threads.borrow()[idx].clone(),
                index: idx,
                view,
                left_view: leaves_view,
            },
            answered: Cell::new(None),
            undone: Cell::new(false),
        });
        if leaves_view {
            self.threads.borrow_mut().remove(idx);
            // So a late answer from the other source can't put it back.
            let mut guard = self.parts.borrow_mut();
            let parts = &mut *guard;
            for (threads, _) in parts.worker.iter_mut().chain(parts.accounts.iter_mut()) {
                threads.retain(|t| t.id != id);
            }
            drop(guard);
            self.clear_reader();
            self.remove_row(idx);
        } else {
            self.threads.borrow_mut()[idx].folder = new_folder.to_string();
            if let Some(d) = self.current.borrow_mut().as_mut().filter(|d| d.thread.id == id) {
                d.thread.folder = new_folder.to_string();
            }
            self.render_current();
        }
        self.forget_account_rows();
        let text = match (folder, new_folder) {
            (_, "paper_trail") => tr("Moved to Paper Trail"),
            ("archive", _) => tr("Archived"),
            _ => tr("Moved to Inbox"),
        };
        self.shell.toast_action(
            &text,
            &tr("Undo"),
            UNDO_SECONDS,
            clone!(
                #[weak(rename_to = ui)]
                self,
                #[strong]
                moved,
                move || ui.undo_move(&moved)
            ),
        );
        util::write(
            move || mail.provider(&id)?.move_thread(&id, folder),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result| {
                    moved.answered.set(Some(result.is_ok()));
                    match result {
                        Err(e) => {
                            ui.shell.toast(&omui::tr!("Couldn't move conversation: {}", e));
                            ui.load_list(true);
                        }
                        // Undo was pressed while this was on its way.
                        Ok(()) if moved.undone.get() => ui.send_move_back(&moved),
                        Ok(()) => {}
                    }
                    ui.refresh_counts();
                }
            ),
        );
    }

    fn undo_move(self: &Rc<Self>, moved: &Rc<Moved>) {
        if moved.undone.replace(true) {
            return;
        }
        // A move that failed has already said so and reloaded the list; there is nothing to take back.
        if moved.answered.get() == Some(false) {
            return;
        }
        if moved.taken.view == self.view.get() {
            self.put_back(&moved.taken);
        }
        self.shell.toast(&tr("Undone"));
        if moved.answered.get() == Some(true) {
            self.send_move_back(moved);
        }
    }

    /// Moves an undone conversation back to the box it was in.
    fn send_move_back(self: &Rc<Self>, moved: &Rc<Moved>) {
        let Some(mail) = self.mail.clone() else { return };
        let (id, folder) = (moved.taken.thread.id.clone(), moved.taken.thread.folder.clone());
        let view = moved.taken.view;
        util::write(
            move || mail.provider(&id)?.move_thread(&id, &folder),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result| {
                    if let Err(e) = &result {
                        ui.shell.toast(&omui::tr!("Couldn't undo: {}", e));
                    }
                    // Another box is on show than the one it went back to, or it did not go back: either way the
                    // list is asked for again rather than guessed at.
                    if result.is_err() || ui.view.get() != view {
                        ui.forget_account_rows();
                        ui.load_list(true);
                    }
                    ui.refresh_counts();
                }
            ),
        );
    }

    fn set_unread(self: &Rc<Self>, id: &str, unread: bool) {
        let Some(mail) = self.mail.clone() else { return };
        // A linked Inbox's unread count (in the Inbox badge) otherwise only catches up at the next poll.
        let before = self
            .threads
            .borrow()
            .iter()
            .find(|t| t.id == id)
            .map(|t| (t.unread, t.folder == "inbox"));
        if mail.account_for(id).is_some() && before.is_some_and(|(was, imbox)| imbox && was != unread) {
            let (screener, n) = self.account_counts.get();
            self.account_counts
                .set((screener, (n + if unread { 1 } else { -1 }).max(0)));
        }
        // The Screener's rows are senders, so only a thread list has a row to restyle.
        if self.view.get() != View::Screener
            && let Some(i) = self.threads.borrow().iter().position(|t| t.id == id)
            && let Some(row) = self.list.row_at_index(i as i32)
        {
            rows::set_row_unread(&row, unread);
        }
        for t in self.threads.borrow_mut().iter_mut().filter(|t| t.id == id) {
            t.unread = unread;
        }
        if let Some(d) = self.current.borrow_mut().as_mut().filter(|d| d.thread.id == id) {
            d.thread.unread = unread;
        }
        self.update_subtitle();
        let id = id.to_string();
        for list in self.account_cache.borrow_mut().values_mut() {
            for t in list.0.iter_mut().filter(|t| t.id == id) {
                t.unread = unread;
            }
        }
        self.parts.borrow_mut().set_unread(&id, unread);
        util::write(
            move || mail.provider(&id)?.set_unread(&id, unread),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result| {
                    if let Err(e) = result {
                        ui.shell.toast(&omui::tr!("Couldn't update: {}", e));
                    }
                    ui.refresh_counts();
                }
            ),
        );
    }

    fn toggle_unread(self: &Rc<Self>) {
        if self.view.get() == View::Drafts {
            return;
        }
        // In the Screener the rows are senders, not threads: act on the thread shown.
        let from_row = if self.view.get() == View::Screener {
            None
        } else {
            self.selected_index()
                .and_then(|i| self.threads.borrow().get(i).map(|t| (t.id.clone(), t.unread)))
        };
        let target = from_row.or_else(|| {
            self.current
                .borrow()
                .as_ref()
                .map(|d| (d.thread.id.clone(), d.thread.unread))
        });
        if let Some((id, unread)) = target {
            self.set_unread(&id, !unread);
            self.shell
                .toast(&if unread { tr("Marked read") } else { tr("Marked unread") });
        }
    }

    /// `key` is the sender's address (decided in the worker and wherever else they wait) or a
    /// linked account's sender ID.
    fn decide(self: &Rc<Self>, key: &str, status: &'static str) {
        let Some(mail) = self.mail.clone() else { return };
        let Some(idx) = self.senders.borrow().iter().position(|s| sender_key(s) == key) else {
            return;
        };
        let sender = self.senders.borrow_mut().remove(idx);
        let email = sender.email.clone();
        if sender.account.is_some() {
            let (n, unread) = self.account_counts.get();
            self.account_counts.set(((n - 1).max(0), unread));
        }
        self.screener_threads.borrow_mut().retain(|t| !t.is_from(&email));
        {
            let mut guard = self.parts.borrow_mut();
            let parts = &mut *guard;
            for (threads, senders) in parts.worker.iter_mut().chain(parts.accounts.iter_mut()) {
                threads.retain(|t| !t.is_from(&email));
                senders.retain(|s| !s.email.eq_ignore_ascii_case(&email));
            }
        }
        self.account_cache.borrow_mut().remove(&View::Screener);
        self.clear_reader();
        self.remove_row(idx);
        self.shell.toast(&if status == "approved" {
            omui::tr!("Let in {}", sender.display())
        } else {
            omui::tr!("Blocked {}", sender.display())
        });
        let key = key.to_string();
        util::write(
            move || mail.decide_sender(&key, status),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<(i64, Vec<AccountWarning>), String>| {
                    match result {
                        Err(e) => {
                            ui.shell.toast(&omui::tr!("Couldn't screen sender: {}", e));
                            ui.load_list(true);
                        }
                        Ok((_, warnings)) if !warnings.is_empty() => ui.show_warnings(&warnings),
                        Ok(_) => {}
                    }
                    ui.refresh_counts();
                    if let Some(seen) = ui.seen.borrow_mut().as_mut() {
                        seen.screener.remove(&sender.email.to_ascii_lowercase());
                    }
                }
            ),
        );
    }

    fn decide_selected(self: &Rc<Self>, status: &'static str) {
        if self.view.get() != View::Screener {
            return;
        }
        let key = self
            .selected_index()
            .and_then(|i| self.senders.borrow().get(i).map(sender_key));
        if let Some(key) = key {
            self.decide(&key, status);
        }
    }

    fn default_email(&self) -> Option<String> {
        let ids = self.identities.borrow();
        let ids = ids.as_ref()?;
        ids.default.as_ref().or(ids.identities.first()).map(|a| a.email.clone())
    }

    /// Your mailboxes (lowercased): the addresses the worker lets you send from.
    fn mailboxes(&self) -> HashSet<String> {
        let ids = self.identities.borrow();
        let mut out: HashSet<String> = ids
            .iter()
            .flat_map(|ids| ids.identities.iter().chain(&ids.default))
            .map(|a| a.email.to_ascii_lowercase())
            .collect();
        out.extend(
            self.account_identities
                .borrow()
                .iter()
                .map(|(_, a)| a.email.to_ascii_lowercase()),
        );
        out
    }

    /// Your mailboxes plus any address this conversation shows as yours.
    fn my_addresses(&self) -> HashSet<String> {
        let mut mine = self.mailboxes();
        if let Some(d) = self.current.borrow().as_ref() {
            if let Some(a) = &d.thread.to_address {
                mine.insert(a.to_ascii_lowercase());
            }
            for m in d.messages.iter().filter(|m| m.outgoing) {
                mine.insert(m.from.email.to_ascii_lowercase());
            }
        }
        mine
    }

    fn reply(self: &Rc<Self>, all: bool) {
        let draft = {
            let current = self.current.borrow();
            let Some(detail) = current.as_ref() else { return };
            let Some(msg) = detail.reply_target() else { return };
            let mine = self.my_addresses();
            let primary = msg.reply_recipients();
            let others: Vec<_> = primary
                .iter()
                .filter(|a| !mine.contains(&a.email.to_ascii_lowercase()))
                .collect();
            let primary = if others.is_empty() {
                primary.iter().collect()
            } else {
                others
            };
            let mut seen: HashSet<String> = HashSet::new();
            let to: Vec<_> = primary
                .iter()
                .filter(|a| seen.insert(a.email.to_ascii_lowercase()))
                .map(|a| a.formatted())
                .collect();
            seen.extend(mine.iter().cloned());
            let cc: Vec<_> = if all {
                msg.to
                    .iter()
                    .chain(&msg.cc)
                    .filter(|a| seen.insert(a.email.to_ascii_lowercase()))
                    .map(|a| a.formatted())
                    .collect()
            } else {
                Vec::new()
            };
            let text = msg.plain_text();
            // Reply from the mailbox the thread came to; an address routed here without a mailbox
            // can't send, so fall back to one of yours the message was sent to, else the default.
            let mailboxes = self.mailboxes();
            let from = detail
                .thread
                .to_address
                .iter()
                .chain(msg.to.iter().chain(&msg.cc).map(|a| &a.email))
                .find(|e| mailboxes.contains(&e.to_ascii_lowercase()))
                .cloned();
            Draft {
                to: to.join(", "),
                cc: cc.join(", "),
                subject: util::reply_subject(&msg.subject),
                body: util::quote(&text, &msg.from.display(), msg.date),
                reply_to_message_id: Some(msg.id.clone()),
                from,
                ..Default::default()
            }
        };
        compose::open(self, draft);
    }

    pub fn after_send(self: &Rc<Self>, thread_id: Option<&str>) {
        self.refresh_counts();
        if let Some(thread_id) = thread_id
            && self.current.borrow().as_ref().is_some_and(|d| d.thread.id == thread_id)
        {
            self.open_thread(thread_id, true);
        }
        if matches!(self.view.get(), View::Sent | View::Inbox) {
            self.load_list(true);
        }
        self.drafts_changed();
    }

    pub fn load_identities(self: &Rc<Self>) {
        if let Some(client) = self.client.clone() {
            util::run(
                move || client.identities(),
                clone!(
                    #[weak(rename_to = ui)]
                    self,
                    move |result| match result {
                        Ok(ids) => {
                            ui.set_trouble(Trouble::Addresses, None);
                            *ui.identities.borrow_mut() = Some(ids);
                            // A load still in flight will build its rows with the identities in place.
                            if ui.view.get() != View::Screener && !ui.list_loading.get() {
                                ui.rebuild_rows();
                            }
                        }
                        // Without them a reply cannot pick the address it came to, and From is empty.
                        Err(e) => ui.set_trouble(Trouble::Addresses, Some(e)),
                    }
                ),
            );
        } else {
            // No worker, no mailboxes of its own: only the accounts' addresses.
            *self.identities.borrow_mut() = Some(Default::default());
        }
        if let Some(mail) = self.mail.clone().filter(|m| m.has_accounts()) {
            util::run(
                move || Ok::<_, String>(mail.account_identities().0),
                clone!(
                    #[weak(rename_to = ui)]
                    self,
                    move |result: Result<Vec<(String, Address)>, String>| {
                        if let Ok(list) = result {
                            *ui.account_identities.borrow_mut() = list;
                        }
                    }
                ),
            );
        }
    }

    /// Account rows cached for other views may now be in the wrong box; they refresh on next visit.
    fn forget_account_rows(&self) {
        let view = self.view.get();
        self.account_cache.borrow_mut().retain(|v, _| *v == view);
    }

    // ---- polling ----------------------------------------------------------

    fn refresh_counts(self: &Rc<Self>) {
        let Some(client) = self.client.clone() else {
            self.show_counts(&Default::default());
            return;
        };
        util::run(
            move || client.counts(),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<crate::api::Counts, String>| match result {
                    Ok(c) => {
                        ui.set_trouble(Trouble::Counts, None);
                        ui.show_counts(&c);
                    }
                    // The badges keep their last numbers, which may no longer be right.
                    Err(e) => ui.set_trouble(Trouble::Counts, Some(e)),
                }
            ),
        );
    }

    /// The badges and title: the worker's counts plus the linked accounts'.
    fn show_counts(&self, c: &crate::api::Counts) {
        *self.counts.borrow_mut() = c.clone();
        let set = |i: usize, n: i64| {
            self.badges[i].set_label(&omui::i18n::format_int(n));
            self.badges[i].set_visible(n > 0);
        };
        let (account_screener, account_unread) = self.account_counts.get();
        let unread = c.inbox_unread + account_unread;
        set(0, c.screener + account_screener);
        set(1, unread);
        let title = if unread > 0 {
            format!("Cloudmail ({})", omui::i18n::format_int(unread))
        } else {
            "Cloudmail".into()
        };
        self.window.set_title(Some(&title));
    }

    /// Starts the timer that checks for mail when the window becomes the active one, and stops it when it no
    /// longer is. The window coming back checks at once ([`refresh_on_return`]) and then every `poll_seconds`.
    fn sync_polling(self: &Rc<Self>) {
        if !self.window.is_active() {
            self.stop_polling();
            return;
        }
        if self.poll_timer.borrow().is_some() {
            return;
        }
        if refresh_on_return(self.last_poll.get().map(|at| at.elapsed())) {
            self.poll();
        }
        let timer = glib::timeout_add_seconds_local(
            self.poll_seconds,
            clone!(
                #[weak(rename_to = ui)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    ui.poll();
                    glib::ControlFlow::Continue
                }
            ),
        );
        self.poll_timer.replace(Some(timer));
    }

    fn stop_polling(&self) {
        if let Some(timer) = self.poll_timer.take() {
            timer.remove();
        }
    }

    fn poll(self: &Rc<Self>) {
        self.last_poll.set(Some(Instant::now()));
        let paginated = self.view.get() != View::Screener && self.threads.borrow().len() > PAGE as usize;
        if self.view.get() != View::Search && !paginated {
            self.load_list(true);
        }
        self.check_new();
    }

    fn check_new(self: &Rc<Self>) {
        if self.mail.is_none() {
            return;
        }
        let client = self.client.clone();
        let accounts = self.mail.clone().filter(|m| m.has_accounts());
        self.refresh_counts();
        util::run(
            move || {
                let (mut inbox, mut screener) = match &client {
                    Some(c) => (c.threads("inbox", None, None, 25)?, c.screener()?),
                    None => (Vec::new(), Vec::new()),
                };
                let mut counts = (0, 0);
                let mut warnings = Vec::new();
                if let Some(mail) = accounts {
                    let (threads, list_warnings, _) = mail.accounts_list(&ThreadQuery {
                        folder: "inbox".into(),
                        limit: 50,
                        ..Default::default()
                    });
                    let (senders, screener_warnings) = mail.accounts_screener();
                    warnings.extend(list_warnings);
                    warnings.extend(screener_warnings);
                    let senders = merge_senders(Vec::new(), senders)
                        .into_iter()
                        .filter(|s| !screener.iter().any(|w| w.email.eq_ignore_ascii_case(&s.email)))
                        .collect::<Vec<_>>();
                    counts = (senders.len() as i64, threads.iter().filter(|t| t.unread).count() as i64);
                    inbox.extend(threads);
                    screener.extend(senders);
                }
                Ok::<_, cloudmail_api::Error>((inbox, screener, counts, warnings))
            },
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<NewMail, String>| {
                    let (inbox, screener, counts, warnings) = match result {
                        Ok(new) => new,
                        Err(e) => {
                            ui.set_trouble(Trouble::NewMail, Some(e));
                            return;
                        }
                    };
                    ui.set_trouble(Trouble::NewMail, None);
                    ui.notify_signed_out(&warnings);
                    if ui.account_counts.replace(counts) != counts {
                        ui.refresh_counts();
                    }
                    let fresh = Seen {
                        inbox: inbox.iter().map(|t| (t.id.clone(), t.last_at)).collect(),
                        screener: screener.iter().map(|s| s.email.to_ascii_lowercase()).collect(),
                    };
                    let mut seen = ui.seen.borrow_mut();
                    if let Some(old) = seen.as_ref() {
                        let new_mail: Vec<_> = inbox
                            .iter()
                            .filter(|t| t.unread && old.inbox.get(&t.id).is_none_or(|prev| t.last_at > *prev))
                            .collect();
                        let new_senders: Vec<_> = screener
                            .iter()
                            .filter(|s| !old.screener.contains(&s.email.to_ascii_lowercase()))
                            .collect();
                        if new_mail.len() > 3 {
                            util::notify(&omui::trn!("{n} new emails", new_mail.len()), "");
                        } else {
                            for t in new_mail {
                                let who = t.sender().unwrap_or_default();
                                util::notify(&who, &t.subject);
                            }
                        }
                        if new_senders.len() > 3 {
                            util::notify(
                                &tr("The Screener"),
                                &omui::trn!("{n} new senders waiting", new_senders.len()),
                            );
                        } else {
                            for s in new_senders {
                                util::notify(
                                    &omui::tr!("Screener: {}", s.display()),
                                    s.last_subject.as_deref().unwrap_or(""),
                                );
                            }
                        }
                    }
                    *seen = Some(fresh);
                }
            ),
        );
    }

    // ---- keyboard ---------------------------------------------------------

    /// The keys that are not single characters: Escape leaves a search (from its field too), and Enter takes the
    /// keyboard into the open message. The letters are `add_keys`'s.
    pub(super) fn on_key(self: &Rc<Self>, key: gdk::Key, _mods: gdk::ModifierType) -> glib::Propagation {
        use glib::Propagation::{Proceed, Stop};
        // omui draws its dialogs inside this window: every key is the dialog's while one is up. omui holds back the
        // window's shortcut controllers, not this one.
        if self.shell.dialog_open() {
            return Proceed;
        }
        let typing = omui::text_has_focus(&self.window);
        if key == gdk::Key::Escape {
            if typing || self.view.get() == View::Search {
                self.exit_search();
                return Stop;
            }
            return Proceed;
        }
        let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter);
        if !typing && self.mail.is_some() && enter && self.view.get() == View::Drafts {
            if let Some(idx) = self.selected_index() {
                self.open_draft(idx);
            }
            return Stop;
        }
        if !typing && self.mail.is_some() && enter && self.current.borrow().is_some() {
            self.webview.grab_focus();
            return Stop;
        }
        Proceed
    }
}

/// What screens a sender: a linked account's sender ID, else their address.
fn sender_key(s: &PendingSender) -> String {
    s.id.clone().unwrap_or_else(|| s.email.clone())
}

fn latest_thread_for<'a>(threads: &'a [ThreadSummary], email: &str) -> Option<&'a ThreadSummary> {
    threads.iter().filter(|t| t.is_from(email)).max_by_key(|t| t.last_at)
}

/// The sender's filename with path separators and control characters made harmless.
fn attachment_file_name(filename: &str) -> String {
    let clean: String = filename
        .chars()
        .map(|c| if c == '/' || c.is_control() { '_' } else { c })
        .collect();
    if clean.trim().is_empty() || clean == "." || clean == ".." {
        "attachment".to_string()
    } else {
        clean
    }
}

/// The theme's colours now, for what is drawn outside CSS.
fn tokens() -> omui::Tokens {
    omui::Theme::get().map_or_else(omui::Tokens::fallback, |theme| theme.tokens())
}

fn setup_page(error: &crate::api::Error) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    b.set_hexpand(true);
    b.add_css_class("setup");
    let t = omui::label("", "title-2");
    omui::i18n::bind_label(&t, "Almost there");
    t.add_css_class("accent");
    b.append(&t);
    let l = Live::new(gtk::Label::builder().selectable(true).wrap(true).xalign(0.0).build());
    let error = error.clone();
    l.set(move || crate::setup_hint(&error));
    b.append(&l.label);
    b.upcast()
}

/// The line under a list's title: how many conversations (with a `+` while more can be loaded) and how many unread,
/// the senders waiting in the Screener, or a search's results.
fn subtitle_text(view: View, senders: usize, query: &str, count: usize, unread: usize, more: bool) -> String {
    match view {
        View::Screener if senders == 0 => String::new(),
        View::Screener => omui::trn!("{n} new senders · y lets them in, n blocks", senders),
        View::Search => omui::trn!("“{}” · {n} results", count, query),
        _ if count == 0 => String::new(),
        View::Drafts => omui::trn!("{n} drafts", count),
        _ => match (more, unread) {
            (false, 0) => omui::trn!("{n} conversations", count),
            (true, 0) => omui::trn!("{n}+ conversations", count),
            (false, unread) => omui::trn!(
                "{n} conversations · {} unread",
                count,
                omui::i18n::format_int(unread as i64)
            ),
            (true, unread) => omui::trn!(
                "{n}+ conversations · {} unread",
                count,
                omui::i18n::format_int(unread as i64)
            ),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_coming_back_checks_for_mail_unless_it_just_did() {
        assert!(refresh_on_return(None), "never checked");
        assert!(refresh_on_return(Some(Duration::from_secs(60))));
        assert!(refresh_on_return(Some(RETURN_REFRESH_AFTER)));
        assert!(
            !refresh_on_return(Some(Duration::from_secs(2))),
            "a dialog closing is not a return"
        );
    }

    #[test]
    fn background_failures_are_said_once_per_cause() {
        crate::test_catalogs();
        let line = |troubles: &BTreeMap<Trouble, String>| trouble_text(troubles).0;
        let mut troubles = BTreeMap::new();
        assert_eq!(trouble_text(&troubles), (String::new(), String::new()));
        troubles.insert(Trouble::Counts, "HTTP 503".to_string());
        assert_eq!(line(&troubles), "Couldn't update the counts: HTTP 503");
        troubles.insert(Trouble::List, "HTTP 503".to_string());
        troubles.insert(Trouble::NewMail, "HTTP 503".to_string());
        troubles.insert(Trouble::Addresses, "bad response: EOF".to_string());
        assert_eq!(
            line(&troubles),
            "3 things the window does in the background failed: HTTP 503\n\
             Couldn't load your addresses: bad response: EOF"
        );
        // The tooltip says each in full.
        assert_eq!(
            trouble_text(&troubles).1,
            "Couldn't refresh the list: HTTP 503\nCouldn't check for new mail: HTTP 503\n\
             Couldn't update the counts: HTTP 503\nCouldn't load your addresses: bad response: EOF"
        );
        troubles.remove(&Trouble::Addresses);
        troubles.remove(&Trouble::NewMail);
        assert_eq!(
            line(&troubles),
            "2 things the window does in the background failed: HTTP 503"
        );
    }

    #[test]
    fn the_subtitle_counts_in_whole_sentences() {
        crate::test_catalogs();
        assert_eq!(subtitle_text(View::Inbox, 0, "", 0, 0, false), "");
        assert_eq!(subtitle_text(View::Inbox, 0, "", 1, 0, false), "1 conversation");
        assert_eq!(
            subtitle_text(View::Inbox, 0, "", 1200, 3, true),
            "1,200+ conversations · 3 unread"
        );
        assert_eq!(
            subtitle_text(View::Screener, 1, "", 0, 0, false),
            "1 new sender · y lets them in, n blocks"
        );
        assert_eq!(
            subtitle_text(View::Search, 0, "lake", 2, 0, false),
            "“lake” · 2 results"
        );
    }

    #[test]
    fn an_undone_conversation_goes_back_where_its_date_puts_it() {
        let thread = |id: &str, last_at: i64| ThreadSummary {
            id: id.into(),
            last_at,
            ..Default::default()
        };
        let ids = |threads: &[ThreadSummary]| threads.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        let mut threads = vec![thread("new", 30), thread("old", 10)];
        insert_by_date(&mut threads, &thread("mid", 20));
        assert_eq!(ids(&threads), ["new", "mid", "old"]);
        insert_by_date(&mut threads, &thread("mid", 20));
        assert_eq!(
            ids(&threads),
            ["new", "mid", "old"],
            "a refresh had already brought it back"
        );
        insert_by_date(&mut threads, &thread("oldest", 1));
        insert_by_date(&mut threads, &thread("newest", 99));
        assert_eq!(ids(&threads), ["newest", "new", "mid", "old", "oldest"]);
    }

    #[test]
    fn marking_unread_reaches_the_worker_s_part_and_the_accounts() {
        let thread = |id: &str| ThreadSummary {
            id: id.into(),
            ..Default::default()
        };
        let mut parts = Parts {
            worker: Some((vec![thread("t1"), thread("t2")], Vec::new())),
            accounts: Some((vec![thread("hey:9")], Vec::new())),
        };
        parts.set_unread("t1", true);
        parts.set_unread("hey:9", true);
        let unread = |part: &Option<Part>| -> Vec<bool> { part.iter().flat_map(|p| &p.0).map(|t| t.unread).collect() };
        assert_eq!(unread(&parts.worker), [true, false]);
        assert_eq!(unread(&parts.accounts), [true]);
    }
}
