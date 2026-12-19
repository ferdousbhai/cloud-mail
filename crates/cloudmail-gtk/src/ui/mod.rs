pub mod compose;
#[cfg(debug_assertions)]
mod devscript;
mod html;
mod labels;
mod people;
mod rows;
mod settings;
mod shortcuts;

use gtk::{gdk, gio, glib, glib::clone, pango, prelude::*};
use omui::icons::name;
use omui::tr;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use webkit6::prelude::*;

use crate::api::push::{PushEvent, PushStop, spawn_watcher};
use crate::api::{
    Boot, Client, Draft as Saved, DraftSummary, Identities, Label, PendingSender, SearchQuery, ThreadDetail,
    ThreadSummary,
};
use crate::cache::LocalCache;
use crate::config::{self, Config, FastConfig};
use crate::util::{self, Draft};

const PAGE: u32 = 50;
/// Bounded LRU cache of fetched conversations so switching back and forth with j/k is instantaneous.
const THREAD_CACHE_CAP: usize = 48;
/// Two uncached opens closer than this coalesce into one request after `OPEN_COALESCE_DELAY`,
/// so holding j/k through a list doesn't flood the worker with cancelled fetches.
const OPEN_RAPID_WINDOW: Duration = Duration::from_millis(120);
const OPEN_COALESCE_DELAY: Duration = Duration::from_millis(50);
/// Coalesces bursts of `/api/watch` push notices into one single-request sync.
const PUSH_DEBOUNCE: Duration = Duration::from_millis(150);

static NEXT_UI_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Main-thread registry of open windows for waking `Ui` from background `/api/watch` threads via `MainContext::invoke`.
    static PUSH_TARGETS: RefCell<HashMap<u64, std::rc::Weak<Ui>>> = RefCell::new(HashMap::new());
}

enum PendingLaunch {
    Screener,
    Thread(String),
    Draft(String),
    Mailto(String),
}

/// How long an archive or a delete can be taken back from its toast.
const UNDO_SECONDS: u32 = 6;

/// The window coming back to the front is shown the news at once, unless it was already this recent: closing a
/// compose window or a dialog also brings it back, and that is no reason to ask the worker again.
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

/// What the worker gives a view.
#[derive(Default)]
struct Loaded {
    threads: Vec<ThreadSummary>,
    /// The senders waiting, for the Screener.
    senders: Vec<PendingSender>,
    /// Where the next page of Drafts begins.
    drafts_cursor: Option<String>,
    /// How to update a worker from before drafts, asked for them.
    outdated: Option<String>,
}

impl From<Vec<ThreadSummary>> for Loaded {
    fn from(threads: Vec<ThreadSummary>) -> Self {
        Self {
            threads,
            ..Default::default()
        }
    }
}

/// A page of drafts as rows of the list, and where the next one begins.
fn drafts_page(client: &Client, cursor: Option<&str>, limit: u32) -> Result<Loaded, crate::api::Error> {
    let page = client.drafts(cursor, Some(limit))?;
    Ok(Loaded {
        threads: page.drafts.iter().map(DraftSummary::row).collect(),
        drafts_cursor: page.next_cursor,
        ..Default::default()
    })
}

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

/// A delete that its toast can still undo. Nothing can bring a conversation back once the worker has deleted it, so
/// the delete itself waits for the toast to go: until then the conversation is only out of the list.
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
    /// Messages written and not sent.
    Drafts,
    /// Starred conversations, wherever they are.
    Starred,
    /// The conversations with one label (`Ui::label`), wherever they are.
    Label,
    Search,
}

impl View {
    const NAV: [View; 6] = [
        View::Screener,
        View::Inbox,
        View::Archive,
        View::Sent,
        View::Drafts,
        View::Starred,
    ];

    fn folder(self) -> &'static str {
        match self {
            View::Screener => "screener",
            View::Inbox | View::Search | View::Starred | View::Label => "inbox",
            View::Archive => "archive",
            View::Sent => "sent",
            View::Drafts => "drafts",
        }
    }

    /// The box's name, in the language of the moment.
    fn title(self) -> String {
        match self {
            View::Screener => tr("The Screener"),
            View::Inbox => tr("Inbox"),
            View::Archive => tr("Archive"),
            View::Sent => tr("Sent"),
            View::Drafts => tr("Drafts"),
            View::Starred => tr("Starred"),
            View::Label => tr("Label"),
            View::Search => tr("Search"),
        }
    }

    /// The box's icon, one of omui's.
    fn icon(self) -> &'static str {
        match self {
            View::Screener => name::FILTER,
            View::Inbox => name::INBOX,
            View::Archive => name::ARCHIVE,
            View::Sent => name::SEND,
            View::Drafts => name::COMPOSE,
            View::Starred => name::STARRED,
            View::Label => name::TAG,
            View::Search => name::SEARCH,
        }
    }
}

/// Optional Inbox and Screener snapshots fetched by `check_new`.
type NewMailCheck = (Option<Vec<ThreadSummary>>, Option<Vec<PendingSender>>);

/// How many top Inbox threads `check_new` and `load_list` compare for new-mail notifications.
const CHECK_NEW_INBOX: usize = 25;

/// Visible virtualized list slots keyed by `GtkListItem` pointer, so in-place summary updates rebind live rows.
type RowPool = Rc<RefCell<HashMap<usize, (glib::WeakRef<gtk::ListItem>, rows::ThreadRowWidgets)>>>;

/// Folders a thread can be archived from or brought back to the Inbox from.
fn is_movable(folder: &str) -> bool {
    matches!(folder, "inbox" | "archive")
}

#[derive(Default)]
struct Seen {
    inbox: Option<HashMap<String, i64>>,
    screener: Option<HashSet<String>>,
}

impl Seen {
    /// Updates the seen Inbox window (top `CHECK_NEW_INBOX` threads) and returns any newly unread threads to notify.
    /// The first call seeds the baseline and returns empty.
    fn observe_inbox<'a>(&mut self, inbox: &'a [ThreadSummary]) -> Vec<&'a ThreadSummary> {
        let top = &inbox[..inbox.len().min(CHECK_NEW_INBOX)];
        let fresh: HashMap<String, i64> = top.iter().map(|t| (t.id.clone(), t.last_at)).collect();
        let new_mail = match self.inbox.as_ref() {
            Some(old) => top
                .iter()
                .filter(|t| t.unread && old.get(&t.id).is_none_or(|prev| t.last_at > *prev))
                .collect(),
            None => Vec::new(),
        };
        self.inbox = Some(fresh);
        new_mail
    }

    /// Updates the seen Screener senders and returns any newly arrived senders to notify.
    /// The first call seeds the baseline and returns empty.
    fn observe_screener<'a>(&mut self, screener: &'a [PendingSender]) -> Vec<&'a PendingSender> {
        let fresh: HashSet<String> = screener.iter().map(|s| s.email.to_ascii_lowercase()).collect();
        let new_senders = match self.screener.as_ref() {
            Some(old) => screener
                .iter()
                .filter(|s| !old.contains(&s.email.to_ascii_lowercase()))
                .collect(),
            None => Vec::new(),
        };
        self.screener = Some(fresh);
        new_senders
    }
}

/// Everything `html::thread` depends on for the conversation on show; if none of it changed,
/// the WebView keeps its page and scroll position without reloading.
#[derive(PartialEq)]
struct RenderKey {
    thread_id: String,
    starred: bool,
    labels: Vec<Label>,
    message_ids: Vec<String>,
    remote_images: bool,
    tokens: omui::Tokens,
    radius: i32,
    language: String,
}

pub struct Ui {
    id: u64,
    pub window: gtk::ApplicationWindow,
    client: RefCell<Option<Client>>,
    api_url: Option<String>,
    /// True while Secret Service keyring lookup is running asynchronously after `window.present()`.
    keyring_pending: Cell<bool>,
    /// Startup links/actions requested before async keyring loading finished.
    pending_launches: RefCell<Vec<PendingLaunch>>,
    /// Private local SQLite cache (`$XDG_CACHE_HOME/cloudmail/cache.db`, `0600`). On by default; `None` when disabled.
    local_cache: RefCell<Option<Arc<Mutex<LocalCache>>>>,
    backfilled: Cell<bool>,
    pub identities: RefCell<Option<Identities>>,
    nav_views: Vec<View>,
    /// The date of the oldest thread the worker has given the list on show, which the next page is asked from.
    oldest: Cell<Option<i64>>,
    /// Where the next page of Drafts begins, which is not said by a date: drafts may share one.
    drafts_cursor: RefCell<Option<String>>,
    /// What the window could not do in the background, and the line under the subtitle that says so.
    troubles: RefCell<BTreeMap<Trouble, String>>,
    trouble: gtk::Label,
    /// Deletes waiting out their undo toast; the window closing sends them.
    deleting: RefCell<Vec<Rc<Deleting>>>,
    /// How often mail is checked for while the window is active (fallback when `/api/watch` is offline/unsupported).
    poll_seconds: Cell<u32>,
    poll_timer: RefCell<Option<glib::SourceId>>,
    last_poll: Cell<Option<Instant>>,
    /// Real-time `/api/watch` WebSocket push state; suppresses 60s idle polling & focus refreshes while live.
    push_live: Cell<bool>,
    push_stop: RefCell<Option<PushStop>>,
    push_debounce: RefCell<Option<glib::SourceId>>,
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
    /// Recently opened conversations (newest at the back), reused when the list summary's `last_at` and
    /// `message_count` still match.
    thread_cache: RefCell<VecDeque<ThreadDetail>>,
    last_render: RefCell<Option<RenderKey>>,
    last_open_at: Cell<Option<Instant>>,
    open_timer: RefCell<Option<glib::SourceId>>,
    /// The user's labels as last heard, with their counts, and the one whose conversations are on show (View::Label).
    labels: RefCell<Vec<Label>>,
    label: RefCell<Option<Label>>,
    /// The labels' entries in the sidebar, under the boxes: one row a label, in `labels`' order.
    label_nav: gtk::ListBox,
    label_section: gtk::Box,
    /// The thread the user allowed remote images for (L). Tied to one thread, so a press while
    /// another thread is still loading can't unblock that one's trackers.
    images_for: RefCell<Option<(String, HashSet<String>)>>,
    /// The thread an open is in flight for, so a list rebuild keeps that row selected rather
    /// than the one still on screen (which would let e/i/u act on the wrong thread).
    opening: RefCell<Option<String>>,
    /// The draft whose row is selected in Drafts, where selecting a row opens nothing for `opening` or `current` to
    /// name. A rebuild of the list (the refresh as the window comes back, a draft saved or deleted) selects that row
    /// again, so Enter opens the draft that was chosen and not whichever row the rebuild left selected.
    selected_draft: RefCell<Option<String>>,
    list_gen: Cell<u64>,
    /// A full (non-soft) list load is in flight: its rows aren't there yet, so nothing else should
    /// rebuild the list from stale data meanwhile.
    list_loading: Cell<bool>,
    open_gen: Cell<u64>,
    loading_more: Cell<bool>,
    exhausted: Cell<bool>,
    suppress: Cell<bool>,
    seen: RefCell<Seen>,
    nav: gtk::ListBox,
    badges: Vec<gtk::Label>,
    /// The worker's counts as last heard, for the badges and the window's title to be written again from.
    counts: RefCell<crate::api::Counts>,
    wide_only: Vec<gtk::Widget>,
    root: gtk::Box,
    sidebar: gtk::Box,
    people_btn: gtk::Button,
    settings_btn: gtk::Button,
    paned: gtk::Paned,
    compact: Cell<Option<bool>>,
    thread_store: gio::ListStore,
    thread_selection: gtk::SingleSelection,
    list_view: gtk::ListView,
    list_ctx: Rc<RefCell<rows::ListRenderCtx>>,
    row_pool: RowPool,
    screener_list: gtk::ListBox,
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
    reader: gtk::Box,
    reader_stack: gtk::Stack,
    reader_subject: gtk::Label,
    archive_btn: gtk::Button,
    inbox_btn: gtk::Button,
    star_btn: gtk::Button,
    unstar_btn: gtk::Button,
    forward_all_btn: gtk::Button,
    /// Lazily created on first thread open so cold start and idle browsing spawn zero WebKitGTK processes.
    webview: RefCell<Option<webkit6::WebView>>,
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
                let rendered = text();
                if label.label().as_str() != rendered {
                    label.set_label(&rendered);
                }
            }
        });
        Self { label, text }
    }

    /// Writes `text()` into the label, and again whenever the language changes.
    pub fn set(&self, text: impl Fn() -> String + 'static) {
        let text: Rc<dyn Fn() -> String> = Rc::new(text);
        let rendered = text();
        if self.label.label().as_str() != rendered {
            self.label.set_label(&rendered);
        }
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

/// A borderless button showing omui's `icon`; `tooltip`, translated and followed, is also its accessible name.
fn tip_button(icon: &'static str, tooltip: &'static str) -> gtk::Button {
    let button = omui::icon_button(icon, "");
    bind_tooltip_text(button.upcast_ref(), tooltip);
    button
}

/// A line of the reader's menu: `text`, translated and followed.
fn menu_item(text: &'static str) -> gtk::Button {
    let button = gtk::Button::builder().css_classes(["flat"]).build();
    omui::i18n::bind(&button, move |button| {
        button.set_label(&omui::i18n::translate(text));
        if let Some(label) = button.child().and_downcast::<gtk::Label>() {
            label.set_xalign(0.0);
        }
    });
    button
}

/// `omui::confirm` for a question with a name in it (`Remove {}?`), which `confirm` cannot translate from its English:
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
fn sidebar_button(icon: &'static str, wide_only: &mut Vec<gtk::Widget>) -> (gtk::Button, gtk::Label) {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&omui::icon(icon));
    let label = gtk::Label::builder().xalign(0.0).build();
    content.append(&label);
    wide_only.push(label.clone().upcast());
    let b = gtk::Button::builder().child(&content).build();
    b.add_css_class("sidebar-footer");
    (b, label)
}

/// A window over the main one for managing something (People): the window, with a `class` for scripts to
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
    pub fn client(&self) -> Option<Client> {
        self.client.borrow().clone()
    }

    pub fn has_client(&self) -> bool {
        self.client.borrow().is_some()
    }

    fn can_browse(&self) -> bool {
        self.has_client() || self.keyring_pending.get()
    }

    pub fn new(app: &gtk::Application, fast: Result<FastConfig, crate::api::Error>) -> Rc<Self> {
        let (api_url, initial_client, keyring_pending, needs_legacy_migration, poll_seconds, cache_enabled, setup_err) =
            match fast {
                Ok(f) => match f.api_url {
                    Some(url) => {
                        let initial = f.env_token.map(|token| {
                            Client::new(&Config {
                                api_url: url.clone(),
                                api_token: token,
                                poll_seconds: f.poll_seconds,
                                local_cache: f.local_cache,
                            })
                        });
                        let pending = initial.is_none();
                        let migrate = initial.is_some() && f.has_legacy_token;
                        (
                            Some(url),
                            initial,
                            pending,
                            migrate,
                            f.poll_seconds,
                            f.local_cache,
                            None,
                        )
                    }
                    None => (
                        None,
                        None,
                        false,
                        false,
                        f.poll_seconds,
                        f.local_cache,
                        Some(config::unconfigured_error(false)),
                    ),
                },
                Err(e) => (None, None, false, false, config::DEFAULT_POLL_SECONDS, true, Some(e)),
            };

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
        let nav_views = View::NAV.to_vec();
        for (i, view) in nav_views.iter().enumerate() {
            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row_box.append(&omui::icon(view.icon()));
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
        // The labels, each a box of its own; the heading's button renames, recolours and deletes them.
        let label_section = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let label_head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        label_head.add_css_class("label-head");
        let label_title = gtk::Label::builder().xalign(0.0).hexpand(true).build();
        omui::i18n::bind_label(&label_title, "Labels");
        label_title.add_css_class("dim-label");
        label_title.add_css_class("caption");
        label_head.append(&label_title);
        wide_only.push(label_title.upcast());
        let manage_btn = tip_button(name::EDIT, "Manage labels");
        label_head.append(&manage_btn);
        label_section.append(&label_head);
        let label_nav = gtk::ListBox::new();
        label_nav.set_selection_mode(gtk::SelectionMode::Single);
        omui::i18n::bind(&label_nav, |list| {
            list.update_property(&[gtk::accessible::Property::Label(&tr("Labels"))])
        });
        label_section.append(&label_nav);
        label_section.set_visible(false);
        let label_scroll = gtk::ScrolledWindow::builder()
            .child(&label_section)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .vexpand(true)
            // The names' rows want all the width they can get, which the sidebar is not to take from the list.
            .hexpand(false)
            .build();
        sidebar.append(&label_scroll);
        // Shown once the worker says you're its admin.
        let (people_btn, people_label) = sidebar_button(name::USERS, &mut wide_only);
        omui::i18n::bind_label(&people_label, "People");
        omui::i18n::bind_tooltip(&people_btn, "Who else reads their mail on your worker; invite someone");
        people_btn.set_visible(false);
        sidebar.append(&people_btn);
        let (settings_btn, settings_label) = sidebar_button(name::SETTINGS, &mut wide_only);
        omui::i18n::bind_label(&settings_label, "Settings");
        omui::i18n::bind_tooltip(&settings_btn, "Settings");
        settings_btn.set_visible(setup_err.is_none());
        sidebar.append(&settings_btn);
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
        let trouble = gtk::Label::builder().xalign(0.0).wrap(true).build();
        trouble.add_css_class("trouble");
        trouble.set_visible(false);
        middle.append(&trouble);
        let thread_store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let thread_selection = gtk::SingleSelection::builder()
            .model(&thread_store)
            .autoselect(false)
            .can_unselect(true)
            .selected(gtk::INVALID_LIST_POSITION)
            .build();
        let list_ctx = Rc::new(RefCell::new(rows::ListRenderCtx::default()));
        let row_pool: RowPool = Rc::new(RefCell::new(HashMap::new()));
        let factory = gtk::SignalListItemFactory::new();
        {
            let row_pool = row_pool.clone();
            factory.connect_setup(move |_, item| {
                let Some(list_item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let widgets = rows::ThreadRowWidgets::new();
                list_item.set_child(Some(&widgets.body));
                row_pool
                    .borrow_mut()
                    .insert(list_item.as_ptr() as usize, (list_item.downgrade(), widgets));
            });
        }
        {
            let row_pool = row_pool.clone();
            let list_ctx = list_ctx.clone();
            factory.connect_bind(move |_, item| {
                let Some(list_item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let Some(obj) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
                    return;
                };
                let pool = row_pool.borrow();
                if let Some((_, widgets)) = pool.get(&(list_item.as_ptr() as usize)) {
                    let thread = obj.borrow::<ThreadSummary>();
                    widgets.bind(&thread, &list_ctx.borrow());
                }
            });
        }
        {
            let row_pool = row_pool.clone();
            factory.connect_teardown(move |_, item| {
                let Some(list_item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                row_pool.borrow_mut().remove(&(list_item.as_ptr() as usize));
                list_item.set_child(gtk::Widget::NONE);
            });
        }
        let list_view = gtk::ListView::builder()
            .model(&thread_selection)
            .factory(&factory)
            .single_click_activate(true)
            .build();
        list_view.add_css_class("threadlist");

        let screener_list = gtk::ListBox::new();
        screener_list.set_selection_mode(gtk::SelectionMode::Single);
        screener_list.add_css_class("threadlist");
        let screener_scroller = gtk::ScrolledWindow::builder()
            .child(&screener_list)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        screener_scroller.add_css_class("threadlist");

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
            .child(&list_view)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        scroller.add_css_class("threadlist");
        // Separate pages for the virtualized thread list, the Screener's sender cards, and the empty state.
        let list_stack = gtk::Stack::new();
        list_stack.set_vexpand(true);
        list_stack.add_named(&scroller, Some("list"));
        list_stack.add_named(&screener_scroller, Some("screener"));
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
        let reply_btn = tip_button(name::REPLY, "Reply (r)");
        let reply_all_btn = tip_button(name::REPLY_ALL, "Reply all (a)");
        let forward_btn = tip_button(name::MAIL_FORWARD, "Forward (f)");
        let star_btn = tip_button(name::STAR, "Star (s)");
        let unstar_btn = tip_button(name::STARRED, "Unstar (s)");
        let labels_btn = tip_button(name::TAGS, "Labels (l)");
        let archive_btn = tip_button(name::ARCHIVE, "Archive (e)");
        let inbox_btn = tip_button(name::INBOX, "Move to Inbox (i)");
        let delete_btn = tip_button(name::DELETE, "Delete (#)");
        // What is used less is in a menu at the end, so the bar fits the reader at its narrowest.
        let more = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let forward_all_btn = menu_item("Forward the whole conversation (F)");
        let unread_btn = menu_item("Mark unread (u)");
        let images_btn = menu_item("Load remote images (L)");
        for b in [&forward_all_btn, &unread_btn, &images_btn] {
            more.append(b);
        }
        let more_popover = gtk::Popover::builder().child(&more).build();
        more_popover.add_css_class("menu");
        let more_btn = gtk::MenuButton::builder()
            .icon_name(name::MORE)
            .popover(&more_popover)
            .has_frame(false)
            .build();
        omui::i18n::bind_tooltip(&more_btn, "More actions");
        for b in [&forward_all_btn, &unread_btn, &images_btn] {
            b.connect_clicked(clone!(
                #[weak]
                more_popover,
                move |_| more_popover.popdown()
            ));
        }
        for b in [
            &reply_btn,
            &reply_all_btn,
            &forward_btn,
            &star_btn,
            &unstar_btn,
            &labels_btn,
            &archive_btn,
            &inbox_btn,
            &delete_btn,
        ] {
            bar.append(b);
        }
        bar.append(&more_btn);
        reader.append(&bar);
        // WebKitGTK (`webkit6::WebView`) is constructed lazily in `ensure_webview` on the first thread open,
        // avoiding WebKitWebProcess/WebKitNetworkProcess/EGL initialization during cold start and idle browsing.

        let placeholder = Rc::new(omui::EmptyState::new(Some(name::MAIL), "", None));
        let write_placeholder = {
            let placeholder = placeholder.clone();
            move || {
                placeholder.set_title(&tr("Nothing selected"));
                placeholder.set_description(&tr("j / k to move · 1–6 to switch boxes\n? for all keys"));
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
        match &setup_err {
            None => root.append(&paned),
            Some(e) => root.append(&setup_page(e)),
        }
        let shell = omui::Shell::new(&window, &root);
        let keys = omui::Keys::new(&window);
        // A QA script answers the portal's requests itself, with files or a failure (omui's `picker` command).
        let picker: Rc<dyn omui::FilePicker> = Rc::new(omui::PortalFilePicker::new());

        let local_cache = api_url
            .as_deref()
            .filter(|_| cache_enabled)
            .and_then(|url| LocalCache::open(url).ok())
            .map(|c| Arc::new(Mutex::new(c)));
        let id = NEXT_UI_ID.fetch_add(1, Ordering::Relaxed);
        let ui = Rc::new(Self {
            id,
            window,
            client: RefCell::new(initial_client),
            api_url,
            keyring_pending: Cell::new(keyring_pending),
            pending_launches: RefCell::new(Vec::new()),
            local_cache: RefCell::new(local_cache),
            backfilled: Cell::new(false),
            identities: RefCell::new(None),
            nav_views,
            oldest: Cell::new(None),
            drafts_cursor: Default::default(),
            troubles: RefCell::new(BTreeMap::new()),
            trouble,
            deleting: RefCell::new(Vec::new()),
            poll_seconds: Cell::new(poll_seconds),
            poll_timer: RefCell::new(None),
            last_poll: Cell::new(None),
            push_live: Cell::new(false),
            push_stop: RefCell::new(None),
            push_debounce: RefCell::new(None),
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
            thread_cache: RefCell::new(VecDeque::with_capacity(THREAD_CACHE_CAP)),
            last_render: RefCell::new(None),
            last_open_at: Cell::new(None),
            open_timer: RefCell::new(None),
            labels: RefCell::new(Vec::new()),
            label: RefCell::new(None),
            label_nav,
            label_section,
            images_for: RefCell::new(None),
            opening: RefCell::new(None),
            selected_draft: RefCell::new(None),
            list_gen: Cell::new(0),
            list_loading: Cell::new(false),
            open_gen: Cell::new(0),
            loading_more: Cell::new(false),
            exhausted: Cell::new(false),
            suppress: Cell::new(false),
            seen: RefCell::new(Seen::default()),
            nav,
            badges,
            counts: RefCell::new(Default::default()),
            wide_only,
            root,
            sidebar,
            people_btn: people_btn.clone(),
            settings_btn: settings_btn.clone(),
            paned,
            compact: Cell::new(None),
            thread_store,
            thread_selection,
            list_view,
            list_ctx,
            row_pool,
            screener_list,
            scroller,
            empty,
            list_stack,
            title_icon,
            title,
            subtitle,
            shell,
            search,
            reader,
            reader_stack,
            reader_subject,
            archive_btn,
            inbox_btn,
            star_btn,
            unstar_btn,
            forward_all_btn,
            webview: RefCell::new(None),
            keys,
            picker,
        });
        PUSH_TARGETS.with(|m| m.borrow_mut().insert(id, Rc::downgrade(&ui)));
        // GTK4 has no resize signal on windows. The window is given its size in its surface's `layout` signal, which
        // runs only in a frame that lays the window out (a tiling resize among them), so a handler connected after
        // GTK's reads the new width there. A tick callback did this before, and kept the frame clock running, the
        // app waking every frame, for as long as the window was open. The window is realized as it is first shown,
        // after this.
        ui.window.connect_realize(clone!(
            #[weak]
            ui,
            move |window| {
                let Some(surface) = window.surface() else { return };
                surface.connect_layout(clone!(
                    #[weak]
                    ui,
                    #[weak]
                    window,
                    move |_, _, _| ui.apply_width(window.width())
                ));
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
        ui.label_nav.connect_row_selected(clone!(
            #[weak]
            ui,
            move |_, row| {
                if ui.suppress.get() {
                    return;
                }
                let label = row.and_then(|r| ui.labels.borrow().get(r.index() as usize).cloned());
                if let Some(label) = label {
                    ui.show_label(label);
                }
            }
        ));
        manage_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| labels::manage(&ui)
        ));
        ui.thread_selection.connect_selected_notify(clone!(
            #[weak]
            ui,
            move |sel| {
                if ui.suppress.get() || ui.view.get() == View::Screener {
                    return;
                }
                let pos = sel.selected();
                if pos != gtk::INVALID_LIST_POSITION {
                    ui.open_index(pos as usize);
                }
            }
        ));
        // A click on a draft opens it, as Enter does; the keyboard's j and k only move along the list.
        ui.list_view.connect_activate(clone!(
            #[weak]
            ui,
            move |_, pos| {
                if ui.view.get() == View::Drafts {
                    ui.open_draft(pos as usize);
                }
            }
        ));
        ui.screener_list.connect_row_selected(clone!(
            #[weak]
            ui,
            move |_, row| {
                if ui.suppress.get() || ui.view.get() != View::Screener {
                    return;
                }
                if let Some(row) = row {
                    ui.open_index(row.index() as usize);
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
        forward_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| ui.forward(false)
        ));
        ui.forward_all_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| ui.forward(true)
        ));
        for b in [&ui.star_btn, &ui.unstar_btn] {
            b.connect_clicked(clone!(
                #[weak]
                ui,
                move |_| ui.toggle_star()
            ));
        }
        labels_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| labels::pick(&ui)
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

        people_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| people::show(&ui)
        ));
        settings_btn.connect_clicked(clone!(
            #[weak]
            ui,
            move |_| settings::show(&ui)
        ));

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
                PUSH_TARGETS.with(|m| m.borrow_mut().remove(&ui.id));
                ui.stop_push();
                ui.stop_polling();
                if let Some(timer) = ui.open_timer.take() {
                    timer.remove();
                }
                let waiting: Vec<Rc<Deleting>> = ui.deleting.borrow().clone();
                for delete in &waiting {
                    ui.send_delete(delete);
                }
            }
        ));

        if setup_err.is_none() {
            ui.hydrate_sidebar_from_cache();
            ui.view.set(View::Inbox);
            ui.select_nav(View::Inbox);
            ui.set_title(Some(View::Inbox.icon()), || View::Inbox.title());
            ui.subtitle.set_plain("");
            let hydrated = ui.hydrate_view_from_cache(View::Inbox);
            if !hydrated {
                ui.list_loading.set(true);
                ui.empty.set(|| tr("Loading…"));
                ui.list_stack.set_visible_child_name("empty");
            }
            // Fallback polling only runs while the window is active and `/api/watch` push is disconnected/unsupported.
            ui.window.connect_is_active_notify(clone!(
                #[weak]
                ui,
                move |_| ui.sync_polling()
            ));
            if ui.has_client() {
                ui.on_client_ready(hydrated);
                if needs_legacy_migration {
                    std::thread::spawn(|| {
                        let _ = config::load();
                    });
                }
            } else {
                // Load the Secret Service keyring asynchronously after `window.present()` so the cached Inbox
                // appears immediately with zero D-Bus blocking on cold start.
                glib::idle_add_local_once(clone!(
                    #[weak]
                    ui,
                    move || {
                        util::run_api(
                            config::load,
                            clone!(
                                #[weak]
                                ui,
                                move |res| ui.finish_keyring_load(res, hydrated)
                            ),
                        );
                    }
                ));
            }
        } else {
            ui.select_nav(View::Inbox);
        }
        #[cfg(debug_assertions)]
        devscript::start(&ui);
        ui
    }

    fn finish_keyring_load(self: &Rc<Self>, result: Result<Config, crate::api::Error>, hydrated: bool) {
        self.keyring_pending.set(false);
        match result {
            Ok(cfg) => {
                self.poll_seconds.set(cfg.poll_seconds);
                *self.client.borrow_mut() = Some(Client::new(&cfg));
                if cfg.local_cache
                    && self.local_cache.borrow().is_none()
                    && let Ok(cache) = LocalCache::open(&cfg.api_url)
                {
                    *self.local_cache.borrow_mut() = Some(Arc::new(Mutex::new(cache)));
                }
                self.on_client_ready(hydrated);
                let launches: Vec<PendingLaunch> = self.pending_launches.borrow_mut().drain(..).collect();
                for launch in launches {
                    match launch {
                        PendingLaunch::Screener => self.show_screener(),
                        PendingLaunch::Thread(id) => self.show_thread(&id),
                        PendingLaunch::Draft(id) => self.show_draft(&id),
                        PendingLaunch::Mailto(uri) => self.open_mailto(&uri),
                    }
                }
            }
            Err(e) => {
                self.pending_launches.borrow_mut().clear();
                self.settings_btn.set_visible(false);
                self.people_btn.set_visible(false);
                if self.paned.parent().is_some() {
                    self.root.remove(&self.paned);
                }
                self.root.append(&setup_page(&e));
            }
        }
    }

    fn on_client_ready(self: &Rc<Self>, hydrated: bool) {
        self.boot_startup(hydrated);
        if self.view.get() != View::Inbox {
            let soft = self.thread_store.n_items() > 0 || self.screener_list.row_at_index(0).is_some();
            self.load_list(soft);
        }
        if let Some(pending_id) = self.opening.borrow().clone() {
            self.open_thread(&pending_id, false);
        }
        self.start_push();
        self.last_poll.set(Some(Instant::now()));
        self.sync_polling();
        // Once the main window is up, so that the drafts' windows open over it.
        glib::idle_add_local_once(clone!(
            #[weak(rename_to = ui)]
            self,
            move || compose::restore(&ui)
        ));
    }

    /// Single-request startup bootstrap (`GET /api/boot`, falling back cleanly in parallel on older workers).
    fn boot_startup(self: &Rc<Self>, soft: bool) {
        let Some(client) = self.client() else { return };
        let generation = self.list_gen.get() + 1;
        self.list_gen.set(generation);
        util::run_api(
            move || client.boot("inbox", PAGE, false),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<Boot, crate::api::Error>| match result {
                    Ok(boot) => ui.apply_boot(boot, Some(generation)),
                    Err(e) => {
                        if e.kind == cloudmail_api::ErrorKind::Unauthorized {
                            ui.wipe_local_cache();
                            ui.stop_push();
                        }
                        if ui.list_gen.get() != generation {
                            return;
                        }
                        ui.list_loading.set(false);
                        let msg = e.to_string();
                        if soft {
                            ui.set_trouble(Trouble::List, Some(msg));
                        } else {
                            ui.set_trouble(Trouble::List, None);
                            ui.empty
                                .set(move || omui::tr!("Couldn't load mail\n\n{}\n\nPress R to retry", msg));
                            ui.empty.label.add_css_class("error");
                            ui.sync_empty();
                        }
                    }
                }
            ),
        );
    }

    fn apply_boot(self: &Rc<Self>, boot: Boot, startup_gen: Option<u64>) {
        if let Some(me) = &boot.user {
            self.people_btn.set_visible(me.is_admin());
        }
        self.set_trouble(Trouble::Addresses, None);
        *self.identities.borrow_mut() = Some(boot.identities_info());
        if self.view.get() != View::Screener && !self.list_loading.get() && self.sync_list_ctx() {
            self.rebind_visible_rows();
        }

        self.set_trouble(Trouble::Counts, None);
        if let Some(handle) = self.cache_handle()
            && let Ok(mut cache) = handle.lock()
        {
            cache.save_counts(&boot.counts);
            cache.save_labels(&boot.labels);
            cache.save_screener(&boot.screener);
        }
        self.show_counts(&boot.counts, false);
        self.show_labels(boot.labels);

        self.set_trouble(Trouble::NewMail, None);
        self.observe_screener(&boot.screener);

        let mut threads = boot.threads;
        let deleting = self.deleting.borrow();
        threads.retain(|t| !deleting.iter().any(|d| d.id == t.id));
        drop(deleting);
        if let Some(open) = self.current.borrow().as_ref()
            && !open.thread.unread
            && let Some(row) = threads.iter_mut().find(|t| {
                t.id == open.thread.id
                    && t.last_at == open.thread.last_at
                    && t.message_count == open.thread.message_count
            })
        {
            row.unread = false;
        }
        if let Some(handle) = self.cache_handle() {
            let need_backfill = if let Ok(mut cache) = handle.lock() {
                cache.save_view("inbox", &threads, true);
                !self.backfilled.replace(true) && (!cache.has_view("archive") || !cache.has_view("sent"))
            } else {
                false
            };
            if need_backfill {
                self.backfill_cache(handle, &["archive", "sent"]);
            }
        }
        // Drop any cached full conversation whose server metadata advanced so next open fetches fresh messages.
        self.thread_cache.borrow_mut().retain(|cached| {
            threads.iter().find(|t| t.id == cached.thread.id).is_none_or(|fresh| {
                fresh.last_at == cached.thread.last_at && fresh.message_count == cached.thread.message_count
            })
        });
        self.observe_inbox(&threads);

        let view = self.view.get();
        if view == View::Inbox {
            let matches_gen = startup_gen.is_none_or(|g| self.list_gen.get() == g);
            let paginated = startup_gen.is_none() && self.threads.borrow().len() > PAGE as usize;
            if matches_gen && !paginated {
                self.list_loading.set(false);
                self.oldest.set(threads.last().map(|t| t.last_at));
                self.exhausted.set(threads.len() < PAGE as usize);
                *self.threads.borrow_mut() = threads;
                self.set_trouble(Trouble::List, None);
                self.sync_threads_view();
            }
        } else if view == View::Screener && startup_gen.is_none() {
            if boot.screener.iter().any(|s| s.last_thread_id.is_none()) {
                self.load_list(true);
            } else {
                let changed = *self.senders.borrow() != boot.screener;
                *self.screener_threads.borrow_mut() = Vec::new();
                *self.senders.borrow_mut() = boot.screener;
                self.rebuild_screener_rows(changed);
            }
        } else if startup_gen.is_none() && view != View::Search && self.threads.borrow().len() <= PAGE as usize {
            self.load_list(true);
        }
    }

    fn start_push(self: &Rc<Self>) {
        self.stop_push();
        let Some(client) = self.client() else { return };
        let ui_id = self.id;
        let stop = spawn_watcher(client, move |event| {
            glib::MainContext::default().invoke(move || {
                let target = PUSH_TARGETS.with(|m| m.borrow().get(&ui_id).and_then(std::rc::Weak::upgrade));
                if let Some(ui) = target {
                    ui.on_push_event(event);
                }
            });
        });
        *self.push_stop.borrow_mut() = Some(stop);
    }

    fn stop_push(&self) {
        self.push_live.set(false);
        if let Some(timer) = self.push_debounce.take() {
            timer.remove();
        }
        if let Some(stop) = self.push_stop.take() {
            stop.stop();
        }
    }

    fn on_push_event(self: &Rc<Self>, event: PushEvent) {
        match event {
            PushEvent::Connected { reconnected } => {
                self.push_live.set(true);
                self.stop_polling();
                if reconnected {
                    self.sync_from_push();
                }
            }
            PushEvent::Changed => {
                self.push_live.set(true);
                self.stop_polling();
                if self.push_debounce.borrow().is_some() {
                    return;
                }
                let timer = glib::timeout_add_local_once(
                    PUSH_DEBOUNCE,
                    clone!(
                        #[weak(rename_to = ui)]
                        self,
                        move || {
                            ui.push_debounce.borrow_mut().take();
                            ui.sync_from_push();
                        }
                    ),
                );
                *self.push_debounce.borrow_mut() = Some(timer);
            }
            PushEvent::Disconnected | PushEvent::Unsupported => {
                self.push_live.set(false);
                self.sync_polling();
            }
            PushEvent::Unauthorized => {
                self.stop_push();
                self.stop_polling();
                self.wipe_local_cache();
            }
        }
    }

    /// Reconciles the local `0600` SQLite cache, active view, badges, and desktop notifications on a `/api/watch` event.
    fn sync_from_push(self: &Rc<Self>) {
        let Some(client) = self.client() else { return };
        self.last_poll.set(Some(Instant::now()));
        util::run_api(
            move || client.boot("inbox", PAGE, false),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<Boot, crate::api::Error>| match result {
                    Ok(boot) => ui.apply_boot(boot, None),
                    Err(e) => {
                        if e.kind == cloudmail_api::ErrorKind::Unauthorized {
                            ui.stop_push();
                            ui.stop_polling();
                            ui.wipe_local_cache();
                        }
                        ui.set_trouble(Trouble::NewMail, Some(e.to_string()));
                    }
                }
            ),
        );
    }

    /// The single keys, which act unless a text field has the keyboard (where they are characters) or a dialog is
    /// open. A bare letter is that key alone and `<Shift>` names its upper case, which here is a different action.
    fn add_keys(self: &Rc<Self>) {
        let on = |key: &str, action: fn(&Rc<Ui>)| {
            let ui = Rc::downgrade(self);
            self.keys.on(key, move || {
                if let Some(ui) = ui.upgrade().filter(|ui| ui.can_browse()) {
                    action(&ui);
                }
            });
        };
        on("j", |ui| ui.move_selection(1));
        on("k", |ui| ui.move_selection(-1));
        on("o", |ui| {
            if ui.current.borrow().is_some()
                && let Some(wv) = ui.webview.borrow().as_ref()
            {
                wv.grab_focus();
            }
        });
        on("e", |ui| ui.move_current("archive"));
        on("#", |ui| ui.delete_current());
        on("i", |ui| ui.move_current("inbox"));
        on("u", |ui| ui.toggle_unread());
        on("r", |ui| ui.reply(false));
        on("a", |ui| ui.reply(true));
        on("f", |ui| ui.forward(false));
        on("<Shift>f", |ui| ui.forward(true));
        on("s", |ui| ui.toggle_star());
        on("l", labels::pick);
        on("c", |ui| compose::open(ui, Draft::default()));
        on("/", |ui| {
            ui.search.grab_focus();
        });
        on("y", |ui| ui.decide_selected("approved"));
        on("n", |ui| ui.decide_selected("blocked"));
        on("<Shift>r", |ui| {
            // Everything the trouble line can report on is asked again, so that a line saying the window could not
            // check for mail goes as soon as it can, rather than at the next tick of the poll.
            ui.thread_cache.borrow_mut().clear();
            ui.load_list(false);
            ui.last_poll.set(Some(Instant::now()));
            let view = ui.view.get();
            ui.check_new(view != View::Inbox, view != View::Screener);
            if ui.identities.borrow().is_none() {
                ui.load_identities();
            }
            ui.shell.toast(&tr("Refreshed"));
        });
        on("<Shift>l", |ui| ui.load_images());
        for digit in 1..=9u8 {
            let ui = Rc::downgrade(self);
            self.keys.on(&digit.to_string(), move || {
                if let Some(ui) = ui.upgrade().filter(|ui| ui.can_browse())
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
        let counts = self.counts.borrow().clone();
        self.show_counts(&counts, true);
        // The rows carry dates and "(no subject)"; a load under way builds them itself.
        if self.can_browse() && !self.list_loading.get() {
            if self.view.get() == View::Screener {
                self.rebuild_screener_rows(true);
            } else {
                self.list_ctx.borrow_mut().lang_gen += 1;
                self.rebind_visible_rows();
            }
        }
        self.render_current();
    }

    pub fn present(&self) {
        self.window.present();
    }

    /// Opens a `mailto:` composer, queuing until async keyring startup completes if needed.
    pub fn open_mailto(self: &Rc<Self>, uri: &str) {
        if self.has_client() {
            compose::open(self, util::parse_mailto(uri));
        } else if self.keyring_pending.get() {
            self.pending_launches
                .borrow_mut()
                .push(PendingLaunch::Mailto(uri.to_string()));
        }
    }

    /// Shows the Screener, as a click on it in the sidebar does: for `cloudmail open cloudmail:screener`. Without a
    /// worker there is none to show, and the window stays as it is.
    pub fn show_screener(self: &Rc<Self>) {
        if self.has_client() {
            self.set_view(View::Screener);
        } else if self.keyring_pending.get() {
            self.pending_launches.borrow_mut().push(PendingLaunch::Screener);
        }
    }

    /// Shows one thread by its ID, as a click on its row does: for `cloudmail open <thread id>`, which a card under
    /// one of Ghost's answers runs. The list stays where it is when the thread is in it, and is the Inbox otherwise;
    /// the thread's row is the selected one wherever the list has it.
    pub fn show_thread(self: &Rc<Self>, id: &str) {
        if !self.has_client() {
            if self.keyring_pending.get() {
                self.pending_launches
                    .borrow_mut()
                    .push(PendingLaunch::Thread(id.to_string()));
                self.open_thread(id, false);
            }
            return;
        }
        let view = self.view.get();
        let listed = !matches!(view, View::Screener | View::Drafts) && self.threads.borrow().iter().any(|t| t.id == id);
        if !listed && view != View::Inbox {
            self.set_view(View::Inbox);
        }
        self.open_thread(id, false);
        // The row follows what is opening, here or when the list arrives.
        if !self.list_loading.get() && self.view.get() != View::Screener {
            let had_focus = self.list_view.focus_child().is_some() || self.list_view.has_focus();
            let target = self
                .threads
                .borrow()
                .iter()
                .position(|t| t.id == id)
                .map_or(gtk::INVALID_LIST_POSITION, |i| i as u32);
            self.select_thread_pos(target, had_focus);
        }
    }

    /// Opens one draft by its ID in a compose window, as Enter on its row in Drafts does: for
    /// `cloudmail open <draft id>`.
    pub fn show_draft(self: &Rc<Self>, id: &str) {
        if !self.has_client() {
            if self.keyring_pending.get() {
                self.pending_launches
                    .borrow_mut()
                    .push(PendingLaunch::Draft(id.to_string()));
            }
            return;
        }
        self.open_draft_id(id.to_string());
    }

    /// Whether the window is still there. Closed, it is gone for good, though the app may live a little longer for
    /// work that is under way.
    pub fn is_open(&self) -> bool {
        self.window.application().is_some()
    }

    /// Says in the window that something done in the background failed, or with `None` that it works again.
    fn set_trouble(&self, trouble: Trouble, error: Option<String>) {
        let changed = {
            let mut troubles = self.troubles.borrow_mut();
            match error {
                Some(error) => troubles.insert(trouble, error.clone()).as_deref() != Some(error.as_str()),
                None => troubles.remove(&trouble).is_some(),
            }
        };
        if changed {
            self.set_trouble_text();
        }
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
        self.show_label_names(compact);
        self.paned.set_position(if compact { 280 } else { 430 });
    }

    /// Lazily constructs and attaches the `webkit6::WebView` on first thread open.
    fn ensure_webview(self: &Rc<Self>) -> webkit6::WebView {
        if let Some(wv) = self.webview.borrow().as_ref() {
            return wv.clone();
        }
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
        webview.connect_decide_policy(clone!(
            #[weak(rename_to = ui)]
            self,
            #[upgrade_or]
            false,
            move |_, decision, kind| ui.decide_policy(decision, kind)
        ));
        if let Ok(rgba) = gdk::RGBA::parse(tokens().background) {
            webview.set_background_color(&rgba);
        }
        #[cfg(feature = "qa")]
        webview.update_property(&[gtk::accessible::Property::Label("message-webview")]);
        self.reader.append(&webview);
        *self.webview.borrow_mut() = Some(webview.clone());
        webview
    }

    fn apply_webview_background(&self) {
        if let Some(wv) = self.webview.borrow().as_ref()
            && let Ok(rgba) = gdk::RGBA::parse(tokens().background)
        {
            wv.set_background_color(&rgba);
        }
    }

    // ---- views & lists ---------------------------------------------------

    fn set_title(&self, icon: Option<&'static str>, title: impl Fn() -> String + 'static) {
        omui::clear(&self.title_icon);
        if let Some(icon) = icon {
            self.title_icon.append(&omui::icon(icon));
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
        let label_row = (view == View::Label)
            .then(|| {
                let label = self.label.borrow();
                let id = &label.as_ref()?.id;
                self.labels.borrow().iter().position(|l| &l.id == id)
            })
            .flatten()
            .and_then(|i| self.label_nav.row_at_index(i as i32));
        match label_row {
            Some(row) => self.label_nav.select_row(Some(&row)),
            None => self.label_nav.unselect_all(),
        }
        self.suppress.set(false);
    }

    /// Shows the conversations with one label, as a click on it in the sidebar does.
    fn show_label(self: &Rc<Self>, label: Label) {
        *self.label.borrow_mut() = Some(label);
        self.set_view(View::Label);
    }

    fn set_view(self: &Rc<Self>, view: View) {
        self.view.set(view);
        self.select_nav(view);
        if view != View::Search && !self.search.text().is_empty() {
            self.search.set_text("");
        }
        match self.label.borrow().as_ref().filter(|_| view == View::Label) {
            // The label's own name, which is not the app's to translate.
            Some(label) => {
                let name = label.name.clone();
                self.set_title(Some(view.icon()), move || name.clone());
            }
            None => self.set_title(Some(view.icon()), move || view.title()),
        }
        self.subtitle.set_plain("");
        self.clear_reader();
        self.selected_draft.take();
        // When the local cache already has this box, render immediately and soft-refresh in the background.
        let hydrated = self.hydrate_view_from_cache(view);
        self.load_list(hydrated);
    }

    pub(super) fn cache_enabled(&self) -> bool {
        self.local_cache.borrow().is_some()
    }

    fn cache_handle(&self) -> Option<Arc<Mutex<LocalCache>>> {
        self.local_cache.borrow().clone()
    }

    fn view_cache_key(&self, view: View) -> Option<String> {
        match view {
            View::Inbox => Some("inbox".into()),
            View::Archive => Some("archive".into()),
            View::Sent => Some("sent".into()),
            View::Starred => Some("starred".into()),
            View::Label => self.label.borrow().as_ref().map(|l| format!("label:{}", l.id)),
            View::Screener | View::Drafts | View::Search => None,
        }
    }

    fn hydrate_sidebar_from_cache(self: &Rc<Self>) {
        let Some(handle) = self.cache_handle() else { return };
        let Ok(cache) = handle.lock() else { return };
        if let Some(counts) = cache.load_counts() {
            self.show_counts(&counts, false);
        }
        if let Some(labels) = cache.load_labels() {
            drop(cache);
            self.show_labels(labels);
        }
    }

    fn hydrate_view_from_cache(self: &Rc<Self>, view: View) -> bool {
        let Some(handle) = self.cache_handle() else {
            return false;
        };
        let Ok(cache) = handle.lock() else { return false };
        if view == View::Screener {
            let Some(senders) = cache.load_screener() else {
                return false;
            };
            drop(cache);
            *self.screener_threads.borrow_mut() = Vec::new();
            *self.senders.borrow_mut() = senders;
            self.rebuild_screener_rows(true);
            return true;
        }
        let Some(key) = self.view_cache_key(view) else {
            return false;
        };
        let Some(mut threads) = cache.load_view(&key) else {
            return false;
        };
        drop(cache);
        let deleting = self.deleting.borrow();
        threads.retain(|t| !deleting.iter().any(|d| d.id == t.id));
        drop(deleting);
        self.oldest.set(threads.last().map(|t| t.last_at));
        self.exhausted.set(threads.len() < PAGE as usize);
        *self.threads.borrow_mut() = threads;
        self.sync_threads_view();
        true
    }

    /// Drops any open handle and removes the on-disk local cache immediately (called on opt-out or 401 sign-out).
    fn wipe_local_cache(&self) {
        if let Some(arc) = self.local_cache.borrow_mut().take() {
            if let Ok(mut cache) = arc.lock() {
                cache.mark_wiped();
            }
            if let Ok(mutex) = Arc::try_unwrap(arc)
                && let Ok(cache) = mutex.into_inner()
            {
                cache.wipe();
            }
        } else {
            let _ = config::wipe_local_cache();
        }
    }

    pub(super) fn set_cache_enabled(self: &Rc<Self>, enabled: bool) -> Result<(), String> {
        config::set_local_cache(enabled).map_err(|e| e.to_string())?;
        if !enabled {
            self.wipe_local_cache();
            self.shell.toast(&tr("Local cache deleted"));
            return Ok(());
        }
        let Some(api_url) = self.api_url.as_deref() else {
            return Err("not configured".into());
        };
        let mut cache = LocalCache::open(api_url)?;
        cache.save_counts(&self.counts.borrow());
        let labels = self.labels.borrow().clone();
        if !labels.is_empty() {
            cache.save_labels(&labels);
        }
        let view = self.view.get();
        if view == View::Screener {
            cache.save_screener(&self.senders.borrow());
        } else if let Some(key) = self.view_cache_key(view) {
            cache.save_view(&key, &self.threads.borrow(), true);
        }
        if let Some(open) = self.current.borrow().as_ref() {
            cache.save_thread_detail(open);
        }
        let handle = Arc::new(Mutex::new(cache));
        *self.local_cache.borrow_mut() = Some(handle.clone());
        self.backfilled.set(true);
        self.shell.toast(&tr("Local cache enabled"));
        self.backfill_cache(handle, &["inbox", "archive", "sent"]);
        Ok(())
    }

    /// Warms the local cache with recent box headers in the background so local `~` Recall search covers the mailbox.
    fn backfill_cache(&self, handle: Arc<Mutex<LocalCache>>, folders: &'static [&'static str]) {
        let Some(client) = self.client() else { return };
        std::thread::spawn(move || {
            const BACKFILL_PAGE: u32 = 100;
            const BACKFILL_PAGES: usize = 2;
            for &folder in folders {
                let mut before = None;
                for page in 0..BACKFILL_PAGES {
                    if handle.lock().is_ok_and(|c| c.is_wiped()) {
                        return;
                    }
                    let Ok(batch) = client.threads(folder, None, before, BACKFILL_PAGE) else {
                        break;
                    };
                    let done = batch.len() < BACKFILL_PAGE as usize;
                    before = batch.last().map(|t| t.last_at);
                    if let Ok(mut c) = handle.lock() {
                        if c.is_wiped() {
                            return;
                        }
                        c.save_view(folder, &batch, page == 0);
                    }
                    if done {
                        break;
                    }
                }
            }
        });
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
        let loaded = self.semantic_base.borrow().clone();
        let cache = self.cache_handle();
        let using_cache = cache.is_some();
        let generation = self.list_gen.get() + 1;
        self.list_gen.set(generation);
        self.view.set(View::Search);
        self.select_nav(View::Search);
        self.clear_reader();
        self.exhausted.set(true);
        self.list_loading.set(false);
        self.set_title(None, || tr("Semantic search"));
        if using_cache {
            self.subtitle.set(|| tr("Searching cached conversations…"));
        } else {
            self.subtitle.set(|| tr("Searching locally loaded conversations…"));
        }
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let worded = query.clone();
            let outcome = gio::spawn_blocking(move || {
                let candidates = match cache.and_then(|c| c.lock().ok().map(|g| g.recall_candidates(&loaded, 2000))) {
                    Some(all) if !all.is_empty() => all,
                    _ => loaded,
                };
                let records: Vec<_> = candidates
                    .iter()
                    .map(|thread| {
                        let text: String = format!("{} {}", thread.sender_str().unwrap_or_default(), thread.snippet)
                            .chars()
                            .take(4000)
                            .collect();
                        serde_json::json!({"id": thread.id, "title": thread.subject, "text": text})
                    })
                    .collect();
                let ranked = crate::recall_client::rank("cloudmail", &worded, &records, records.len());
                (ranked, candidates)
            })
            .await
            .ok();
            let Some(ui) = ui.upgrade() else { return };
            if ui.list_gen.get() != generation {
                return;
            }
            match outcome {
                Some((Some(ids), candidates)) => {
                    let mut by_id: HashMap<String, ThreadSummary> =
                        candidates.into_iter().map(|t| (t.id.clone(), t)).collect();
                    *ui.threads.borrow_mut() = ids.iter().filter_map(|id| by_id.remove(id)).collect();
                    ui.sync_threads_view();
                    if using_cache {
                        ui.subtitle.set(|| tr("Semantic matches in cached mail · local Recall"));
                    } else {
                        ui.subtitle.set(|| tr("Semantic matches in loaded mail · local Recall"));
                    }
                }
                _ => {
                    ui.start_search(query);
                    ui.shell
                        .toast(&tr("Recall unavailable or warming up; using mail’s text search"));
                }
            }
        });
    }

    fn exit_search(self: &Rc<Self>) {
        if !self.search.text().is_empty() {
            self.search.set_text("");
        }
        if self.view.get() == View::Search {
            self.set_view(self.before_search.get());
        }
        self.list_focus();
    }

    fn focus_thread_row(&self, pos: u32) {
        if pos != gtk::INVALID_LIST_POSITION && pos < self.thread_store.n_items() {
            self.list_view.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);
            if !self.list_view.has_focus() && self.list_view.focus_child().is_none() {
                self.list_view.grab_focus();
            }
        }
    }

    fn list_focus(&self) {
        if self.view.get() == View::Screener {
            match self.screener_list.selected_row() {
                Some(row) => row.grab_focus(),
                None => self.screener_list.grab_focus(),
            };
        } else {
            let pos = self.thread_selection.selected();
            if pos != gtk::INVALID_LIST_POSITION && pos < self.thread_store.n_items() {
                self.focus_thread_row(pos);
            } else {
                self.list_view.grab_focus();
            }
        }
    }

    fn load_list(self: &Rc<Self>, soft: bool) {
        self.semantic_base.borrow_mut().clear();
        if !self.can_browse() {
            return;
        }
        let view = self.view.get();
        let client = self.client();
        if !soft {
            self.empty.set(|| tr("Loading…"));
            self.list_stack.set_visible_child_name("empty");
            self.suppress.set(true);
            if view == View::Screener {
                self.screener_list.remove_all();
            } else {
                self.thread_store.remove_all();
            }
            self.suppress.set(false);
        }
        let Some(client) = client else {
            self.list_loading.set(!soft);
            return;
        };
        let generation = self.list_gen.get() + 1;
        self.list_gen.set(generation);
        self.exhausted.set(false);
        self.drafts_cursor.take();
        self.loading_more.set(false);
        self.list_loading.set(!soft);
        let query = self.query.borrow().clone();
        let refined = self.refined(None);
        let cache_key = self.view_cache_key(view);
        // Read again, Drafts keeps the pages on show, and with them the row chosen on one.
        let drafts = if soft {
            PAGE.max(self.threads.borrow().len() as u32)
        } else {
            PAGE
        };
        util::run_api(
            move || -> Result<Loaded, crate::api::Error> {
                if let Some(refined) = refined {
                    return client.search_threads(&refined).map(Loaded::from);
                }
                match view {
                    View::Screener => {
                        let senders = client.screener()?;
                        // Current workers include `last_thread_id` on every pending sender; only older workers need the thread list.
                        let threads = if senders.iter().any(|s| s.last_thread_id.is_none()) {
                            client.threads("screener", None, None, PAGE)?
                        } else {
                            Vec::new()
                        };
                        Ok(Loaded {
                            threads,
                            senders,
                            ..Default::default()
                        })
                    }
                    View::Search => client.threads("inbox", Some(&query), None, PAGE).map(Loaded::from),
                    View::Drafts => match drafts_page(&client, None, drafts) {
                        // A worker from before drafts keeps none: the list is empty, under a line that says how
                        // to update it.
                        Err(e) if e.kind == cloudmail_api::ErrorKind::WorkerOutdated => Ok(Loaded {
                            outdated: Some(e.to_string()),
                            ..Default::default()
                        }),
                        loaded => loaded,
                    },
                    _ => client.threads(view.folder(), None, None, PAGE).map(Loaded::from),
                }
            },
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<Loaded, crate::api::Error>| {
                    if ui.list_gen.get() != generation {
                        return;
                    }
                    match result {
                        Ok(Loaded {
                            mut threads,
                            senders,
                            drafts_cursor,
                            outdated,
                        }) => {
                            ui.list_loading.set(false);
                            ui.oldest.set(threads.last().map(|t| t.last_at));
                            if view == View::Screener {
                                if let Some(handle) = ui.cache_handle()
                                    && let Ok(mut cache) = handle.lock()
                                {
                                    cache.save_screener(&senders);
                                }
                                ui.observe_screener(&senders);
                                let senders_changed = !soft || *ui.senders.borrow() != senders;
                                *ui.screener_threads.borrow_mut() = threads;
                                *ui.senders.borrow_mut() = senders;
                                ui.set_trouble(Trouble::List, outdated);
                                ui.rebuild_screener_rows(senders_changed);
                            } else {
                                ui.set_next_page(view, threads.len(), drafts_cursor);
                                // A refresh while a delete waits out its undo still has the conversation; it stays
                                // out of the list.
                                let deleting = ui.deleting.borrow();
                                threads.retain(|t| !deleting.iter().any(|d| d.id == t.id));
                                // A conversation opened and marked read while the list was in flight stays read
                                // unless newer mail arrived in it.
                                if let Some(open) = ui.current.borrow().as_ref()
                                    && !open.thread.unread
                                    && let Some(row) = threads.iter_mut().find(|t| {
                                        t.id == open.thread.id
                                            && t.last_at == open.thread.last_at
                                            && t.message_count == open.thread.message_count
                                    })
                                {
                                    row.unread = false;
                                }
                                if let Some(key) = &cache_key
                                    && let Some(handle) = ui.cache_handle()
                                {
                                    let need_backfill = if let Ok(mut cache) = handle.lock() {
                                        cache.save_view(key, &threads, true);
                                        view == View::Inbox
                                            && !ui.backfilled.replace(true)
                                            && (!cache.has_view("archive") || !cache.has_view("sent"))
                                    } else {
                                        false
                                    };
                                    if need_backfill {
                                        ui.backfill_cache(handle, &["archive", "sent"]);
                                    }
                                }
                                if view == View::Inbox {
                                    ui.observe_inbox(&threads);
                                }
                                *ui.threads.borrow_mut() = threads;
                                ui.set_trouble(Trouble::List, outdated);
                                ui.sync_threads_view();
                            }
                        }
                        Err(e) => {
                            if e.kind == cloudmail_api::ErrorKind::Unauthorized {
                                ui.stop_push();
                                ui.stop_polling();
                                ui.wipe_local_cache();
                            }
                            let msg = e.to_string();
                            ui.list_loading.set(false);
                            if soft {
                                // The rows on show stay, with a line over them saying they may be stale.
                                ui.set_trouble(Trouble::List, Some(msg));
                            } else {
                                // The page that takes the list's place says it; once is enough.
                                ui.set_trouble(Trouble::List, None);
                                ui.empty
                                    .set(move || omui::tr!("Couldn't load mail\n\n{}\n\nPress R to retry", msg));
                                ui.empty.label.add_css_class("error");
                                ui.sync_empty();
                            }
                        }
                    }
                }
            ),
        );
    }

    /// Whether the list on show goes on after the page just loaded: Drafts says where, another list by a full page.
    fn set_next_page(&self, view: View, loaded: usize, drafts_cursor: Option<String>) {
        self.exhausted.set(match view {
            View::Drafts => drafts_cursor.is_none(),
            _ => loaded < PAGE as usize,
        });
        *self.drafts_cursor.borrow_mut() = drafts_cursor;
    }

    fn load_more(self: &Rc<Self>) {
        let view = self.view.get();
        if view == View::Screener || self.exhausted.get() || self.loading_more.get() {
            return;
        }
        let Some(client) = self.client() else { return };
        let Some(before) = self.oldest.get() else { return };
        let cursor = self.drafts_cursor.borrow().clone();
        if view == View::Drafts && cursor.is_none() {
            return;
        }
        self.loading_more.set(true);
        let generation = self.list_gen.get();
        let query = self.query.borrow().clone();
        let refined = self.refined(Some(before));
        let cache_key = self.view_cache_key(view);
        util::run(
            move || {
                if view == View::Drafts {
                    return drafts_page(&client, cursor.as_deref(), PAGE);
                }
                if let Some(refined) = refined {
                    return client.search_threads(&refined).map(Loaded::from);
                }
                let q = (view == View::Search).then_some(query.as_str());
                client.threads(view.folder(), q, Some(before), PAGE).map(Loaded::from)
            },
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<Loaded, String>| {
                    ui.loading_more.set(false);
                    if ui.list_gen.get() != generation {
                        return;
                    }
                    match result {
                        Ok(Loaded {
                            threads: more,
                            drafts_cursor,
                            ..
                        }) => {
                            ui.set_next_page(view, more.len(), drafts_cursor);
                            if let Some(last) = more.last() {
                                ui.oldest.set(Some(last.last_at));
                            }
                            let mut threads = ui.threads.borrow_mut();
                            let known: HashSet<&str> = threads.iter().map(|t| t.id.as_str()).collect();
                            let mut added: Vec<ThreadSummary> =
                                more.into_iter().filter(|t| !known.contains(t.id.as_str())).collect();
                            drop(known);
                            if !added.is_empty() {
                                if let Some(key) = &cache_key
                                    && let Some(handle) = ui.cache_handle()
                                    && let Ok(mut cache) = handle.lock()
                                {
                                    cache.save_view(key, &added, false);
                                }
                                let objs: Vec<glib::BoxedAnyObject> =
                                    added.iter().cloned().map(glib::BoxedAnyObject::new).collect();
                                let pos = ui.thread_store.n_items();
                                threads.append(&mut added);
                                drop(threads);
                                ui.thread_store.splice(pos, 0, &objs);
                            } else {
                                drop(threads);
                            }
                            ui.update_subtitle();
                        }
                        Err(e) => ui.shell.toast(&e),
                    }
                }
            ),
        );
    }

    fn sync_list_ctx(&self) -> bool {
        let view = self.view.get();
        let drafts = view == View::Drafts;
        // Mail you wrote is headed by whom it is to; the address it is from is no news.
        let sent_view = view == View::Sent || drafts;
        let default_email = self.default_email();
        let mut ctx = self.list_ctx.borrow_mut();
        let changed = ctx.drafts != drafts || ctx.sent_view != sent_view || ctx.default_email != default_email;
        ctx.drafts = drafts;
        ctx.sent_view = sent_view;
        ctx.default_email = default_email;
        changed
    }

    fn rebind_visible_rows(&self) {
        let ctx = self.list_ctx.borrow();
        let pool = self.row_pool.borrow();
        for (item_ref, widgets) in pool.values() {
            let Some(list_item) = item_ref.upgrade() else { continue };
            let Some(obj) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
                continue;
            };
            let thread = obj.borrow::<ThreadSummary>();
            widgets.bind(&thread, &ctx);
        }
    }

    fn rebind_row_at(&self, idx: usize) {
        let pos = idx as u32;
        let ctx = self.list_ctx.borrow();
        let pool = self.row_pool.borrow();
        for (item_ref, widgets) in pool.values() {
            let Some(list_item) = item_ref.upgrade() else { continue };
            if list_item.position() == pos {
                if let Some(obj) = list_item.item().and_downcast::<glib::BoxedAnyObject>() {
                    let thread = obj.borrow::<ThreadSummary>();
                    widgets.bind(&thread, &ctx);
                }
                break;
            }
        }
    }

    /// Updates `thread_store` in place against `new_threads`: mutates changed rows in place (avoiding
    /// `GtkSingleSelection` deselection), prepends newly arrived top items without shifting the rest, and splices
    /// only the differing middle slice.
    fn sync_thread_store(&self, new_threads: &[ThreadSummary]) {
        sync_store(&self.thread_store, new_threads, |idx| self.rebind_row_at(idx));
    }

    fn keep_id(&self) -> Option<String> {
        self.opening
            .borrow()
            .clone()
            .or_else(|| self.current.borrow().as_ref().map(|d| d.thread.id.clone()))
            .or_else(|| {
                (self.view.get() == View::Drafts)
                    .then(|| self.selected_draft.borrow().clone())
                    .flatten()
            })
    }

    fn select_thread_pos(&self, target: u32, focus: bool) {
        self.suppress.set(true);
        if self.thread_selection.selected() != target {
            self.thread_selection.set_selected(target);
        }
        self.suppress.set(false);
        if focus {
            self.focus_thread_row(target);
        }
    }

    fn set_empty_message(&self) {
        let text: fn() -> String = match self.view.get() {
            View::Screener => || tr("The Screener is empty.\n\nNew senders show up here first."),
            View::Inbox => || tr("Inbox zero.\n\nNothing needs you right now.\nPress c or Compose to write."),
            View::Search => || tr("No matches."),
            View::Starred => || tr("Nothing starred.\n\nPress s to star the conversation you are reading."),
            View::Label => || tr("Nothing has this label.\n\nPress l to label the conversation you are reading."),
            View::Drafts => || {
                tr(
                    "No drafts.\n\nA message you save instead of sending waits here.\nEnter opens one to change or send it.",
                )
            },
            _ => || tr("Nothing here."),
        };
        self.empty.set(text);
    }

    fn sync_threads_view(&self) {
        if !self.can_browse() {
            return;
        }
        let keep = self.keep_id();
        let had_focus = self.list_view.focus_child().is_some() || self.list_view.has_focus();
        self.empty.label.remove_css_class("error");
        let ctx_changed = self.sync_list_ctx();
        self.suppress.set(true);
        let target = {
            let threads = self.threads.borrow();
            self.sync_thread_store(&threads);
            keep.as_deref()
                .and_then(|id| threads.iter().position(|t| t.id == id))
                .map_or(gtk::INVALID_LIST_POSITION, |i| i as u32)
        };
        if ctx_changed {
            self.rebind_visible_rows();
        }
        if self.thread_selection.selected() != target {
            self.thread_selection.set_selected(target);
        }
        self.suppress.set(false);
        self.set_empty_message();
        self.update_subtitle();
        if had_focus {
            self.focus_thread_row(target);
        }
    }

    fn rebuild_screener_rows(self: &Rc<Self>, force: bool) {
        if !self.can_browse() {
            return;
        }
        self.empty.label.remove_css_class("error");
        self.set_empty_message();
        if !force {
            self.update_subtitle();
            return;
        }
        let keep = self.keep_id();
        let had_focus = self.screener_list.focus_child().is_some();
        self.suppress.set(true);
        self.screener_list.remove_all();
        let mut select = None;
        let screener_threads = self.screener_threads.borrow();
        let mut latest_by_sender: HashMap<String, &ThreadSummary> = HashMap::new();
        for t in screener_threads.iter() {
            if let Some(from) = &t.from {
                let key = from.email.to_ascii_lowercase();
                latest_by_sender
                    .entry(key)
                    .and_modify(|cur| {
                        if t.last_at > cur.last_at {
                            *cur = t;
                        }
                    })
                    .or_insert(t);
            }
        }
        for (i, s) in self.senders.borrow().iter().enumerate() {
            let r = rows::sender_row(s);
            let key = s.email.clone();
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
            self.screener_list.append(&r.row);
            if keep.is_some() {
                let latest_id = s
                    .last_thread_id
                    .as_ref()
                    .or_else(|| latest_by_sender.get(&s.email.to_ascii_lowercase()).map(|t| &t.id));
                if latest_id == keep.as_ref() {
                    select = Some(i);
                }
            }
        }
        if let Some(row) = select.and_then(|i| self.screener_list.row_at_index(i as i32)) {
            self.screener_list.select_row(Some(&row));
            if had_focus {
                row.grab_focus();
            }
        }
        self.suppress.set(false);
        self.update_subtitle();
    }

    fn sync_empty(&self) {
        let page = if self.view.get() == View::Screener {
            if self.screener_list.row_at_index(0).is_some() {
                "screener"
            } else {
                "empty"
            }
        } else if self.thread_store.n_items() > 0 {
            "list"
        } else {
            "empty"
        };
        if self.list_stack.visible_child_name().as_deref() != Some(page) {
            self.list_stack.set_visible_child_name(page);
        }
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
        if let Some(timer) = self.open_timer.take() {
            timer.remove();
        }
        self.open_gen.set(self.open_gen.get() + 1);
        *self.opening.borrow_mut() = None;
        *self.current.borrow_mut() = None;
        *self.last_render.borrow_mut() = None;
        if self.reader_stack.visible_child_name().as_deref() != Some("empty") {
            self.reader_stack.set_visible_child_name("empty");
        }
    }

    fn cache_put(&self, detail: ThreadDetail) {
        let mut cache = self.thread_cache.borrow_mut();
        if let Some(pos) = cache.iter().position(|d| d.thread.id == detail.thread.id) {
            cache.remove(pos);
        }
        if cache.len() >= THREAD_CACHE_CAP {
            cache.pop_front();
        }
        cache.push_back(detail);
    }

    /// Returns a cached conversation if the active list still has its summary with the same `last_at` and
    /// `message_count`, refreshing the cached summary metadata from the list so soft-refresh edits stay current.
    fn cache_get(&self, id: &str) -> Option<ThreadDetail> {
        let summary = if self.view.get() == View::Screener {
            self.screener_threads.borrow().iter().find(|t| t.id == id).cloned()
        } else {
            self.threads.borrow().iter().find(|t| t.id == id).cloned()
        }?;
        let mut cache = self.thread_cache.borrow_mut();
        let pos = cache.iter().position(|d| d.thread.id == id)?;
        let fresh = {
            let cached = &cache[pos];
            cached.thread.last_at == summary.last_at && cached.thread.message_count == summary.message_count
        };
        if !fresh {
            cache.remove(pos);
            return None;
        }
        let mut detail = cache.remove(pos)?;
        detail.thread = summary;
        cache.push_back(detail.clone());
        Some(detail)
    }

    fn cache_update_summary(&self, id: &str, change: impl Fn(&mut ThreadSummary)) {
        let mut cache = self.thread_cache.borrow_mut();
        if let Some(d) = cache.iter_mut().find(|d| d.thread.id == id) {
            change(&mut d.thread);
        }
    }

    fn cache_remove(&self, id: &str) {
        self.thread_cache.borrow_mut().retain(|d| d.thread.id != id);
        if let Some(handle) = self.cache_handle()
            && let Ok(mut cache) = handle.lock()
        {
            cache.delete_thread_detail(id);
        }
    }

    fn open_index(self: &Rc<Self>, idx: usize) {
        // A draft is opened to be written on (Enter or a click: `open_draft`), not read here.
        if self.view.get() == View::Drafts {
            self.clear_reader();
            *self.selected_draft.borrow_mut() = self.threads.borrow().get(idx).map(|t| t.id.clone());
            return;
        }
        if self.view.get() == View::Screener {
            let sender = {
                let senders = self.senders.borrow();
                senders.get(idx).cloned()
            };
            let Some(sender) = sender else { return };
            let id = sender
                .last_thread_id
                .or_else(|| latest_thread_for(&self.screener_threads.borrow(), &sender.email).map(|t| t.id.clone()));
            match id {
                Some(id) => self.open_thread(&id, false),
                None => self.open_screener_sender(&sender.email),
            }
            return;
        }
        let id = self.threads.borrow().get(idx).map(|t| t.id.clone());
        match id {
            Some(id) => self.open_thread(&id, false),
            None => self.clear_reader(),
        }
    }

    /// Fallback for older workers that omit `last_thread_id` on `/api/screener`: find this sender's latest
    /// screener thread directly so selecting any pending sender opens their message.
    fn open_screener_sender(self: &Rc<Self>, email: &str) {
        let Some(client) = self.client() else { return };
        if let Some(timer) = self.open_timer.take() {
            timer.remove();
        }
        let generation = self.open_gen.get() + 1;
        self.open_gen.set(generation);
        *self.opening.borrow_mut() = None;
        let email = email.to_string();
        util::run(
            move || {
                let found = client.search_threads(&SearchQuery {
                    from: Some(email.clone()),
                    ..SearchQuery::words("", PAGE)
                });
                match found {
                    Ok(threads) => Ok(threads
                        .into_iter()
                        .filter(|t| t.folder == "screener" && t.is_from(&email))
                        .max_by_key(|t| t.last_at)),
                    Err(e) if e.kind == cloudmail_api::ErrorKind::WorkerOutdated => {
                        let mut before = None;
                        loop {
                            let page = client.threads("screener", None, before, PAGE)?;
                            if let Some(hit) = latest_thread_for(&page, &email) {
                                return Ok(Some(hit.clone()));
                            }
                            let oldest = page.last().map(|t| t.last_at);
                            if page.len() < PAGE as usize {
                                return Ok(None);
                            }
                            match (before, oldest) {
                                (_, None) => return Ok(None),
                                (Some(prev), Some(next)) if next >= prev => return Ok(None),
                                (_, Some(next)) => before = Some(next),
                            }
                        }
                    }
                    Err(e) => Err(e),
                }
            },
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<Option<ThreadSummary>, String>| {
                    if ui.open_gen.get() != generation {
                        return;
                    }
                    match result {
                        Ok(Some(thread)) => {
                            let id = thread.id.clone();
                            ui.screener_threads.borrow_mut().push(thread);
                            ui.open_thread(&id, false);
                        }
                        Ok(None) => ui.clear_reader(),
                        Err(e) => {
                            ui.clear_reader();
                            ui.shell.toast(&e);
                        }
                    }
                }
            ),
        );
    }

    fn open_thread(self: &Rc<Self>, id: &str, force: bool) {
        if let Some(timer) = self.open_timer.take() {
            timer.remove();
        }
        // Every open supersedes any load still in flight, including a quick j-then-k back to the
        // thread already shown; otherwise the late response would replace it under the highlight.
        let generation = self.open_gen.get() + 1;
        self.open_gen.set(generation);
        if !force && self.current.borrow().as_ref().is_some_and(|d| d.thread.id == id) {
            *self.opening.borrow_mut() = None;
            return;
        }
        if !force && let Some(detail) = self.cache_get(id) {
            *self.opening.borrow_mut() = None;
            self.last_open_at.set(Some(Instant::now()));
            self.present_thread_sanitized(detail, generation, false);
            return;
        }
        // Check persistent SQLite body cache for 0 ms cold-start thread opens (stale-while-revalidate if outdated).
        let mut stale_cached: Option<ThreadDetail> = None;
        if !force
            && let Some(handle) = self.cache_handle()
            && let Ok(mut disk) = handle.lock()
        {
            let summary = if self.view.get() == View::Screener {
                self.screener_threads.borrow().iter().find(|t| t.id == id).cloned()
            } else {
                self.threads.borrow().iter().find(|t| t.id == id).cloned()
            };
            let expected = summary.as_ref().map(|s| (s.last_at, s.message_count));
            if let Some((mut detail, fresh)) = disk.load_thread_detail(id, expected) {
                drop(disk);
                if let Some(summary) = summary {
                    detail.thread = summary;
                }
                self.cache_put(detail.clone());
                self.last_open_at.set(Some(Instant::now()));
                if fresh {
                    *self.opening.borrow_mut() = None;
                    self.present_thread_sanitized(detail, generation, false);
                    return;
                }
                stale_cached = Some(detail);
            }
        }
        let Some(client) = self.client() else {
            if self.keyring_pending.get() {
                *self.opening.borrow_mut() = Some(id.to_string());
            }
            if let Some(detail) = stale_cached {
                self.present_thread_sanitized(detail, generation, false);
            }
            return;
        };
        *self.opening.borrow_mut() = Some(id.to_string());
        if let Some(detail) = stale_cached {
            self.present_thread_sanitized(detail, generation, true);
        }
        let now = Instant::now();
        let rapid = !force
            && self
                .last_open_at
                .get()
                .is_some_and(|prev| now.duration_since(prev) < OPEN_RAPID_WINDOW);
        self.last_open_at.set(Some(now));
        let id = id.to_string();
        if rapid {
            let timer = glib::timeout_add_local_once(
                OPEN_COALESCE_DELAY,
                clone!(
                    #[weak(rename_to = ui)]
                    self,
                    move || {
                        ui.open_timer.borrow_mut().take();
                        if ui.open_gen.get() == generation {
                            ui.fetch_thread(client, id, generation, false);
                        }
                    }
                ),
            );
            *self.open_timer.borrow_mut() = Some(timer);
        } else {
            self.fetch_thread(client, id, generation, force);
        }
    }

    fn fetch_thread(self: &Rc<Self>, client: Client, id: String, generation: u64, force: bool) {
        let fetch_id = id.clone();
        util::run_api(
            move || {
                let detail = client.thread(&fetch_id)?;
                html::prewarm_thread(&detail);
                Ok(detail)
            },
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<ThreadDetail, crate::api::Error>| {
                    if ui.open_gen.get() != generation {
                        return;
                    }
                    *ui.opening.borrow_mut() = None;
                    match result {
                        Ok(detail) => {
                            if force {
                                *ui.last_render.borrow_mut() = None;
                            }
                            if let Some(handle) = ui.cache_handle()
                                && let Ok(mut disk) = handle.lock()
                            {
                                disk.save_thread_detail(&detail);
                            }
                            ui.cache_put(detail.clone());
                            ui.present_thread(detail);
                        }
                        Err(e) => {
                            if e.kind == cloudmail_api::ErrorKind::Unauthorized {
                                ui.stop_push();
                                ui.stop_polling();
                                ui.wipe_local_cache();
                            } else if e.kind == cloudmail_api::ErrorKind::NotFound {
                                ui.cache_remove(&id);
                            }
                            let msg = e.to_string();
                            ui.shell.toast(&omui::tr!("Couldn't open conversation: {}", msg));
                        }
                    }
                }
            ),
        );
    }

    /// Presents `detail`, moving any uncached `ammonia` HTML sanitization off the GTK main thread first.
    fn present_thread_sanitized(self: &Rc<Self>, detail: ThreadDetail, generation: u64, stale_only: bool) {
        if !html::needs_sanitize(&detail) {
            self.present_thread(detail);
            return;
        }
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let warmed = gio::spawn_blocking(move || {
                html::prewarm_thread(&detail);
                detail
            })
            .await
            .ok();
            let Some(ui) = ui.upgrade() else { return };
            if ui.open_gen.get() != generation || (stale_only && ui.opening.borrow().is_none()) {
                return;
            }
            if let Some(detail) = warmed {
                ui.present_thread(detail);
            }
        });
    }

    fn present_thread(self: &Rc<Self>, detail: ThreadDetail) {
        let unread = detail.thread.unread;
        let id = detail.thread.id.clone();
        let waiting = self.view.get() == View::Screener || detail.thread.folder == "screener";
        *self.current.borrow_mut() = Some(detail);
        self.render_current();
        // A thread still waiting in the Screener stays unread until its sender is let in,
        // whether it was opened from there or by its ID (`cloudmail open`).
        if unread && !waiting {
            self.set_unread(&id, false);
        }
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
        let Some(client) = self.client() else { return };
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
            move || client.draft(&id),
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

    /// A draft was saved, sent or deleted: Drafts lists it, and another list marks the conversations it answers.
    pub fn drafts_changed(self: &Rc<Self>) {
        if self.view.get() != View::Screener {
            self.load_list(true);
        }
    }

    /// Deletes the selected draft, after asking: nothing brings it back.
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
                let Some(client) = ui.client() else { return };
                let idx = ui.threads.borrow().iter().position(|t| t.id == id);
                if let Some(idx) = idx {
                    ui.threads.borrow_mut().remove(idx);
                    ui.remove_row(idx);
                }
                util::write(
                    move || client.delete_draft(&id),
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

    fn sync_reader_bar(&self, detail: &ThreadDetail) {
        let subject = util::subject_or_placeholder(&detail.thread.subject);
        // The full subject heads the message pane; the toolbar keeps only its buttons.
        self.reader_subject.set_tooltip_text(Some(&subject));
        let folder = detail.thread.folder.as_str();
        self.archive_btn.set_visible(is_movable(folder) && folder != "archive");
        self.inbox_btn.set_visible(is_movable(folder) && folder != "inbox");
        self.star_btn.set_visible(!detail.thread.starred);
        self.unstar_btn.set_visible(detail.thread.starred);
        self.forward_all_btn.set_visible(detail.messages.len() > 1);
    }

    fn render_current(self: &Rc<Self>) {
        let current = self.current.borrow();
        let Some(detail) = current.as_ref() else { return };
        self.sync_reader_bar(detail);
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
        let toks = tokens();
        let radius = omui::Theme::get().map_or(0, |theme| theme.radius());
        let key = RenderKey {
            thread_id: detail.thread.id.clone(),
            starred: detail.thread.starred,
            labels: detail.thread.labels.clone(),
            message_ids: detail.messages.iter().map(|m| m.id.clone()).collect(),
            remote_images: images,
            tokens: toks,
            radius,
            language: omui::i18n::language(),
        };
        if self.last_render.borrow().as_ref() == Some(&key)
            && self.reader_stack.visible_child_name().as_deref() == Some("thread")
        {
            return;
        }
        let html = html::thread(detail, &key.tokens, radius, images);
        *self.last_render.borrow_mut() = Some(key);
        let webview = self.ensure_webview();
        webview.load_html(&html, Some("about:blank"));
        if self.reader_stack.visible_child_name().as_deref() != Some("thread") {
            self.reader_stack.set_visible_child_name("thread");
        }
    }

    fn load_images(self: &Rc<Self>) {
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
        let Some(client) = self.client() else { return };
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
                let bytes = client.download_attachment(&id)?.bytes;
                let dir = cloudmail_api::xdg::download_dir().unwrap_or_else(std::env::temp_dir);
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
        if self.view.get() == View::Screener {
            self.screener_list.selected_row().map(|r| r.index() as usize)
        } else {
            let pos = self.thread_selection.selected();
            (pos != gtk::INVALID_LIST_POSITION).then_some(pos as usize)
        }
    }

    fn move_selection(&self, delta: i32) {
        if self.view.get() == View::Screener {
            let count = self.senders.borrow().len() as i32;
            if count == 0 {
                return;
            }
            let next = match self.selected_index() {
                Some(i) => (i as i32 + delta).clamp(0, count - 1),
                None => 0,
            };
            if let Some(row) = self.screener_list.row_at_index(next) {
                self.screener_list.select_row(Some(&row));
                row.grab_focus();
            }
            return;
        }
        let count = self.threads.borrow().len() as i32;
        if count == 0 {
            return;
        }
        let next = match self.selected_index() {
            Some(i) => (i as i32 + delta).clamp(0, count - 1),
            None => 0,
        } as u32;
        if self.thread_selection.selected() != next {
            self.thread_selection.set_selected(next);
        }
        self.focus_thread_row(next);
    }

    fn remove_row(self: &Rc<Self>, idx: usize) {
        if self.view.get() == View::Screener {
            if let Some(row) = self.screener_list.row_at_index(idx as i32) {
                self.suppress.set(true);
                self.screener_list.remove(&row);
                self.suppress.set(false);
            }
            let next = self.screener_list.row_at_index(idx as i32).or_else(|| {
                idx.checked_sub(1)
                    .and_then(|i| self.screener_list.row_at_index(i as i32))
            });
            match next {
                Some(row) => {
                    self.screener_list.select_row(Some(&row));
                    row.grab_focus();
                }
                None => {
                    self.clear_reader();
                    self.screener_list.grab_focus();
                }
            }
            self.update_subtitle();
            return;
        }
        self.suppress.set(true);
        if (idx as u32) < self.thread_store.n_items() {
            self.thread_store.remove(idx as u32);
        }
        let len = self.thread_store.n_items();
        let next = if len == 0 {
            gtk::INVALID_LIST_POSITION
        } else {
            (idx as u32).min(len - 1)
        };
        self.thread_selection.set_selected(next);
        self.suppress.set(false);
        self.update_subtitle();
        if next != gtk::INVALID_LIST_POSITION {
            self.focus_thread_row(next);
            self.open_index(next as usize);
        } else {
            self.clear_reader();
            self.list_view.grab_focus();
        }
    }

    /// Deletes the open conversation, after asking: it is deleted for good.
    fn delete_current(self: &Rc<Self>) {
        if self.view.get() == View::Screener {
            return;
        }
        if self.view.get() == View::Drafts {
            self.delete_draft();
            return;
        }
        if !self.has_client() {
            return;
        }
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
        let idx = self.threads.borrow().iter().position(|t| t.id == id);
        let taken = idx.map(|index| Taken {
            thread: self.threads.borrow_mut().remove(index),
            index,
            view: self.view.get(),
            left_view: true,
        });
        if self.current.borrow().as_ref().is_some_and(|d| d.thread.id == id) {
            self.clear_reader();
        }
        if let Some(idx) = idx {
            self.remove_row(idx);
        }
        let text = tr("Deleted");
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
        self.cache_remove(&delete.id);
        if let Some(handle) = self.cache_handle()
            && let Ok(mut cache) = handle.lock()
        {
            cache.delete_thread(&delete.id);
        }
        let Some(client) = self.client() else { return };
        let id = delete.id.clone();
        util::write(
            move || client.delete_thread(&id),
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
            let pos = {
                let mut threads = self.threads.borrow_mut();
                if let Some(existing) = threads.iter().position(|t| t.id == thread.id) {
                    existing
                } else {
                    let at = taken.index.min(threads.len());
                    threads.insert(at, thread.clone());
                    self.suppress.set(true);
                    self.thread_store
                        .insert(at as u32, &glib::BoxedAnyObject::new(thread.clone()));
                    self.suppress.set(false);
                    at
                }
            };
            self.update_subtitle();
            self.select_thread_pos(pos as u32, true);
            self.open_index(pos);
        } else {
            self.update_thread_folder(&thread.id, &thread.folder);
        }
    }

    /// Updates a conversation's summary in `threads`, the virtualized `thread_store` (rebinding its visible row
    /// when `rebind` is true), and `thread_cache`.
    fn mutate_thread_summary(&self, id: &str, rebind: bool, change: impl Fn(&mut ThreadSummary)) {
        let mut idx = None;
        let mut updated = None;
        for (i, t) in self.threads.borrow_mut().iter_mut().enumerate() {
            if t.id == id {
                change(t);
                updated = Some(t.clone());
                idx = Some(i);
            }
        }
        if self.view.get() != View::Screener
            && let Some(i) = idx
            && let Some(obj) = self.thread_store.item(i as u32).and_downcast::<glib::BoxedAnyObject>()
        {
            change(&mut obj.borrow_mut::<ThreadSummary>());
            if rebind {
                self.rebind_row_at(i);
            }
        }
        self.cache_update_summary(id, &change);
        if let Some(thread) = updated
            && let Some(handle) = self.cache_handle()
            && let Ok(mut cache) = handle.lock()
        {
            cache.update_thread(&thread);
        }
    }

    /// Updates a conversation's folder in place (e.g. archiving or undoing from Search/Starred/Label)
    /// without reloading WebKit, since the rendered message body does not depend on the folder.
    fn update_thread_folder(&self, id: &str, folder: &str) {
        self.mutate_thread_summary(id, false, |t| t.folder = folder.to_string());
        if let Some(d) = self.current.borrow_mut().as_mut().filter(|d| d.thread.id == id) {
            d.thread.folder = folder.to_string();
            self.sync_reader_bar(d);
        }
    }

    fn move_current(self: &Rc<Self>, folder: &'static str) {
        let view = self.view.get();
        if view == View::Screener {
            return;
        }
        let Some(client) = self.client() else { return };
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
        // Only between Inbox and Archive, like the toolbar buttons: a Screener thread (reachable from Search) is
        // moved by screening its sender.
        if current_folder == folder || !is_movable(&current_folder) {
            return;
        }
        let leaves_view = matches!((view, folder), (View::Inbox, "archive") | (View::Archive, "inbox"));
        let new_folder = folder;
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
            self.clear_reader();
            self.remove_row(idx);
            if let Some(handle) = self.cache_handle()
                && let Ok(mut cache) = handle.lock()
            {
                let mut updated = moved.taken.thread.clone();
                updated.folder = new_folder.to_string();
                cache.update_thread(&updated);
            }
        } else {
            self.update_thread_folder(&id, new_folder);
        }
        let text = if folder == "archive" {
            tr("Archived")
        } else {
            tr("Moved to Inbox")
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
            move || client.move_thread(&id, folder),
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
        let Some(client) = self.client() else { return };
        let (id, folder) = (moved.taken.thread.id.clone(), moved.taken.thread.folder.clone());
        let view = moved.taken.view;
        util::write(
            move || client.move_thread(&id, &folder),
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
                        ui.load_list(true);
                    }
                    ui.refresh_counts();
                }
            ),
        );
    }

    fn set_unread(self: &Rc<Self>, id: &str, unread: bool) {
        let Some(client) = self.client() else { return };
        self.mutate_thread_summary(id, true, |t| t.unread = unread);
        if let Some(d) = self.current.borrow_mut().as_mut().filter(|d| d.thread.id == id) {
            d.thread.unread = unread;
        }
        self.update_subtitle();
        let id = id.to_string();
        util::write(
            move || client.set_unread(&id, unread),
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

    fn decide(self: &Rc<Self>, email: &str, status: &'static str) {
        let Some(client) = self.client() else { return };
        let Some(idx) = self.senders.borrow().iter().position(|s| s.email == email) else {
            return;
        };
        let sender = self.senders.borrow_mut().remove(idx);
        let email = sender.email.clone();
        if let Some(handle) = self.cache_handle()
            && let Ok(mut cache) = handle.lock()
        {
            cache.remove_sender(&email);
        }
        self.screener_threads.borrow_mut().retain(|t| !t.is_from(&email));
        self.clear_reader();
        self.remove_row(idx);
        self.shell.toast(&if status == "approved" {
            omui::tr!("Let in {}", sender.display())
        } else {
            omui::tr!("Blocked {}", sender.display())
        });
        util::write(
            move || client.decide_sender(&email, status),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<i64, String>| {
                    if let Err(e) = result {
                        ui.shell.toast(&omui::tr!("Couldn't screen sender: {}", e));
                        ui.load_list(true);
                    }
                    ui.refresh_counts();
                    if let Some(screener) = ui.seen.borrow_mut().screener.as_mut() {
                        screener.remove(&sender.email.to_ascii_lowercase());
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
            .and_then(|i| self.senders.borrow().get(i).map(|s| s.email.clone()));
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
        ids.iter()
            .flat_map(|ids| ids.identities.iter().chain(&ids.default))
            .map(|a| a.email.to_ascii_lowercase())
            .collect()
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
        if let Some(thread_id) = thread_id {
            self.cache_remove(thread_id);
            if self.current.borrow().as_ref().is_some_and(|d| d.thread.id == thread_id) {
                self.open_thread(thread_id, true);
            }
        }
        // The list on show again: Sent and the Inbox have the message, and a sent draft marks nothing any more.
        self.drafts_changed();
    }

    pub fn load_identities(self: &Rc<Self>) {
        let Some(client) = self.client() else { return };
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
                        if ui.view.get() != View::Screener && !ui.list_loading.get() && ui.sync_list_ctx() {
                            ui.rebind_visible_rows();
                        }
                    }
                    // Without them a reply cannot pick the address it came to, and From is empty.
                    Err(e) => ui.set_trouble(Trouble::Addresses, Some(e)),
                }
            ),
        );
    }

    // ---- polling ----------------------------------------------------------

    fn refresh_counts(self: &Rc<Self>) {
        let Some(client) = self.client() else {
            self.show_counts(&Default::default(), false);
            return;
        };
        util::run_api(
            move || client.counts(),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<crate::api::Counts, crate::api::Error>| match result {
                    Ok(c) => {
                        ui.set_trouble(Trouble::Counts, None);
                        if let Some(handle) = ui.cache_handle()
                            && let Ok(mut cache) = handle.lock()
                        {
                            cache.save_counts(&c);
                        }
                        ui.show_counts(&c, false);
                    }
                    // The badges keep their last numbers, which may no longer be right.
                    Err(e) => {
                        if e.kind == cloudmail_api::ErrorKind::Unauthorized {
                            ui.stop_push();
                            ui.stop_polling();
                            ui.wipe_local_cache();
                        }
                        ui.set_trouble(Trouble::Counts, Some(e.to_string()));
                    }
                }
            ),
        );
    }

    /// The badges and title, from the worker's counts.
    fn show_counts(&self, c: &crate::api::Counts, force: bool) {
        if !force && *self.counts.borrow() == *c {
            return;
        }
        *self.counts.borrow_mut() = c.clone();
        let set = |i: usize, n: i64| {
            self.badges[i].set_label(&omui::i18n::format_int(n));
            self.badges[i].set_visible(n > 0);
        };
        let unread = c.inbox_unread;
        set(0, c.screener);
        set(1, unread);
        let title = if unread > 0 {
            format!("Cloudmail ({})", omui::i18n::format_int(unread))
        } else {
            "Cloudmail".into()
        };
        self.window.set_title(Some(&title));
    }

    /// Starts the fallback poll timer when the window is active and `/api/watch` push is not connected, and stops it
    /// otherwise. While push is connected, `/api/watch` keeps the cache, view, and notifications fresh in real time.
    fn sync_polling(self: &Rc<Self>) {
        if self.push_live.get() || !self.window.is_active() || !self.has_client() {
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
            self.poll_seconds.get(),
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
        let view = self.view.get();
        let paginated = view != View::Screener && self.threads.borrow().len() > PAGE as usize;
        let reloads_list = view != View::Search && !paginated;
        if reloads_list {
            self.load_list(true);
        }
        // Skip duplicating whichever list `load_list` is already fetching.
        self.check_new(
            !(reloads_list && view == View::Inbox),
            !(reloads_list && view == View::Screener),
        );
    }

    fn observe_inbox(&self, inbox: &[ThreadSummary]) {
        let new_mail = self.seen.borrow_mut().observe_inbox(inbox);
        if new_mail.len() > 3 {
            util::notify(&omui::trn!("{n} new emails", new_mail.len()), "", None);
        } else {
            for t in new_mail {
                let who = t.sender().unwrap_or_default();
                let link = cloudmail_api::open::Target::Thread(t.id.clone()).link();
                util::notify(&who, &t.subject, Some(&link));
            }
        }
    }

    fn observe_screener(&self, screener: &[PendingSender]) {
        let new_senders = self.seen.borrow_mut().observe_screener(screener);
        let link = cloudmail_api::open::Target::Screener.link();
        if new_senders.len() > 3 {
            util::notify(
                &tr("The Screener"),
                &omui::trn!("{n} new senders waiting", new_senders.len()),
                Some(&link),
            );
        } else {
            for s in new_senders {
                util::notify(
                    &omui::tr!("Screener: {}", s.display()),
                    s.last_subject.as_deref().unwrap_or(""),
                    Some(&link),
                );
            }
        }
    }

    fn check_new(self: &Rc<Self>, fetch_inbox: bool, fetch_screener: bool) {
        let Some(client) = self.client() else { return };
        self.refresh_counts();
        self.load_labels();
        if !fetch_inbox && !fetch_screener {
            return;
        }
        util::run_api(
            move || -> Result<NewMailCheck, crate::api::Error> {
                match (fetch_inbox, fetch_screener) {
                    (true, true) => std::thread::scope(|s| {
                        let screener = s.spawn(|| client.screener());
                        let inbox = client.threads("inbox", None, None, CHECK_NEW_INBOX as u32);
                        let screener = screener.join().map_err(|_| {
                            crate::api::Error::new(cloudmail_api::ErrorKind::Api, "background task crashed")
                        })?;
                        Ok((Some(inbox?), Some(screener?)))
                    }),
                    (true, false) => Ok((Some(client.threads("inbox", None, None, CHECK_NEW_INBOX as u32)?), None)),
                    (false, true) => Ok((None, Some(client.screener()?))),
                    (false, false) => Ok((None, None)),
                }
            },
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<NewMailCheck, crate::api::Error>| {
                    let (inbox, screener) = match result {
                        Ok(new) => new,
                        Err(e) => {
                            if e.kind == cloudmail_api::ErrorKind::Unauthorized {
                                ui.stop_push();
                                ui.stop_polling();
                                ui.wipe_local_cache();
                            }
                            ui.set_trouble(Trouble::NewMail, Some(e.to_string()));
                            return;
                        }
                    };
                    ui.set_trouble(Trouble::NewMail, None);
                    if let Some(inbox) = inbox {
                        ui.observe_inbox(&inbox);
                    }
                    if let Some(screener) = screener {
                        ui.observe_screener(&screener);
                    }
                }
            ),
        );
    }

    // ---- stars, labels, forwarding ----------------------------------------

    /// What the list on show asks the worker's search for: the starred, a label's, or a search with `is:starred` or
    /// `label:` in it; None for a box, or a search of words alone. `before` is the next page's.
    fn refined(&self, before: Option<i64>) -> Option<SearchQuery> {
        let mut q = match self.view.get() {
            View::Starred => SearchQuery {
                starred: true,
                ..SearchQuery::words("", PAGE)
            },
            View::Label => SearchQuery {
                label: Some(self.label.borrow().as_ref()?.id.clone()),
                ..SearchQuery::words("", PAGE)
            },
            View::Search => parse_search(&self.query.borrow()).filter(SearchQuery::is_refined)?,
            _ => return None,
        };
        q.page_before = before;
        Some(q)
    }

    /// Reads the labels again, for the sidebar's entries and their counts.
    pub(super) fn load_labels(self: &Rc<Self>) {
        let Some(client) = self.client() else { return };
        util::run(
            move || client.labels(),
            clone!(
                #[weak(rename_to = ui)]
                self,
                // A worker from before labels has none, and says so where a label is asked for.
                move |result: Result<Vec<Label>, String>| {
                    let labels = result.unwrap_or_default();
                    if let Some(handle) = ui.cache_handle()
                        && let Ok(mut cache) = handle.lock()
                    {
                        cache.save_labels(&labels);
                    }
                    ui.show_labels(labels);
                }
            ),
        );
    }

    /// A label was renamed, recoloured or deleted: the sidebar, the list's chips and the page on show follow.
    pub(super) fn labels_changed(self: &Rc<Self>) {
        self.thread_cache.borrow_mut().clear();
        self.load_labels();
        if self.has_client() && !self.list_loading.get() {
            self.load_list(true);
        }
        let open = self.current.borrow().as_ref().map(|d| d.thread.id.clone());
        if let Some(id) = open {
            self.open_thread(&id, true);
        }
    }

    fn show_labels(self: &Rc<Self>, labels: Vec<Label>) {
        if *self.labels.borrow() == labels {
            return;
        }
        self.suppress.set(true);
        self.label_nav.remove_all();
        for l in &labels {
            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row_box.append(&rows::color_dot(&l.color));
            let name = gtk::Label::builder()
                .label(&l.name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            row_box.append(&name);
            let count = gtk::Label::builder().css_classes(["count", "numeric"]).build();
            let unread = l.unread.unwrap_or(0);
            count.set_label(&omui::i18n::format_int(unread));
            count.set_visible(unread > 0);
            row_box.append(&count);
            let row = gtk::ListBoxRow::builder()
                .css_classes(["sidebar-row"])
                .child(&row_box)
                .tooltip_text(&l.name)
                .build();
            self.label_nav.append(&row);
        }
        self.label_section.set_visible(!labels.is_empty());
        // The label on show follows a rename or a recolour; one deleted leaves its list for the Inbox.
        let shown = self.label.borrow().clone();
        let fresh = shown
            .as_ref()
            .and_then(|s| labels.iter().find(|l| l.id == s.id).cloned());
        *self.labels.borrow_mut() = labels;
        // Narrow, the sidebar is icons alone: the dot, with the name as its tooltip.
        self.show_label_names(self.compact.get() == Some(true));
        self.suppress.set(false);
        if let Some(fresh) = fresh {
            let renamed = shown.as_ref().is_some_and(|s| s.name != fresh.name);
            *self.label.borrow_mut() = Some(fresh.clone());
            if self.view.get() == View::Label && renamed {
                let name = fresh.name.clone();
                self.set_title(Some(View::Label.icon()), move || name.clone());
            }
        } else if shown.is_some() {
            self.label.take();
            if self.view.get() == View::Label {
                self.set_view(View::Inbox);
                return;
            }
        }
        self.select_nav(self.view.get());
    }

    /// The labels' names and counts in the sidebar, which a narrow window leaves out for their dots alone.
    fn show_label_names(&self, compact: bool) {
        let labels = self.labels.borrow();
        for (i, l) in labels.iter().enumerate() {
            let Some(row_box) = self.label_nav.row_at_index(i as i32).and_then(|r| r.child()) else {
                continue;
            };
            let name = row_box.first_child().and_then(|dot| dot.next_sibling());
            let count = name.as_ref().and_then(|n| n.next_sibling());
            if let Some(name) = name {
                name.set_visible(!compact);
            }
            if let Some(count) = count {
                count.set_visible(!compact && l.unread.unwrap_or(0) > 0);
            }
        }
    }

    /// The thread the keys and the reader's buttons act on: the selected row's, or the one on show.
    pub(super) fn target_thread(&self) -> Option<ThreadSummary> {
        if matches!(self.view.get(), View::Drafts) {
            return None;
        }
        let from_row = (self.view.get() != View::Screener)
            .then(|| {
                self.selected_index()
                    .and_then(|i| self.threads.borrow().get(i).cloned())
            })
            .flatten();
        from_row.or_else(|| self.current.borrow().as_ref().map(|d| d.thread.clone()))
    }

    /// Changes a thread in the list and on show, and draws its row and its page again.
    pub(super) fn update_thread(self: &Rc<Self>, id: &str, change: impl Fn(&mut ThreadSummary)) {
        self.mutate_thread_summary(id, true, &change);
        let shown = {
            let mut current = self.current.borrow_mut();
            match current.as_mut().filter(|d| d.thread.id == id) {
                Some(d) => {
                    change(&mut d.thread);
                    true
                }
                None => false,
            }
        };
        if shown {
            self.render_current();
        }
    }

    fn toggle_star(self: &Rc<Self>) {
        let Some(client) = self.client() else { return };
        let Some(thread) = self.target_thread() else { return };
        let starred = !thread.starred;
        let id = thread.id.clone();
        self.update_thread(&id, |t| t.starred = starred);
        self.shell.toast(&if starred { tr("Starred") } else { tr("Unstarred") });
        util::write(
            move || client.star_thread(&id, starred).map(|()| id),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<String, String>| {
                    if let Err(e) = result {
                        // Put back as it was: the worker did not take it.
                        ui.update_thread(&thread.id, |t| t.starred = !starred);
                        ui.shell.toast(&omui::tr!("Couldn't update: {}", e));
                    }
                }
            ),
        );
    }

    /// Forwards the open conversation's latest message, or with `all` every message of it, as a new draft in a
    /// compose window: the worker quotes them the way Gmail does and puts their files on it.
    fn forward(self: &Rc<Self>, all: bool) {
        let Some(client) = self.client() else { return };
        let req = {
            let current = self.current.borrow();
            let Some(detail) = current.as_ref() else { return };
            let Some(latest) = detail.messages.last() else { return };
            // From the mailbox the conversation came to, as a reply is.
            let mailboxes = self.mailboxes();
            let from = detail
                .thread
                .to_address
                .iter()
                .find(|e| mailboxes.contains(&e.to_ascii_lowercase()))
                .cloned();
            crate::api::ForwardRequest {
                draft: crate::api::SendRequest {
                    from,
                    ..Default::default()
                },
                forward_message_id: (!all).then(|| latest.id.clone()),
                forward_thread_id: all.then(|| detail.thread.id.clone()),
                time_zone: cloudmail_api::search::local_time_zone(),
            }
        };
        util::write(
            move || client.forward_draft(&req),
            clone!(
                #[weak(rename_to = ui)]
                self,
                move |result: Result<Saved, String>| match result {
                    Ok(draft) => {
                        compose::open_forward(&ui, Draft::from_saved(&draft));
                        ui.drafts_changed();
                    }
                    Err(e) => ui.shell.toast(&omui::tr!("Couldn't forward: {}", e)),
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
        if !typing && self.has_client() && enter && self.view.get() == View::Drafts {
            if let Some(idx) = self.selected_index() {
                self.open_draft(idx);
            }
            return Stop;
        }
        if !typing && self.can_browse() && enter && self.current.borrow().is_some() {
            if let Some(wv) = self.webview.borrow().as_ref() {
                wv.grab_focus();
            }
            return Stop;
        }
        Proceed
    }
}

/// A search's words, with `is:starred` and `label:<name>` (`label:"two words"`) taken out of them as the worker's
/// refinements; None for a search with neither.
fn parse_search(query: &str) -> Option<SearchQuery> {
    let mut q = SearchQuery::words("", PAGE);
    let mut words = Vec::new();
    let mut tokens = query.split_whitespace();
    while let Some(token) = tokens.next() {
        if token.eq_ignore_ascii_case("is:starred") {
            q.starred = true;
        } else if let Some(name) = token
            .get(..6)
            .filter(|p| p.eq_ignore_ascii_case("label:"))
            .map(|_| &token[6..])
        {
            let mut name = name.to_string();
            if let Some(open) = name.strip_prefix('"') {
                name = open.to_string();
                while !name.ends_with('"') {
                    let Some(more) = tokens.next() else { break };
                    name.push(' ');
                    name.push_str(more);
                }
                name = name.trim_end_matches('"').to_string();
            }
            if !name.trim().is_empty() {
                q.label = Some(name.trim().to_string());
            }
        } else {
            words.push(token);
        }
    }
    q.words = words.join(" ");
    (q.starred || q.label.is_some()).then_some(q)
}

fn update_if_same_id(
    store: &gio::ListStore,
    idx: usize,
    target: &ThreadSummary,
    on_update: &mut impl FnMut(usize),
) -> bool {
    let Some(obj) = store.item(idx as u32).and_downcast::<glib::BoxedAnyObject>() else {
        return false;
    };
    if obj.borrow::<ThreadSummary>().id != target.id {
        return false;
    }
    if *obj.borrow::<ThreadSummary>() != *target {
        *obj.borrow_mut::<ThreadSummary>() = target.clone();
        on_update(idx);
    }
    true
}

fn sync_store(store: &gio::ListStore, new_threads: &[ThreadSummary], mut on_update: impl FnMut(usize)) {
    let old_len = store.n_items() as usize;
    let new_len = new_threads.len();
    if old_len == 0 {
        if new_len > 0 {
            let objs: Vec<glib::BoxedAnyObject> = new_threads.iter().cloned().map(glib::BoxedAnyObject::new).collect();
            store.splice(0, 0, &objs);
        }
        return;
    }
    if new_len == 0 {
        store.remove_all();
        return;
    }

    let first_old = store
        .item(0)
        .and_downcast::<glib::BoxedAnyObject>()
        .map(|obj| obj.borrow::<ThreadSummary>().id.clone());
    if let Some(first_old) = first_old
        && first_old != new_threads[0].id
        && let Some(prepend) = new_threads.iter().take(16).position(|t| t.id == first_old)
    {
        let objs: Vec<glib::BoxedAnyObject> = new_threads[..prepend]
            .iter()
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect();
        store.splice(0, 0, &objs);
    }

    let old_len = store.n_items() as usize;
    let mut prefix = 0usize;
    let min_len = old_len.min(new_len);
    while prefix < min_len && update_if_same_id(store, prefix, &new_threads[prefix], &mut on_update) {
        prefix += 1;
    }

    let mut suffix = 0usize;
    let rem_old = old_len - prefix;
    let rem_new = new_len - prefix;
    let max_suffix = rem_old.min(rem_new);
    while suffix < max_suffix
        && update_if_same_id(
            store,
            old_len - 1 - suffix,
            &new_threads[new_len - 1 - suffix],
            &mut on_update,
        )
    {
        suffix += 1;
    }

    let remove_n = rem_old - suffix;
    let add_n = rem_new - suffix;
    if remove_n > 0 || add_n > 0 {
        let objs: Vec<glib::BoxedAnyObject> = new_threads[prefix..prefix + add_n]
            .iter()
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect();
        store.splice(prefix as u32, remove_n as u32, &objs);
    }
}

fn latest_thread_for<'a>(threads: &'a [ThreadSummary], email: &str) -> Option<&'a ThreadSummary> {
    threads.iter().filter(|t| t.is_from(email)).max_by_key(|t| t.last_at)
}

/// The sender's filename with path separators and control characters made harmless.
fn attachment_file_name(filename: &str) -> String {
    let clean: String = filename
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "attachment".to_string()
    } else {
        trimmed.to_string()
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
        View::Drafts if more => omui::trn!("{n}+ drafts", count),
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
    fn a_search_takes_stars_and_labels_out_of_its_words() {
        assert!(parse_search("trail map").is_none());
        let q = parse_search("is:starred trail").unwrap();
        assert!(q.starred);
        assert_eq!(q.words, "trail");
        assert_eq!(q.label, None);
        let q = parse_search("Label:Hiking").unwrap();
        assert_eq!(q.label.as_deref(), Some("Hiking"));
        assert_eq!(q.words, "");
        let q = parse_search(r#"rope label:"Day trips" IS:STARRED"#).unwrap();
        assert_eq!(q.label.as_deref(), Some("Day trips"));
        assert!(q.starred);
        assert_eq!(q.words, "rope");
        assert!(parse_search("label:").is_none());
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
        assert_eq!(subtitle_text(View::Drafts, 0, "", 1, 0, false), "1 draft");
        assert_eq!(subtitle_text(View::Drafts, 0, "", 50, 0, true), "50+ drafts");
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
    fn attachment_names_never_traverse_or_stay_blank() {
        assert_eq!(attachment_file_name("report.pdf"), "report.pdf");
        assert_eq!(attachment_file_name(r"a\b/c.txt"), "a_b_c.txt");
        assert_eq!(attachment_file_name(" .. "), "attachment");
        assert_eq!(attachment_file_name(" . "), "attachment");
    }

    #[test]
    fn thread_store_diff_preserves_and_updates_items() {
        let make = |id: &str, subject: &str, unread: bool| ThreadSummary {
            id: id.into(),
            subject: subject.into(),
            unread,
            ..Default::default()
        };
        let ids = |store: &gio::ListStore| -> Vec<(String, String, bool)> {
            (0..store.n_items())
                .map(|i| {
                    let obj = store.item(i).and_downcast::<glib::BoxedAnyObject>().unwrap();
                    let t = obj.borrow::<ThreadSummary>();
                    (t.id.clone(), t.subject.clone(), t.unread)
                })
                .collect()
        };

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let splices = Rc::new(Cell::new(0usize));
        {
            let splices = splices.clone();
            store.connect_items_changed(move |_, _, _, _| splices.set(splices.get() + 1));
        }

        // Initial populate: 1 splice.
        let v1 = vec![
            make("t1", "One", true),
            make("t2", "Two", false),
            make("t3", "Three", true),
        ];
        let mut updates = Vec::new();
        sync_store(&store, &v1, |i| updates.push(i));
        assert_eq!(splices.get(), 1);
        assert!(updates.is_empty());
        assert_eq!(ids(&store).len(), 3);

        // Unchanged refresh: 0 splices, 0 updates.
        sync_store(&store, &v1, |i| updates.push(i));
        assert_eq!(splices.get(), 1);
        assert!(updates.is_empty());

        // In-place field mutation on middle row: 0 splices, 1 update.
        let mut v2 = v1.clone();
        v2[1].unread = true;
        v2[1].subject = "Two!".into();
        sync_store(&store, &v2, |i| updates.push(i));
        assert_eq!(splices.get(), 1);
        assert_eq!(updates, vec![1]);
        assert_eq!(ids(&store)[1], ("t2".into(), "Two!".into(), true));

        // Prepend new item at top + drop last (sliding Inbox page): 2 minimal splices, middle items intact.
        updates.clear();
        let v3 = vec![make("t0", "Zero", true), v2[0].clone(), v2[1].clone()];
        sync_store(&store, &v3, |i| updates.push(i));
        assert_eq!(
            ids(&store),
            vec![
                ("t0".into(), "Zero".into(), true),
                ("t1".into(), "One".into(), true),
                ("t2".into(), "Two!".into(), true),
            ]
        );

        // Remove middle item: 1 splice.
        let v4 = vec![v3[0].clone(), v3[2].clone()];
        sync_store(&store, &v4, |i| updates.push(i));
        assert_eq!(
            ids(&store),
            vec![("t0".into(), "Zero".into(), true), ("t2".into(), "Two!".into(), true),]
        );

        // Empty list clears cleanly.
        sync_store(&store, &[], |i| updates.push(i));
        assert_eq!(store.n_items(), 0);
    }

    #[test]
    fn seen_observes_inbox_and_screener_independently_within_top_25() {
        let make = |id: &str, last_at: i64, unread: bool| ThreadSummary {
            id: id.into(),
            last_at,
            unread,
            ..Default::default()
        };
        let mut seen = Seen::default();
        // First Inbox load (50 items) seeds top 25 without notifying.
        let mut page: Vec<_> = (0..50).map(|i| make(&format!("t{i}"), 1000 - i, i >= 25)).collect();
        assert!(seen.observe_inbox(&page).is_empty());

        // Switching back to Inbox after checking 25 does not spuriously notify items 25..50.
        assert!(seen.observe_inbox(&page[..25]).is_empty());
        assert!(seen.observe_inbox(&page).is_empty());

        // A new unread reply in t0 notifies once.
        page[0].unread = true;
        page[0].last_at = 2000;
        let fresh = seen.observe_inbox(&page);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].id, "t0");
        assert!(seen.observe_inbox(&page).is_empty());

        // Screener seeds independently on its first observation, then detects arrivals.
        let sender = |email: &str| PendingSender {
            email: email.into(),
            name: None,
            thread_count: 1,
            last_at: 1000,
            last_subject: Some("Hi".into()),
            last_thread_id: Some("t1".into()),
        };
        assert!(seen.observe_screener(&[sender("a@example.com")]).is_empty());
        let second = [sender("a@example.com"), sender("B@example.com")];
        let arrived = seen.observe_screener(&second);
        assert_eq!(arrived.len(), 1);
        assert_eq!(arrived[0].email, "B@example.com");
    }
}
