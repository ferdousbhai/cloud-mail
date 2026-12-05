# Linked accounts: HEY, Gmail and iCloud Mail

Optional. Until you add an account, nothing changes. Back to the [README](../README.md).

Linked accounts also work **without a Cloudmail worker**: link them on a computer where you never ran
`cloudmail setup` or `cloudmail connect`, and Cloudmail is simply your app and CLI for them, with
the Screener (its decisions live in the accounts; see
[One Screener](#one-screener-for-gmail-and-icloud-mail)). Mailboxes, users and forwarding are a
worker's, and say so.

## HEY

If you also have a [HEY](https://hey.com) account, Cloudmail can show it next to your own mail, in the
app and the CLI. It's opt-in: until you add it, nothing changes. It uses HEY's official
[`hey` CLI](https://github.com/basecamp/hey-cli), which signs in with one browser login; Cloudmail
never sees a HEY password or token.

```sh
cloudmail account add hey     # checks hey is installed; runs `hey auth login` if you aren't signed in
cloudmail account list        # which accounts are linked and working
cloudmail account remove hey  # unlink (HEY itself is untouched)
```

| In Cloudmail | Your worker | HEY |
|---|---|---|
| Inbox | Inbox | Imbox (unread = unseen) |
| Archive (`e`) | Archive | Paper Trail (HEY has no archive, so archiving moves a thread there) |
| Screener | Screener | The Screener; a sender waiting in both shows once, and a yes/no decides both |
| Sent | Sent | (HEY's CLI has no Sent box) |
| Drafts | the worker's drafts | HEY's drafts (`hey draft`): written from your HEY address, or as a reply to a HEY thread. `hey` lists no files of a draft and cannot change them (they are sent with it), and does not say which thread a reply draft answers |
| The Feed, Paper Trail, Set Aside, Reply Later | | the HEY boxes, under a HEY heading in the app (keys 6–9) and `cloudmail threads list --folder feed` etc. |
| Search | full-text search | HEY search; `cloudmail search`'s refinements are `hey search`'s flags of the same names (`--in sent` leaves HEY out; `--since`/`--before` use the smallest of its date ranges that holds them, else are applied to its first page of matches) |

HEY threads carry a small **HEY** tag. Reading, replying (from your HEY address), writing from your
HEY address (pick it in From), marking read/unread, archiving, attachments and Screener decisions
all go through `hey`; HEY's IDs start with `hey:`. Opening an unseen HEY thread in the app marks it
seen in HEY, as opening it in HEY would; `cloudmail thread read` doesn't.

**Forwarding to HEY.** If your worker forwards to your HEY address (`--forward-to you@hey.com`),
every message is in both places. The HEY copy is hidden when it has the same sender and subject and
arrived within 15 minutes of a message in your worker; HEY's CLI doesn't expose Message-IDs, so this
is the most reliable signal it offers. A HEY copy of a thread you've since replied to in Cloudmail,
or one that arrived much later, can still show.

**If HEY is unavailable** (not installed, signed out, offline), your own mail loads as usual and one
line says what's wrong with HEY. The CLI puts it in `meta.warnings` and on stderr.

## Gmail

Gmail can sit next to your mail the same way, in the app and the CLI, and again nothing changes until
you add it. Cloudmail reaches Gmail through Google's own
[Workspace CLI `gws`](https://github.com/googleworkspace/cli), with one browser sign-in and no Google
Cloud setup of your own: Cloudmail brings its own Google sign-in. When `gws` isn't installed,
`account add gmail` installs it for you with npm, into `~/.local/share/cloudmail/gws` (no sudo).

```sh
cloudmail account add gmail           # installs gws if needed, then opens Google's sign-in, once
cloudmail account list
cloudmail account remove gmail        # unlink and sign Cloudmail out of Gmail on this computer
```

One Google sign-in serves Cloudmail, [Cloud Calendar](https://github.com/ferdousbhai/cloud-calendar)
and [Cloud Contacts](https://github.com/ferdousbhai/cloud-contacts). When one of the other two is
already signed in to Google on this computer, `account add gmail` uses that sign-in and opens no
browser, and says which address it took. Otherwise the browser sign-in asks for what the three apps
use (your mail and its basic settings, your events and calendar list, your contacts), so the other
two won't ask again. Cloudmail itself uses Gmail only: read, label, archive and send, and its basic
settings for the Screener's filters. To use another Google account than the one it took, run
`cloudmail account login gmail`: an account that is signed in always gets the browser. A Gmail
account linked before Cloudmail used filters asks you to sign in again once.

Several Gmail accounts work side by side, each under a name of its own:
`cloudmail account add gmail --name work` (its IDs start with `work:`), or the Gmail button in
the app's Accounts window again, which names them `gmail`, `gmail-2`, … A new account takes over
the sign-in of an address Cloud Calendar or Cloud Contacts has and Cloudmail doesn't yet, one
address at a time; with none left, the browser opens for you to choose the account.
`--address you@example.com` says which address a new account is for, and `--browser` signs in in
the browser whatever the other apps have. When the other apps are signed in to several addresses,
the Gmail button asks which one, or "Another account…" for the browser, and the command line takes
the first and names the others. The same address can't be linked twice.
While Cloudmail's Google app awaits Google's verification, Google shows **"Google hasn't verified
this app"**: choose **Advanced**, then **Go to Cloudmail**. The sign-in is kept in Cloudmail's own
directory (`~/.config/cloudmail/gws/gmail`; one taken from another Cloud app is a copy there, so
removing the account in one app leaves the others signed in), apart from any `gws` you use yourself, which it never
reads or changes. A second Gmail account links with `cloudmail account add gmail --name work`.

| In Cloudmail | Your worker | Gmail |
|---|---|---|
| Inbox | Inbox | Inbox (unread = Gmail's unread) |
| Archive (`e`) | Archive | Gmail's archive: the thread leaves the Inbox, `i` brings it back |
| Screener | Screener | your Screener decides (see [One Screener](#one-screener-for-gmail-and-icloud-mail)) |
| Sent | Sent | Sent |
| Drafts | the worker's drafts | Gmail's Drafts: written from your Gmail address or a send-as alias, or as a reply to a Gmail thread (threaded there). A change saves the draft whole again, files included; a draft written in Gmail keeps its formatting unless the change gives a new text, which is plain, and one that shows a picture in its text is not changed here (the picture would be dropped) |
| Search | full-text search | Gmail search (its own syntax works: `from:ana has:attachment`); the refinements become its operators (`from:`, `to:`, `subject:`, `"…"`, `{a b}`, `-word`, `after:`/`before:`, `has:attachment`, `filename:`) |

Gmail threads carry a small **Gmail** tag. Reading, replying (threaded in Gmail, from your Gmail
address), writing from your Gmail address or a verified send-as alias (pick it in From), marking
read/unread, archiving, attachments and `cloudmail raw` all go through `gws`; Gmail's IDs start with
`gmail:`. Gmail's categories and labels aren't shown separately: everything in Gmail's Inbox,
Promotions and Social included, is in the Inbox.

**Forwarding.** If your worker forwards to your Gmail address, or Gmail forwards into your worker,
Gmail's copy is hidden: Gmail gives out Message-IDs, so a copy is matched exactly, message for
message, however long after the original it arrived.

**If Gmail is unavailable** (gws not installed, signed out, offline), your own mail loads as usual and
one line says what's wrong. When a sign-in has expired or been revoked (Gmail or HEY), the app shows a
**Sign in** button next to that line and sends one desktop notification; from a terminal,
`cloudmail account login gmail` (or `hey`) signs in again. Each listing reads Gmail's threads one `gws` run at a time (a
few in parallel, 100 at most per list, and only changed threads again), so the first Gmail load
takes a moment; your own mail doesn't wait for it.

## iCloud Mail

iCloud Mail can sit next to your mail the same way. Cloudmail reaches it the way icloud.com's own
Mail does, through its web services, with the iCloud sign-in that
[icloud-session](https://github.com/ferdousbhai/icloud-for-omarchy) keeps for every app on the
computer (it comes with icloud-for-omarchy). There's no password to give Cloudmail and no IMAP;
icloud-session's own window handles Apple's sign-in and two-factor prompts.

```sh
cloudmail account add icloud      # opens icloud-session's sign-in window if you aren't signed in
cloudmail account list
cloudmail account remove icloud   # unlink; icloud-session stays signed in for your other apps
```

Your addresses, aliases and custom-domain addresses come from iCloud Mail's own settings, and you
write as the name shown there, else your iCloud account's name.

| In Cloudmail | Your worker | iCloud Mail |
|---|---|---|
| Inbox | Inbox | Inbox (unread = not yet read in Mail) |
| Archive (`e`) | Archive | the Archive mailbox; `i` brings a thread back |
| Screener | Screener | your Screener decides (below) |
| Sent | Sent | Sent Messages |
| Drafts | the worker's drafts | the Drafts mailbox: written from one of your iCloud addresses, or as a reply to an iCloud thread. A change saves the draft again under a new ID, as icloud.com does; one written in iCloud Mail keeps its formatting unless the change gives a new text, which is plain, and one that shows a picture in its text is not changed here. Deleting one moves it to Deleted Messages; iCloud moves a conversation's drafts together, so one of two drafts answering the same thread is refused rather than take the other with it |
| Search | full-text search | iCloud's own search of the Inbox, Archive and Sent Messages, one text in one field a request (anywhere, sender, recipient, subject): several refinements are several requests, a thread found by all; `--exact` finds its words in any order; an attachment's kind is read from each thread |

iCloud threads carry a small **iCloud** tag; their IDs start with `icloud:`. Reading, replying
(threaded), writing from any of your iCloud addresses, attachments, marking read/unread, archiving
and `cloudmail raw` all go through iCloud. Listing and `cloudmail thread read` never mark mail read;
opening a thread in the app does, as in Mail.

**If iCloud is unavailable** (offline, signed out, or icloud-session's keyring locked), your own
mail loads as usual and one line says what's wrong. `cloudmail account login icloud`, or the app's
**Sign in** button, opens icloud-session's sign-in window.

## One Screener for Gmail and iCloud Mail

Gmail and iCloud Mail have no Screener, so Cloudmail gives them one, and keeps its decisions in each
account itself, on Google's and Apple's servers. Every computer you use Cloudmail on, admin or
invited, with a worker or without, sees the same decisions, and a "no" works on your phone too.

- **Gmail:** two lists of senders in Gmail filters. Blocked: their mail skips the Inbox (Gmail
  archives it as it arrives). Screened in: "never send to Spam". Each of Cloudmail's filters adds a
  hidden label, `Cloudmail/Blocked` or `Cloudmail/Screened in`, which is how Cloudmail tells them
  from yours; your own filters are never changed. Filters need one more permission than reading
  mail (`gmail.settings.basic`), so a Gmail account linked before this asks you to sign in again
  (`cloudmail account login gmail`).
- **iCloud Mail:** the same two lists as rules, the kind icloud.com's Mail settings show, named
  `Cloudmail Screener: blocked 1`, `Cloudmail Screener: approved 1`, …. Blocked: moved to Archive
  as it arrives. Screened in: filed under the Personal category. Your own rules are never changed.
- Long lists are spread over several filters or rules (iCloud takes up to 500 addresses in one).

What a decision does:

- Mail from someone with no decision yet waits in the Screener and stays out of your Inbox.
- Yes: their mail is in your Inbox from then on, in every account.
- No: their later mail skips the account's Inbox on the server, their threads in its Inbox are
  archived now, and Cloudmail leaves them out of everything but Archive and Sent.
- A decision goes to every account Cloudmail screens, and to your worker's Screener too (which
  decides its own mail as it arrives). `cloudmail senders` lists every decision and where it is
  kept, and marks a sender the places disagree on (`--disagreeing` lists just those).
- Linking an account screens in the people it already corresponds with (its Inbox's senders and
  whoever its sent mail went to), and whoever you write to is screened in, as your worker does for
  its own mail. A no is never undone by linking.
- The first time Cloudmail screens an account, it starts its lists with your own addresses and,
  with a worker, the decisions your worker already had (from before they lived in the accounts).
- Gmail and iCloud Mail mail is screened by its From address alone (Cloudflare's DMARC check is
  only for mail your worker receives). One-off bounce addresses with more than 64 characters
  before the @ (the email standard's limit) aren't kept on the lists, as iCloud refuses them and
  no later mail comes from them; `cloudmail senders` leaves them out too.
