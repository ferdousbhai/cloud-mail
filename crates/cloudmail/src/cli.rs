use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "cloudmail",
    version,
    about = "Email on your own domains, from the terminal",
    long_about = "cloudmail reads, screens and sends mail through your cloudmail worker (Cloudflare Email Service).\n\
                  Output is human-readable on a terminal and a JSON envelope when piped; see `cloudmail help output`.",
    disable_help_subcommand = true
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Args, Debug, Clone, Default)]
pub struct GlobalArgs {
    /// Output the JSON envelope {ok, data, summary, breadcrumbs, meta} (default when piped)
    #[arg(long, global = true)]
    pub json: bool,
    /// Output only the result data as JSON, without the envelope
    #[arg(long, global = true)]
    pub quiet: bool,
    /// Output only IDs, one per line
    #[arg(long, global = true)]
    pub ids_only: bool,
    /// Output only the number of results
    #[arg(long, global = true)]
    pub count: bool,
    /// Output Markdown: a table for a list of threads, a document for a thread
    #[arg(long, global = true)]
    pub markdown: bool,
    /// Force human-readable output even when piped
    #[arg(long, global = true)]
    pub styled: bool,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Get started: connect with an invite, set up your own domains (asks at a terminal; agents pass flags)
    Init(InitArgs),
    /// Show configuration, worker health and mailbox counts
    Status,

    /// List threads in the Inbox
    Inbox(ListArgs),
    /// List archived threads
    Archive(ListArgs),
    /// List threads you have sent mail in
    Sent(ListArgs),
    /// List threads from blocked senders
    Blocked(ListArgs),
    /// List threads in any folder
    #[command(subcommand)]
    Threads(ThreadsCommand),
    /// Search every folder except blocked, by words and refinements (--from, --date, --attachment, --label, …)
    Search(SearchArgs),
    /// List starred threads
    Starred(StarredArgs),
    /// Your labels: list, create, rename, recolour and delete them; put them on threads and take them off
    #[command(subcommand)]
    Label(LabelCommand),

    /// Read or change one or more threads
    #[command(subcommand)]
    Thread(ThreadCommand),

    /// List senders waiting in the Screener, or screen them in or out
    Screener(ScreenerArgs),
    /// List everyone you've screened in or out
    Senders(SendersArgs),

    /// Write and send a new message
    Compose(ComposeArgs),
    /// Reply to the latest incoming message in a thread
    Reply(ReplyArgs),
    /// Forward a message, or a whole thread, with its attachments
    Forward(ForwardArgs),
    /// Write a message without sending it: a draft you read, change and send, here or in the app
    #[command(subcommand)]
    Draft(DraftCommand),

    /// List or save attachments
    #[command(subcommand)]
    Attachment(AttachmentCommand),
    /// Download the original .eml of a received message
    Raw(RawArgs),

    /// Stream new and updated threads as they arrive
    Watch(WatchArgs),
    /// Fetch unread Inbox threads and pending Screener senders in one call (for status bars)
    Bar(BarArgs),

    /// Manage the addresses the worker receives and sends from
    #[command(subcommand)]
    Mailbox(MailboxCommand),
    /// Let someone else read their own mail on your worker: invite, list and revoke users (admin)
    #[command(subcommand)]
    User(UserCommand),
    /// Connect to a worker with an invite link: someone's, or your own from `cloudmail machine add`
    Connect(ConnectArgs),
    /// Open the desktop app (what the app launcher runs): at a thread or a draft by its ID, or to write to a mailto: link
    Open(OpenArgs),
    /// Use your mail on another machine of yours: each gets its own token, so none is signed out or copied
    #[command(subcommand)]
    Machine(MachineCommand),
    /// The web client: your mail in a browser at a host of yours, signing people in with Cloudflare or Google (admin)
    #[command(subcommand)]
    Web(WebCommand),
    /// Apps you let use your mail through MCP (claude.ai's connectors, say): list them, or disconnect one
    #[command(subcommand)]
    Mcp(McpCommand),
    /// View or change worker settings (forwarding)
    #[command(subcommand)]
    Settings(SettingsCommand),
    /// View or change the local config file
    #[command(subcommand)]
    Config(ConfigCommand),

    /// Deploy (or update) your own mail service on Cloudflare: `cloudmail setup you@yourdomain.com` (invited? use `connect`)
    Setup(SetupArgs),

    /// Help for a command, or a topic: output, exit-codes, environment
    Help {
        /// A topic (output, exit-codes, environment) or a command (`thread read`); none for the overview
        #[arg(value_name = "TOPIC|COMMAND")]
        words: Vec<String>,
    },
    /// List every command with its arguments, flags and examples
    Commands,
    /// Print a guide for AI agents: envelope, exit codes and common workflows
    AgentGuide,
    /// Print the agent skill (SKILL.md) built into cloudmail, or install it for your coding agents
    Skill {
        #[command(subcommand)]
        command: Option<SkillCommand>,
    },
}

#[derive(Subcommand, Debug)]
pub enum SkillCommand {
    /// Copy SKILL.md to ~/.agents/skills/cloudmail/ and link it into ~/.claude/skills/ when Claude Code is installed
    Install,
    /// Remove the skill and link that `skill install` created; anything else is left alone
    Remove,
}

#[derive(Args, Debug, Clone)]
pub struct BarArgs {
    /// Maximum number of unread Inbox threads
    #[arg(long, short = 'n', default_value_t = 100)]
    pub limit: u32,
}

#[derive(Args, Debug, Clone)]
pub struct ListArgs {
    /// Maximum number of threads
    #[arg(long, short = 'n', default_value_t = 25)]
    pub limit: u32,
    /// Only threads with activity before this time (Unix ms; use a previous last_at to page)
    #[arg(long)]
    pub before: Option<i64>,
    /// Only threads with activity after this time (Unix ms)
    #[arg(long)]
    pub since: Option<i64>,
    /// Only unread threads
    #[arg(long)]
    pub unread: bool,
}

#[derive(Subcommand, Debug)]
pub enum ThreadsCommand {
    /// List threads in a folder
    List {
        #[arg(long, short = 'f', value_enum, default_value_t = Folder::Inbox)]
        folder: Folder,
        #[command(flatten)]
        list: ListArgs,
    },
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    Inbox,
    Screener,
    Archive,
    Sent,
    Blocked,
    /// Every folder except blocked
    All,
}

impl Folder {
    pub fn as_str(self) -> &'static str {
        match self {
            Folder::Inbox => "inbox",
            Folder::Screener => "screener",
            Folder::Archive => "archive",
            Folder::Sent => "sent",
            Folder::Blocked => "blocked",
            Folder::All => "all",
        }
    }
}

#[derive(Args, Debug)]
pub struct SearchArgs {
    /// Words to search for (prefix matching; all must match); optional when a refinement is given
    pub query: Vec<String>,
    /// Sender name or address
    #[arg(long, value_name = "WHO")]
    pub from: Option<String>,
    /// Recipient name or address
    #[arg(long, value_name = "WHO")]
    pub to: Option<String>,
    /// Words in the subject
    #[arg(long, value_name = "WORDS")]
    pub subject: Option<String>,
    /// Exact phrase that must appear
    #[arg(long, value_name = "PHRASE")]
    pub exact: Option<String>,
    /// Words where at least one must appear
    #[arg(long, value_name = "WORDS")]
    pub any: Option<String>,
    /// Words that must not appear
    #[arg(long, value_name = "WORDS")]
    pub none: Option<String>,
    /// Date range: last_7_days, last_30_days, last_90_days, or a year (2025)
    #[arg(long, value_name = "RANGE", conflicts_with_all = ["since", "before"])]
    pub date: Option<String>,
    /// Only mail after this time (Unix ms)
    #[arg(long)]
    pub since: Option<i64>,
    /// Only mail before this time (Unix ms)
    #[arg(long)]
    pub before: Option<i64>,
    /// Only this folder (default: all but blocked)
    #[arg(long = "in", value_enum, value_name = "FOLDER")]
    pub folder: Option<SearchFolder>,
    /// Only mail with an attached file of this kind
    #[arg(long, value_enum, value_name = "KIND")]
    pub attachment: Option<AttachmentKind>,
    /// Only starred threads
    #[arg(long)]
    pub starred: bool,
    /// Only threads with this label (its name or ID)
    #[arg(long, value_name = "LABEL")]
    pub label: Option<String>,
    #[arg(long, short = 'n', default_value_t = 25)]
    pub limit: u32,
}

#[derive(Args, Debug)]
pub struct StarredArgs {
    /// Maximum number of threads
    #[arg(long, short = 'n', default_value_t = 25)]
    pub limit: u32,
    /// Only threads with activity before this time (Unix ms; use a previous last_at to page)
    #[arg(long)]
    pub before: Option<i64>,
}

#[derive(Subcommand, Debug)]
pub enum LabelCommand {
    /// List your labels, with how many threads each is on
    List,
    /// Make a label
    Create {
        /// Its name
        name: String,
        /// Its colour, #rrggbb (default: the next of a few)
        #[arg(long)]
        color: Option<String>,
    },
    /// Rename a label
    Rename {
        /// The label (its name or ID)
        label: String,
        /// Its new name
        name: String,
    },
    /// Change a label's colour
    Color {
        /// The label (its name or ID)
        label: String,
        /// #rrggbb
        color: String,
    },
    /// Delete labels; their threads stay where they are
    Delete {
        /// The labels (names or IDs)
        #[arg(required = true, num_args = 1..)]
        labels: Vec<String>,
        /// Confirm without prompting (required when not on a terminal)
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Put a label on threads
    Apply {
        /// The label (its name or ID)
        label: String,
        /// Thread IDs (t_…)
        #[arg(required = true, num_args = 1..)]
        threads: Vec<String>,
    },
    /// Take a label off threads (the label stays)
    Remove {
        /// The label (its name or ID)
        label: String,
        /// Thread IDs (t_…)
        #[arg(required = true, num_args = 1..)]
        threads: Vec<String>,
    },
    /// List the threads with a label
    Threads {
        /// The label (its name or ID)
        label: String,
        /// Maximum number of threads
        #[arg(long, short = 'n', default_value_t = 25)]
        limit: u32,
        /// Only threads with activity before this time (Unix ms; use a previous last_at to page)
        #[arg(long)]
        before: Option<i64>,
    },
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFolder {
    Inbox,
    Archive,
    Sent,
}

impl SearchFolder {
    pub fn as_str(self) -> &'static str {
        match self {
            SearchFolder::Inbox => "inbox",
            SearchFolder::Archive => "archive",
            SearchFolder::Sent => "sent",
        }
    }
}

/// Kinds of attached file.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
#[value(rename_all = "snake_case")]
pub enum AttachmentKind {
    Any,
    Images,
    Pdfs,
    CalendarInvites,
    Documents,
    Spreadsheets,
    Presentations,
    Media,
    ZipFiles,
}

impl AttachmentKind {
    pub fn kind(self) -> cloudmail_api::AttachmentKind {
        use cloudmail_api::AttachmentKind as K;
        match self {
            Self::Any => K::Any,
            Self::Images => K::Images,
            Self::Pdfs => K::Pdfs,
            Self::CalendarInvites => K::CalendarInvites,
            Self::Documents => K::Documents,
            Self::Spreadsheets => K::Spreadsheets,
            Self::Presentations => K::Presentations,
            Self::Media => K::Media,
            Self::ZipFiles => K::ZipFiles,
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum ThreadCommand {
    /// Show every message in a thread (does not mark it read unless --mark-read)
    Read {
        /// Thread ID (t_…)
        id: String,
        /// Output the original HTML bodies instead of plain text
        #[arg(long)]
        html: bool,
        /// Also mark the thread as read
        #[arg(long)]
        mark_read: bool,
    },
    /// Move threads to the Archive
    Archive {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Move threads back to the Inbox
    Unarchive {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Mark threads as unread
    Unread {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Mark threads as read
    Markread {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Star threads
    Star {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Take the star off threads
    Unstar {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Delete threads permanently (messages and attachments)
    Delete {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
        /// Confirm without prompting (required when not on a terminal)
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Args, Debug)]
pub struct ScreenerArgs {
    #[command(subcommand)]
    pub command: Option<ScreenerCommand>,
}

#[derive(Subcommand, Debug)]
pub enum ScreenerCommand {
    /// List senders waiting to be screened (the default)
    List,
    /// Screen senders in: their mail moves to the Inbox, future mail goes straight there
    Approve {
        /// Their addresses
        #[arg(required = true, num_args = 1..)]
        emails: Vec<String>,
    },
    /// Screen senders out: their mail is hidden in Blocked (undo with approve)
    Block {
        /// Their addresses
        #[arg(required = true, num_args = 1..)]
        emails: Vec<String>,
    },
}

#[derive(Args, Debug)]
pub struct SendersArgs {
    /// Only approved or only blocked senders (default: both, blocked first)
    #[arg(long, value_enum)]
    pub status: Option<SenderStatus>,
    /// Only senders whose address or name contains this
    #[arg(long, value_name = "TEXT")]
    pub search: Option<String>,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum SenderStatus {
    Approved,
    Blocked,
}

impl SenderStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SenderStatus::Approved => "approved",
            SenderStatus::Blocked => "blocked",
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct BodyArgs {
    /// Message body (plain text); use - to read it from stdin
    #[arg(long, short = 'm')]
    pub message: Option<String>,
    /// Read the message body from a file (- for stdin)
    #[arg(long, conflicts_with = "message")]
    pub message_file: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct ComposeArgs {
    /// Recipient(s); repeat or comma-separate. "Name <a@b.com>" works
    #[arg(long, required = true, num_args = 1..)]
    pub to: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub cc: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub bcc: Vec<String>,
    /// One of your mailboxes (see `cloudmail mailbox list`); defaults to your first mailbox
    #[arg(long)]
    pub from: Option<String>,
    #[arg(long, short = 's', required = true)]
    pub subject: String,
    #[command(flatten)]
    pub body: BodyArgs,
    /// Attach a file; repeat for more (the type is guessed from the extension)
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Show the request that would be sent, without sending
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct ReplyArgs {
    /// Thread ID (t_…)
    pub thread_id: String,
    /// Reply to everyone on the latest message (your own addresses are left out)
    #[arg(long, short = 'a')]
    pub all: bool,
    /// Send from this mailbox instead of the one the thread was addressed to
    #[arg(long)]
    pub from: Option<String>,
    #[command(flatten)]
    pub body: BodyArgs,
    /// Don't quote the original message
    #[arg(long)]
    pub no_quote: bool,
    /// Attach a file; repeat for more (the type is guessed from the extension)
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Show the request that would be sent, without sending
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct ForwardArgs {
    /// A thread (t_…: its latest message, or all of them with --all) or one message (m_…, from `thread read`)
    pub id: String,
    /// Forward every message of the thread, oldest first
    #[arg(long, short = 'a')]
    pub all: bool,
    /// Recipient(s); repeat or comma-separate. Needed unless --draft
    #[arg(long, num_args = 1..)]
    pub to: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub cc: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub bcc: Vec<String>,
    /// One of your mailboxes; defaults to your first mailbox
    #[arg(long)]
    pub from: Option<String>,
    /// A note above the forwarded message (- reads it from stdin)
    #[arg(long, short = 'm')]
    pub message: Option<String>,
    /// Read the note from a file (- for stdin)
    #[arg(long, conflicts_with = "message")]
    pub message_file: Option<PathBuf>,
    /// The subject (default: "Fwd: " and the original's)
    #[arg(long, short = 's')]
    pub subject: Option<String>,
    /// Attach another file; repeat for more
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Keep it as a draft instead of sending it
    #[arg(long)]
    pub draft: bool,
}

#[derive(Subcommand, Debug)]
pub enum DraftCommand {
    /// Save a new message, or a reply (--reply-to), as a draft; nothing is sent
    Create(DraftCreateArgs),
    /// List drafts, newest first
    List {
        /// Maximum number of drafts (default: all of them)
        #[arg(long, short = 'n')]
        limit: Option<u32>,
        /// Only the drafts after an earlier page (its meta.next_cursor)
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Show a draft whole: who it is to, its text and its files
    Show {
        /// Draft ID (d_…)
        id: String,
    },
    /// Change a draft: only what you name changes
    Edit(DraftEditArgs),
    /// Send a draft as it stands; it is then no longer a draft
    Send {
        /// Draft ID (see `cloudmail draft list`)
        id: String,
    },
    /// Delete drafts
    Delete {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
        /// Confirm without prompting (required when not on a terminal)
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Args, Debug)]
pub struct DraftCreateArgs {
    /// Recipient(s); repeat or comma-separate. A draft needs none until it is sent
    #[arg(long, num_args = 1..)]
    pub to: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub cc: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub bcc: Vec<String>,
    /// One of your mailboxes; defaults to your first mailbox
    #[arg(long)]
    pub from: Option<String>,
    #[arg(long, short = 's')]
    pub subject: Option<String>,
    #[command(flatten)]
    pub body: BodyArgs,
    /// Attach a file; repeat for more (the type is guessed from the extension)
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Draft a reply to this thread's latest incoming message: addressed, quoted and threaded as `reply` does
    #[arg(long, value_name = "THREAD_ID")]
    pub reply_to: Option<String>,
    /// With --reply-to: reply to everyone on the latest message
    #[arg(long, short = 'a', requires = "reply_to")]
    pub all: bool,
    /// With --reply-to: don't quote the original message
    #[arg(long, requires = "reply_to")]
    pub no_quote: bool,
}

#[derive(Args, Debug)]
pub struct DraftEditArgs {
    /// Draft ID (see `cloudmail draft list`)
    pub id: String,
    /// Replace the recipients; --to "" clears them
    #[arg(long, num_args = 1..)]
    pub to: Option<Vec<String>>,
    /// Replace the Cc recipients; --cc "" clears them
    #[arg(long, num_args = 1..)]
    pub cc: Option<Vec<String>>,
    /// Replace the Bcc recipients; --bcc "" clears them
    #[arg(long, num_args = 1..)]
    pub bcc: Option<Vec<String>>,
    /// Send it from another of your mailboxes
    #[arg(long)]
    pub from: Option<String>,
    #[arg(long, short = 's')]
    pub subject: Option<String>,
    /// Replace the text (the whole of it, a reply's quote included)
    #[command(flatten)]
    pub body: BodyArgs,
    /// Add a file; repeat for more
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Remove a file by its name; repeat for more
    #[arg(long, value_name = "NAME")]
    pub detach: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum AttachmentCommand {
    /// List the attachments in a thread
    List {
        /// Thread ID (t_…)
        thread_id: String,
    },
    /// Download an attachment
    Save {
        /// Attachment ID (a_…)
        id: String,
        /// Output file or directory (- for stdout); defaults to the attachment's name in the current directory
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
    },
}

#[derive(Args, Debug)]
pub struct RawArgs {
    /// Message ID (m_…)
    pub id: String,
    /// Write to a file instead of stdout
    #[arg(long, short = 'o')]
    pub output: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct WatchArgs {
    /// Seconds between checks, only for a worker that can't yet tell the watcher of new mail itself
    #[arg(long, default_value_t = 30)]
    pub interval: u64,
    #[arg(long, value_enum, default_value_t = WatchFolder::All)]
    pub folder: WatchFolder,
    /// Also emit threads with activity after this time (Unix ms); default: only new activity
    #[arg(long)]
    pub since: Option<i64>,
    /// Stop after reading what changed this many times (default: run until interrupted)
    #[arg(long)]
    pub max_polls: Option<u64>,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum WatchFolder {
    Inbox,
    Screener,
    All,
}

impl WatchFolder {
    pub fn as_str(self) -> &'static str {
        match self {
            WatchFolder::Inbox => "inbox",
            WatchFolder::Screener => "screener",
            WatchFolder::All => "all",
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct RouteArgs {
    /// Also point this address's Cloudflare Email Routing rule at the worker (runs cf)
    #[arg(long)]
    pub route: bool,
    /// Don't ask before moving the domain's mail (MX) to Cloudflare or replacing a rule that sends
    /// this address elsewhere (with --route)
    #[arg(long, short = 'y', alias = "take-over-route", requires = "route")]
    pub yes: bool,
    /// Worker directory holding install.json (with --route)
    #[arg(long, hide = true)]
    pub worker_dir: Option<PathBuf>,
    /// Worker name (with --route; default: "name" from install.json)
    #[arg(long, hide = true)]
    pub worker_name: Option<String>,
    /// Command used to run the Cloudflare CLI (cf)
    #[arg(long = "cf", default_value = "npx cf", hide = true)]
    pub cf: String,
}

#[derive(Subcommand, Debug)]
pub enum MailboxCommand {
    /// List your mailboxes in display order (the first is the default From), and who shares each
    List {
        /// Everyone's mailboxes, with whose each is (admin)
        #[arg(long)]
        all: bool,
    },
    /// Add a mailbox (an address the worker receives and can send from)
    Add {
        email: String,
        /// Display name used when sending
        #[arg(long)]
        name: Option<String>,
        /// Deliver unknown senders straight to the Inbox (for support@-style addresses)
        #[arg(long)]
        direct: bool,
        /// Whose mail it is: a user from `cloudmail user list` (admin; default: yours)
        #[arg(long)]
        user: Option<String>,
        #[command(flatten)]
        route: RouteArgs,
    },
    /// Change a mailbox's name, screening, position or reply notes
    Set {
        email: String,
        #[arg(long)]
        name: Option<String>,
        /// Send first-time senders to the Screener (true) or straight to the Inbox (false)
        #[arg(long)]
        screen: Option<bool>,
        /// Display position; 0 makes it the default From
        #[arg(long)]
        position: Option<i64>,
        /// What a reply from this address should follow, for whoever drafts one: tone, signature, standard answers
        /// ("-" reads them from stdin, "" clears them)
        #[arg(long, value_name = "TEXT")]
        reply_notes: Option<String>,
    },
    /// Remove a mailbox (mail already received is kept; the routing rule is left alone)
    Remove {
        email: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Share a mailbox with USER (admin): its mail comes to them too, as their own copy, and they may send from it
    Share {
        email: String,
        /// A user from `cloudmail user list`
        user: String,
    },
    /// Stop sharing a mailbox with USER (admin): what they have of it stays theirs; its last member stays
    Unshare {
        email: String,
        /// A user from `cloudmail user list`
        user: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum SettingsCommand {
    /// Show worker settings
    Get {
        /// Another user's settings (admin)
        #[arg(long)]
        user: Option<String>,
    },
    /// Change a worker setting
    Set {
        #[arg(value_enum)]
        key: SettingKey,
        /// New value ("" turns forwarding off)
        value: String,
        /// Change another user's settings (admin)
        #[arg(long)]
        user: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum UserCommand {
    /// List everyone who reads mail on this worker, with their mailboxes
    List,
    /// Invite someone: prints a one-time link for `cloudmail connect` (valid 7 days); again for a new link
    Invite {
        /// Their user name (lowercase letters, digits, - and _)
        name: String,
        /// Give them this mailbox (repeatable); add its routing with `cloudmail mailbox add … --route`
        #[arg(long = "mailbox", value_name = "ADDRESS")]
        mailboxes: Vec<String>,
    },
    /// Show or set how many messages someone may send in an hour and in a day (50 and 300 unless changed)
    Limit {
        /// Their user name; `owner` is the admin
        name: String,
        /// The most messages they may send in an hour (0 stops their sending)
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(0..=100_000))]
        per_hour: Option<u32>,
        /// The most messages they may send in a day (0 stops their sending)
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(0..=100_000))]
        per_day: Option<u32>,
        /// Back to the defaults, 50 an hour and 300 a day
        #[arg(long, conflicts_with_all = ["per_hour", "per_day"])]
        reset: bool,
    },
    /// Sign someone out everywhere; their mail stays unless --purge
    Revoke {
        name: String,
        /// Also delete their mail, screening decisions, settings and mailboxes
        #[arg(long)]
        purge: bool,
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Args, Debug, Clone)]
pub struct CfArgs {
    /// Show what would happen without changing anything
    #[arg(long)]
    pub dry_run: bool,
    /// Worker directory holding install.json
    #[arg(long, hide = true)]
    pub worker_dir: Option<PathBuf>,
    /// Command used to run the Cloudflare CLI (cf)
    #[arg(long = "cf", default_value = "npx cf", hide = true)]
    pub cf: String,
}

#[derive(Subcommand, Debug)]
pub enum WebCommand {
    /// Serve the web client at HOST (e.g. mail.example.com), and at any more hosts given after it, which signs people
    /// in itself, and deploy the worker; takes away the Cloudflare Access application and policy an older cloudmail put
    /// in front of it
    Enable {
        /// The hosts, on domains in your Cloudflare account: the first is the web client's address, the others answer
        /// too (each replaces what `web enable` gave before)
        #[arg(required = true, num_args = 1..)]
        hosts: Vec<String>,
        #[command(flatten)]
        cf: CfArgs,
    },
    /// Show the web client's host, how it signs people in, and the Google accounts that may
    Status {
        #[command(flatten)]
        cf: CfArgs,
    },
    /// Sign the admin in with their Cloudflare account, through the OAuth client CLIENT_ID they made in it (`web
    /// enable` says how); records the Cloudflare user `cf` is signed in as
    Cloudflare {
        /// The OAuth client's ID (Manage Account → OAuth clients in the Cloudflare dashboard)
        #[arg(long)]
        client_id: String,
        /// The Cloudflare user ID to let in, when it isn't the one `cf` is signed in as (a refused sign-in names it)
        #[arg(long)]
        user_id: Option<String>,
        #[command(flatten)]
        cf: CfArgs,
    },
    /// Let people sign in with Google, through the OAuth client CLIENT_ID; its secret is read from stdin and kept as a
    /// Worker secret. --remove turns Google sign-in off
    Google {
        /// The Google OAuth client's ID (a web application, redirect URL https://<host>/auth/callback)
        #[arg(long, required_unless_present = "remove", conflicts_with = "remove")]
        client_id: Option<String>,
        /// Turn Google sign-in off and delete the secret
        #[arg(long)]
        remove: bool,
        #[command(flatten)]
        cf: CfArgs,
    },
    /// Let the Google account EMAIL sign in to the web client as USER (not the admin, who signs in with Cloudflare)
    Allow {
        email: String,
        /// The user whose mail it opens
        user: String,
    },
    /// Take a Google account given with `web allow` away; its browsers are signed out
    Remove { email: String },
}

#[derive(Subcommand, Debug)]
pub enum MachineCommand {
    /// Print a one-time link (valid 7 days): `cloudmail connect <link>` on the other machine signs it in as you
    Add,
    /// List the machines signed in as you
    List,
    /// Sign one machine out (its ID from `machine list`); the others stay signed in
    Remove {
        id: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum McpCommand {
    /// List the apps you let use your mail through MCP, and the address to connect another
    List,
    /// Disconnect one (its ID from `mcp list`): its tokens stop working at once
    Revoke {
        id: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Args, Debug)]
pub struct OpenArgs {
    /// What to show: a thread's ID (t_…), which opens in the window; a draft's (d_…), which opens in the composer;
    /// a mailto: link to write to, as a browser passes one; or cloudmail:screener
    #[arg(value_name = "ID|LINK")]
    pub links: Vec<String>,
}

#[derive(Args, Debug)]
pub struct ConnectArgs {
    /// The invite link: https://<worker>/invite/inv_…
    pub invite: String,
    /// Replace the worker this machine is already connected to
    #[arg(long)]
    pub force: bool,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum SettingKey {
    /// Verified address that gets a copy of every message
    ForwardTo,
}

#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    /// Show the effective configuration (token redacted)
    Show {
        /// Include the API token
        #[arg(long)]
        show_token: bool,
    },
    /// Set a key in the config file
    Set {
        #[arg(value_enum)]
        key: ConfigKey,
        value: String,
    },
    /// Print the config file path
    Path,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum ConfigKey {
    ApiUrl,
    ApiToken,
    PollSeconds,
    LocalCache,
}

#[derive(Args, Debug)]
pub struct InitArgs {
    /// Your own addresses to set up on Cloudflare, as `setup` takes them (a domain not on Cloudflare yet is added)
    #[arg(value_name = "ADDRESS[:direct]")]
    pub mailboxes: Vec<String>,
    /// Connect to someone's worker with the invite link they sent you
    #[arg(long, value_name = "INVITE LINK", conflicts_with = "mailboxes")]
    pub connect: Option<String>,
    /// Setup: move domains that receive mail elsewhere and take over existing routing rules without asking
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// Setup: also forward a copy of everything here
    #[arg(long, value_name = "ADDRESS")]
    pub forward_to: Option<String>,
    /// Setup: the Cloudflare account ID, when your login has more than one
    #[arg(long, env = "CLOUDFLARE_ACCOUNT_ID", value_name = "ID")]
    pub account: Option<String>,
}

#[derive(Args, Debug)]
pub struct SetupArgs {
    /// Addresses to receive mail at; add `:direct` to skip the Screener (e.g. support@example.com:direct)
    #[arg(value_name = "ADDRESS[:direct]")]
    pub mailboxes: Vec<String>,
    /// Also forward a copy of everything here (Cloudflare emails it a verification link)
    #[arg(long, value_name = "ADDRESS")]
    pub forward_to: Option<String>,
    /// Don't ask: move domains that receive mail elsewhere to Cloudflare (replaces their MX records)
    /// and replace routing rules that send these addresses elsewhere
    #[arg(long, short = 'y', alias = "take-over-routes", alias = "enable-routing")]
    pub yes: bool,
    /// Cloudflare account ID, when your login has more than one
    #[arg(long, env = "CLOUDFLARE_ACCOUNT_ID", value_name = "ID")]
    pub account: Option<String>,
    /// Show what would happen without changing anything
    #[arg(long)]
    pub dry_run: bool,
    /// Regenerate install.json and the local config, rotating the worker's API token (signs out the machine that held it; a second machine needs no --force, it gets a token of its own)
    #[arg(long)]
    pub force: bool,
    /// Same as the ADDRESS arguments (older spelling)
    #[arg(long = "mailbox", value_name = "ADDRESS[:direct]", hide = true)]
    pub mailbox_flags: Vec<String>,
    /// Name for the worker, D1 database and R2 bucket
    #[arg(long, default_value = "cloudmail", hide = true)]
    pub name: String,
    /// Worker directory (contains cloudflare.config.ts)
    #[arg(long, hide = true)]
    pub worker_dir: Option<PathBuf>,
    /// Command used to run the Cloudflare CLI (cf)
    #[arg(long = "cf", default_value = "npx cf", hide = true)]
    pub cf: String,
}
