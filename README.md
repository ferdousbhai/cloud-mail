# Cloudmail

Email for people and organizations on their own domains, run entirely from their own Cloudflare
account. It has a HEY-style **Screener**, a fast
native Linux app, and a CLI that AI agents can drive without any special setup.

**Screened email · native Linux app · agent-friendly CLI · no mail server.**

No command line? [![Deploy to Cloudflare](https://deploy.workers.cloudflare.com/button)](https://deploy.workers.cloudflare.com/?url=https://github.com/ferdousbhai/cloud-mail/tree/main/worker)
gives you your own Cloudmail on your own Cloudflare account, set up from its own page and read in the browser
([how](docs/deploy.md)).

<sub>Not affiliated with [maillab/cloud-mail](https://github.com/maillab/cloud-mail) ("Cloud Mail")
or [CloudMailin](https://www.cloudmailin.com). Different projects that happen to have similar names.</sub>

<p align="center">
  <img src="docs/images/cloudmail-inbox.webp" alt="Cloudmail in the Tokyo Night theme: the sidebar, an inbox of four conversations, and an open receipt" width="49%">
  <img src="docs/images/cloudmail-screener.webp" alt="The Screener: two new senders, each with Yes and No" width="49%">
</p>

## Who it's for

- You own a domain and want its mail out of Google Workspace, Fastmail and the like, without
  running Postfix on a server. Its DNS doesn't have to be on Cloudflare yet: setup moves it.
- You're on Omarchy or another Arch Linux desktop and want a keyboard-first mail app that
  follows your theme. The CLI runs on other Linux systems too.
- You want an inbox your scripts or your local AI agent can read and answer through a plain
  CLI.
- You like HEY's Screener and want it on your own domain, in your own account.
- Someone close to you, like a partner or a colleague, wants the same for their domains. You run it
  and invite them; they install the app and connect with a link, with no Cloudflare account of
  their own.

## How it works

```
sender ─SMTP─▶ Email Routing ─▶ Worker email() ─▶ D1 (threads, messages, search) + R2 (raw mail, attachments)
cloudmail / its app ─HTTPS + token─▶ Worker /api/* ─▶ Email Service (outgoing mail)
```

- **Receive** with Cloudflare Email Routing, **send** with Cloudflare Email Service. No mail server,
  no IMAP, nothing to patch.
- **Your data stays in your account**: messages in D1 (with full-text search), raw `.eml` files and
  attachments in R2. Nothing goes through a service I run.
- **The Screener**: the first email from someone new waits for a yes or no. Yes, and their mail goes
  to your Inbox from then on. No, and you never hear from them again. People you email are screened
  in automatically. If the sender's domain didn't authenticate a message (DMARC, or aligned
  DKIM/SPF when the domain has no DMARC policy), that message can't ride on an earlier approval.
  More: [docs/screening.md](docs/screening.md).
- **Several domains, one inbox.** Personal addresses are screened. Role addresses like `support@`
  deliver straight to the Inbox. Replies go out from the address the mail was sent to.
- **Inbox and Archive**, that's it. A reply on an archived thread brings it back. Delete removes a
  thread for good. A reply from a client that drops the threading headers still joins its conversation by
  subject, if the conversation is less than a week old and the sender is in it; mail from lists and machines never does.
- **Privacy by default**: remote images and tracking pixels stay blocked until you ask for them.
- **One admin, a few people.** Whoever deploys it is the admin and can invite others to read their
  own mail on it; each person sees only their own mailboxes, Screener and settings. A mailbox like `support@` can be
  shared: each member gets their own copy of its mail and may answer from it.

| Path | What |
|---|---|
| `worker/` | Cloudflare Worker (TypeScript): inbound handler, Screener, JSON API |
| `crates/cloudmail` | `cloudmail` CLI |
| `crates/cloudmail-gtk` | the desktop app (GTK4 + WebKitGTK), started by `cloudmail open`; it follows Omarchy's theme and language if present |
| `crates/cloudmail-api` | Rust API client shared by both |
| `docs/API.md` | HTTP API reference |

## What you need

To run it (the admin):

- A domain. If its DNS isn't on Cloudflare yet, setup adds it to your account and tells you the two
  nameservers to set where you registered it.
- A Cloudflare account (setup's browser login offers to create one). Receiving works on the free plan. To send to anyone you need the Workers
  Paid plan (about $5/month, with 3,000 emails/month included).
- For the desktop app: Omarchy or another Arch Linux desktop (x86_64 and aarch64 packages), or
  GTK 4.16+ and WebKitGTK 6.0 if you build it yourself.
- A keyring (GNOME Keyring, KeePassXC or any other Secret Service): Cloudmail keeps its API token
  there and nowhere else. Omarchy and most Linux desktops have one.
- Node.js/npm on the machine where you run `cloudmail setup`. It deploys the worker with
  Cloudflare's `cf` CLI.

Invited to someone's? You only need the app (or just the CLI) and a keyring, then
[connect](#share-it-with-someone): no Cloudflare account, domain setup or Node.js.

## Install

**Omarchy or any Arch Linux (x86_64 and aarch64):**

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/cloud-mail/releases/download/v0.10.1/install.sh &&
  echo "9a8a1ce20b906b8534e525d9f71d47bfef9b48bd3e035e516f7de9512413f724  $f" | sha256sum -c && bash "$f"'
```

Root downloads the installer to a file of its own, checks it is the file this page was written for
(its SHA-256), and runs that same file, so nothing unchecked runs as root, and nothing can change it in
between. Run from a terminal, it ends by starting `cloudmail init` (as you, not root), which asks
[what to set up](#get-started). This trusts Cloudmail's package-signing key (checked against the pinned fingerprint
`52130299581DAD685226900CA89CA1A6A1E74251`), adds the signed pacman repository for your
architecture (`[cloudmail]` on x86_64, `[cloudmail-aarch64]` on ARM), and installs `cloudmail` and
`npm`. On Omarchy it also adds a hook so the repository survives `omarchy refresh pacman`. Run again
on a computer that already has Cloudmail, it brings it up to the newest version. It also installs
Cloudmail's [agent skill](skills/cloudmail/SKILL.md) for your coding agents (`cloudmail skill remove`
takes it out). Updates arrive with `omarchy update` (or `pacman -Syu`). The script is
[`packaging/repo/install.sh`](packaging/repo/install.sh), if you'd rather read it first or do the
same steps by hand:

```sh
repo=cloudmail; [ "$(uname -m)" = aarch64 ] && repo=cloudmail-aarch64
release=https://github.com/ferdousbhai/cloud-mail/releases/latest/download
curl -fsSLO "$release/$repo-signing-key.asc"
gpg --show-keys "$repo-signing-key.asc"       # must show 52130299581DAD685226900CA89CA1A6A1E74251
sudo pacman-key --add "$repo-signing-key.asc"
sudo pacman-key --lsign-key 52130299581DAD685226900CA89CA1A6A1E74251
printf '[%s]\nSigLevel = Required DatabaseRequired\nServer = %s\n' "$repo" "$release" \
  | sudo tee "/etc/pacman.d/$repo.conf"
echo "Include = /etc/pacman.d/$repo.conf" | sudo tee -a /etc/pacman.conf
sudo pacman -Syu cloudmail npm                # on Omarchy: omarchy pkg add cloudmail npm
```

Cloudmail is also on its way into Omarchy's own repository and *Install › Service* menu
([omarchy-pkgs#724](https://github.com/omacom/omarchy-pkgs/pull/724),
[omarchy#13763](https://github.com/omacom/omarchy/pull/13763)). Until those are merged, use the
commands above.

**Just the CLI, on other Linux systems:** each release since v0.6.1 has prebuilt `cloudmail`
archives attached (x86_64 and aarch64, statically linked), with a `SHA256SUMS` file. Each archive
holds the `cloudmail` binary and the `worker/` source that `cloudmail setup` deploys. Put the
binary on your `PATH` and keep the unpacked folder: run `cloudmail setup` from inside it (it
deploys the `worker/` it finds there), or pass `--worker-dir path/to/worker`.

With Rust installed you can build the CLI instead. Run `cloudmail setup` from a clone, because
that's where `worker/` lives:

```sh
cargo install --locked --git https://github.com/ferdousbhai/cloud-mail cloudmail
```

### From source

You need Rust **1.89 or newer** for the CLI and **1.95 or newer** for the desktop app, plus
Node.js. The desktop app also needs GTK 4.16 or newer and WebKitGTK 6.0 (`./install.sh` installs
them on Arch; Debian 13: `apt install libgtk-4-dev libwebkitgtk-6.0-dev`).

```sh
git clone https://github.com/ferdousbhai/cloud-mail && cd cloud-mail
./install.sh                    # installs cloudmail (alias: cmail) to ~/.local/bin, and the app for `cloudmail open`
# CLOUDMAIL_NO_GTK=1 ./install.sh   # CLI only
```

## Get started

```sh
cloudmail init
```

One command for either way in, asking in turn (Enter skips the first):

1. **Invited?** Paste the link someone sent you ([more](#share-it-with-someone)).
2. **Your own domain?** Type the addresses to receive mail at, and it runs [setup](#set-it-up).

Both installers start it for you when run from a terminal (`CLOUDMAIL_NO_INIT=1` skips that).

**For agents and scripts**, it never prompts when piped. With no flags it changes nothing and reports
what's set up; flags do the rest in one go:

```sh
cloudmail init --json                                  # state, plus the next commands as breadcrumbs
cloudmail init --connect '<invite link>'
cloudmail init you@yourdomain.com --yes                # your own domains (as setup)
```

## Set it up

Setup is for the admin: the person whose Cloudflare account holds the domains. If someone invited
you, skip this section and run `cloudmail connect <the link they sent you>` instead
([more](#share-it-with-someone)); setup refuses to run for an invited user.

```sh
cloudmail setup you@yourdomain.com
```

`setup` logs you in to Cloudflare in your browser, deploys your mail service to your account
(a Worker, a D1 database and an R2 bucket), turns on receiving and sending for your domain, and
connects the app, keeping its API token in your keyring (GNOME Keyring, or any Secret Service).
Open **Cloudmail** from the app launcher.

- Several addresses and domains: `cloudmail setup you@a.com support@a.com:direct hello@b.com`.
  `:direct` skips the Screener (good for `support@`, `legal@`, …).
- A domain that isn't on your Cloudflare account yet is added, with its existing DNS records copied
  over so its website and current mail keep working. Setup then names the two nameservers to set
  where you registered it (and who that is), and at a terminal waits for the switch, usually a few
  minutes. Stop waiting with Ctrl-C if it's slow; running setup again picks up where it left off.
- If a domain already receives mail somewhere else (Google Workspace, Fastmail, …), setup tells you
  where and asks before moving it, because that replaces the domain's MX records.
- `--forward-to you@old.example` keeps a copy of everything going to your old inbox while you switch.
  Cloudflare emails that address a link to confirm it. Turn it off later with
  `cloudmail settings set forward-to ""`.
- `--dry-run` shows every step first. Running setup again is safe, and is how you update the
  worker after an upgrade: it deploys the new worker with everything it declares, such as the Durable Object
  that tells `cloudmail watch` of new mail.
- Sending adds SPF/DKIM records and a `p=reject` DMARC record to the domain. If another service
  sends mail as that domain, set it up with SPF/DKIM first.

Add addresses later with `cloudmail mailbox add sales@yourdomain.com --route`.

Each address can carry **reply notes**: how a reply from it should sound and end, and the answers you give again
and again (`cloudmail mailbox set support@yourdomain.com --reply-notes "Warm and brief. Sign off: The Support
Team. Refunds: within 14 days."`, or `--reply-notes - < notes.txt`). They come with every thread to that address
(`cloudmail thread read`), and the agent skill has an agent read and follow them before it drafts a reply. Nothing
adds them to a message by itself.

**For agents and scripts**, setup never prompts when output is piped. Give it a Cloudflare API token
instead of the browser login, and `--yes` to allow moving a domain's mail:

```sh
CLOUDFLARE_API_TOKEN=… cloudmail setup you@yourdomain.com --yes
```

Create the token under *My Profile › API Tokens* with these permissions:
**Account**: Workers Scripts, D1, Workers R2 Storage, Email Routing Addresses and Email Sending (all
Edit), Account Settings (Read); **Zone** (your mail domains): Email Routing Rules, Zone Settings and
DNS (Edit), Zone (Read). To let setup add a domain that isn't on Cloudflare yet, the token also needs
**Zone: Zone (Edit)** for all zones in the account. Piped, setup doesn't wait for the nameserver
switch: that route reports `pending` with the nameservers, and running setup again finishes it. If setup can't tell which account to use, add `--account <id>` (the Account
ID on your Cloudflare dashboard's home page).

## Use it

```sh
cloudmail open                # the desktop app, or "Cloudmail" in your app launcher
cloudmail open t_…            # the app at one thread, by its ID (a draft's ID opens it in the composer)
cloudmail                     # orientation and config status
cloudmail screener            # who's waiting
cloudmail screener approve alice@example.com
cloudmail inbox --unread
cloudmail thread read <id>
cloudmail reply <id> -m "Sounds good."
cloudmail forward <id> --to ann@example.com -m "FYI"   # the latest message, with its files; --all: the whole thread
cloudmail thread star <id>    # cloudmail starred lists them
cloudmail label create Travel; cloudmail label apply Travel <id>   # also: label list|rename|color|remove|delete|threads
cloudmail compose --to a@example.com --subject Invoice -m "Attached." --attach invoice.pdf
cloudmail draft create --to a@example.com --subject Invoice -m "Attached." --attach invoice.pdf   # saved, not sent
cloudmail draft list          # also: draft show|edit|send|delete <id>
cloudmail search invoice --from jane@example.com --date last_30_days --attachment pdfs
cloudmail watch --folder all  # new mail the moment it arrives (JSON lines when piped)
```

`cloudmail watch` is told by your worker the moment a message is stored, over a WebSocket the worker keeps for you
(a Durable Object, which costs nothing while it waits and is in Cloudflare's free plan). It reconnects by itself and
first prints whatever came while it was away. A worker set up before this is asked every `--interval` seconds (30
by default) instead, which `watch` says once; run `cloudmail setup` again to update it, and `watch` picks up the
push within ten minutes, or at once when started again.

`cloudmail search` takes words, refinements, or both: `--from`, `--to`, `--subject`, `--exact`, `--any`, `--none`,
`--date` (`last_7_days`, `last_30_days`, `last_90_days`, a year; or `--since`/`--before`), `--in inbox|archive|sent`
and `--attachment` (`any`, `images`, `pdfs`, `calendar_invites`, `documents`, `spreadsheets`, `presentations`,
`media`, `zip_files`), `--starred` and `--label <name>`. The refinements need a worker updated since they were added (run `cloudmail setup` again):
an older one is left out of a refined search, and the summary says so.

**Stars, labels and forwarding.** As in Gmail: a thread has a star or not, and any number of your own labels, each
with a colour (`cloudmail label create|rename|color|delete`, `label apply|remove <label> <thread id>…`). Neither
moves a thread: the Screener, Inbox and Archive (and the web client's Imbox, The Feed and Paper Trail) stay as they
are, and `cloudmail starred` and `cloudmail label threads <label>` list them wherever they are. `cloudmail forward`
sends a message on (a thread's latest, `--all` the whole thread, or one message by its `m_…` ID) with its attached
files, quoted the way Gmail does (*Forwarded message*, From, Date, Subject, To, Cc) under your note, from the
mailbox the thread came to (or `--from`); `--draft` keeps it as a draft instead. It carries the text and the files, not the HTML
layout. All three need a worker updated since they were added (`cloudmail setup` again; until then they say so).

**Drafts.** `cloudmail draft create` takes `compose`'s flags (or `--reply-to <thread id>` for a reply, addressed,
quoted and threaded as `reply` does) and saves the message instead of sending it; `draft show`, `draft edit` (only
what you name changes), `draft send` and `draft delete` do the rest. It is how an assistant prepares a message for
you to read, change and send. A draft is kept in your worker, which needs to have been updated since
drafts were added (run `cloudmail setup` again; until then the draft commands say so). In the app every draft is
under Drafts (`5`): Enter opens one in a compose window, where Send sends it and Discard deletes it, and a message
you close with Save draft goes there, with its attached files. A conversation with a reply waiting in Drafts says
*Draft* in the list, in the app and the browser (`has_draft` in the CLI's JSON).

Desktop keys (`?` or `F1` lists them in the app). The single keys do nothing while you type in the search field:

| Key | Does |
|---|---|
| `j / k` | Next / previous |
| `Enter / o` | Focus the message (scroll with arrows/space) |
| `e` | Archive |
| `i` | Move to Inbox |
| `#` | Delete |
| `u` | Toggle unread |
| `r` | Reply |
| `a` | Reply all |
| `f` | Forward |
| `F` | Forward the whole conversation |
| `s` | Star or unstar |
| `l` | Labels: check, uncheck or make one |
| `c` | Compose |
| `y / n` | Screener: let in / block |
| `L` | Load remote images |
| `R` | Refresh |
| `1 2 3 4 5 6` | Screener · Inbox · Archive · Sent · Drafts · Starred |
| `/` | Search (is:starred and label:name narrow it) |
| `Esc` | Clear search |
| `Enter` | Drafts: open the draft, to change, send or discard it |
| `Ctrl+Enter` | Send (in compose) |
| `Esc` | Close the draft (in compose; asks first when there is something to lose) |
| `Ctrl+W` | Close this window (a draft asks first) |
| `Ctrl+Q` | Quit (every draft asks first) |
| `? / F1` | These shortcuts (while typing: F1, and Ctrl+? in compose) |

Each label has its own entry in the sidebar, under the boxes, with its unread count; the pencil beside "Labels" renames,
recolours and deletes them. A forward opens as a draft with the quoted message and its files; closed untouched, the
draft goes again.

An archive, a move to the Inbox or a delete shows an Undo button for a few seconds. A message being written is also kept
on this computer while its window is open, and comes back the next time Cloudmail starts if it was neither sent, saved
to Drafts nor discarded (files attached in that window are not kept with it). Mail is checked for while Cloudmail's window is the active one, and
at once when you come back to it.

To open `mailto:` links in Cloudmail: `xdg-mime default cloudmail.desktop x-scheme-handler/mailto`.

`cloudmail open <id>` shows one item: a thread's ID (`t_…`)
opens the thread in the window, in the list it is on if that lists it and over the Inbox otherwise, and a draft's
ID (`d_…`) opens the draft in a compose window. The app is started
if it is not running, and its window brought forward if it is. A thread opened so is marked read, as one you click
is. Anything else but a `mailto:` link or `cloudmail:screener` is refused, and nothing opens.

The app speaks the language picked in Omarchy (Setup > Region > Language) and follows a change while it runs, reading
right to left where the language does; the mail itself is shown as it came. Only English is translated so far.

Upgrading from before 0.8: the app is now `cloudmail` to the desktop, as the command is (its `.desktop` file, icon and
window class were `com.ferdousbhai.Cloudmail`), and `cloudmail open` starts it in place of `cloudmail-gtk`. A
`mailto:` default that named the old `.desktop` file is moved to the new one the next time Cloudmail runs, and drafts,
settings and keyring entries are where they were. `cloudmail-gtk` is still installed and runs `cloudmail open`, so
a key binding that names it keeps working; a Hyprland window rule of your own that names `com.ferdousbhai.Cloudmail`
needs `cloudmail` instead.

## Web client

Your mail in a browser, on a computer or a phone, served by your own worker at a host of yours. The worker signs
people in itself: you with your Cloudflare account, everyone else with a Google account you gave them.

```sh
cloudmail web enable mail.yourdomain.com --dry-run   # what it would do
cloudmail web enable mail.yourdomain.com             # serves it there, deploys the worker, says how to sign in
cloudmail web enable mail.yourdomain.com mails.yourdomain.com   # at more than one host: the first is its address
cloudmail web cloudflare --client-id <ID>            # you sign in with Cloudflare, through your own OAuth client
cloudmail web google --client-id <ID> < secret.txt   # optional: others sign in with Google
cloudmail web allow sam@gmail.com sam                # that Google account opens sam's mail
cloudmail web status                                 # the host, how people sign in, and which Google accounts
```

**You** sign in with your Cloudflare account, through an OAuth client you make once in the Cloudflare dashboard (no
API makes one): *Manage Account* → *OAuth clients* → *Create client*, with response types *Code* and *ID Token*, grant
type *Authorization Code*, token endpoint authentication *None (PKCE)*, redirect URL
`https://mail.yourdomain.com/auth/callback` and the scope *User Details Read*, which sign-in asks for (Cloudflare's
consent page fails on a sign-in that asks for no permission). `web enable` prints these steps until it's done; with
more than one host, the client lists each host's redirect URL. `cloudmail web cloudflare --client-id <ID>` then
records it, and records the Cloudflare user `cf` is signed in as (from Cloudflare's `/user`): an id token from that
client whose subject is anyone else is refused, the page says which user it was, and the worker logs it. A client made
in the dashboard is private to your account: only its members can sign in through it at all.

**Everyone else** signs in with Google, through a Google OAuth client of yours (a *Web application*, its authorized
redirect URI `https://mail.yourdomain.com/auth/callback`): `cloudmail web google --client-id <ID>` reads its secret
from stdin and keeps it as the Worker secret `GOOGLE_CLIENT_SECRET`, never in D1, a command line or a log
(`--remove` turns it off). Each Google account opens the mail of the user `cloudmail web allow <email> <user>` gave it
to; Google must have verified the address.

The worker checks every id token itself (RS256 against the provider's published keys, its issuer, your client as its
audience, its expiry and the nonce of that sign-in, with PKCE and a state for the code), then gives the browser a
session for a day: an `HttpOnly`, `Secure`, `SameSite=Lax` `__Host-` cookie signed with a key the worker made for
itself, naming a session kept in D1. *Sign out* ends it in the worker; so do `cloudmail user revoke`, `web remove`
of that Google account, and a change to the Cloudflare user recorded for you. Nothing runs in front of the host:
`web enable` deletes the Cloudflare Access application and policy an older cloudmail put there, and says so. Run
without a browser login, the token needs **Zone**: Workers Routes (Edit) for the host's zone, **User**: User Details
(Read) for `web cloudflare`, and, to take away what an older cloudmail made, **Account**: Access: Apps and Policies
(Edit).

What it has, from HEY and Gmail:

- **The Screener** decides who reaches you, and where: *Yes* into the **Imbox**, **The Feed** (newsletters, read
  like a paper) or the **Paper Trail** (receipts), or *No*. A sender's place can be changed from any thread.
- The Imbox shows *New for you* above *Previously seen*. **Reply Later** and **Set Aside** piles sit under it;
  **snooze** brings a thread back at a time you pick, or sooner when someone writes.
- Threads that fold read messages away, search with Gmail's words (`from:`, `to:`, `subject:`, `has:attachment`,
  `before:`, `after:`, `older_than:7d`, `is:unread`, `is:starred`, `label:travel`, `in:sent`, `"a phrase"`, `-word`),
  and the desktop app's keys (`j`/`k`, `e` done, `r` reply, `a` reply all, `c` compose, `/` search, `?` for all of
  them).
- Gmail's **stars** (`*`, and a *Starred* box, `8`), **labels** with colours (`t` puts them on a thread or makes a
  new one; each has its own box in the sidebar, where right-click or *Edit* renames, recolours or deletes it) and
  **Forward** (`f` the latest message, `F` the whole thread, with its files), sent with the same undo as any message.
  `s` and `l` stay Set Aside and Reply Later here, as in HEY; in the desktop app, which has neither, they are star and
  labels.
- **Undo send**: a message waits ten seconds on the worker before it goes, and *Undo* brings it back to the
  composer. Drafts save as you type; replies come from the address the mail was sent to; attachments by picker or
  drag and drop, and opened in place (images, PDF, text) or downloaded.
- Remote images stay blocked until you ask (`L`); mail HTML is cleaned on the worker and shown in a sandboxed frame
  that runs no scripts. The page loads nothing from anywhere else, has a strict Content Security Policy and no
  analytics.
- New mail appears the moment it's stored (the same push as `cloudmail watch`), and on focus otherwise.
- Installable from the browser (on a phone: *Add to Home Screen*). Its service worker keeps only the page itself
  offline, never mail.

## Bar widget

Cloudmail in [Omarchy](https://omarchy.org)'s bar: a letter with the number of unread threads in your
Inbox, lit in the bar's active colour when there is unread mail or a sender waiting in the Screener,
plain when there is neither, and dimmed with the letter struck through until an account is set up.

<p align="center">
  <img src="preview.png" alt="Cloudmail in the bar, a letter and the number 3, and the card under it: 3 unread, 1 sender waiting, then three threads as sender and subject, and the button Open Screener" width="400">
</p>

A click drops a card from the bar, as Omarchy's own widgets do. It says in one line how things
stand ("3 unread, 1 sender waiting"), then lists the six newest unread threads, each as who wrote
and the subject, and counts the rest. A click on a thread opens the app, so "Open Cloudmail" is there
only when no thread is listed; "Open Screener" is there when someone is waiting. The card shows senders and subjects only, never
what a message says, and nothing in it marks mail read, archives it or screens a sender.

```sh
omarchy plugin add https://github.com/ferdousbhai/cloud-mail.git --enable   # add it to the bar
omarchy plugin update ferdousbhai.cloudmail                                 # update it
omarchy plugin remove ferdousbhai.cloudmail                                 # remove it
```

After an update the bar may keep running the previous version: the Omarchy shell (up to at least 4.6.0rc2) re-creates an updated plugin from code it loaded earlier ([omacom/omarchy#21053](https://github.com/omacom/omarchy/issues/21053)). If it looks or behaves unchanged, run `omarchy restart shell` once; turning the plugin off and on is not enough.

It needs the `cloudmail` package ([Install](#install)) and an account set up in it; the widget is
not part of the package. It reaches nothing itself: it runs `cloudmail inbox --unread` and
`cloudmail screener`, which read your mail as the app does, when the bar starts, every fifteen minutes
after that, and when you open the card. With no account set up it asks only when you open the
card. If a look fails (you are offline, a sign-in ran out) it says so, dimmed, and keeps what it
last knew. "Open Screener" opens the app at the Screener from version 0.8.4; before that it
opens the app where it was.

## Share it with someone

Someone whose domains are in your Cloudflare account can read and send their own mail through your
deployment, without a Cloudflare login or a deployment of their own. You do the Cloudflare side:

```sh
cloudmail user invite sam --mailbox sam@theirdomain.com          # creates their mailbox, prints a one-time link (7 days)
cloudmail mailbox add sam@theirdomain.com --user sam --route     # points the address at your worker
cloudmail settings set forward-to sam@oldinbox.com --user sam    # optional: a copy to their old inbox while they switch
```

Invite first, then route, so their mail never lands in yours. The routing step asks before taking
an address from an existing forward or worker, like setup does. The link is a credential: send it to
them only.

**They** [install Cloudmail](#install) (they don't run `setup`) and connect once:

```sh
cloudmail connect 'https://cloudmail.<you>.workers.dev/invite/inv_…'
```

Then they open Cloudmail from the app launcher. They get their own token (in their keyring),
mailboxes, Screener and settings, and see only their own mail; you see only yours. Upgrades stay with
you: re-running `cloudmail setup` updates the worker for everyone.

- `cloudmail user list` shows who's connected.
- `cloudmail user invite sam` again gives a new link (an expired one, or another machine of theirs);
  the machines they already use stay signed in.
- Anyone adds their own machines, you included: `cloudmail machine add` on one that's signed in prints
  a one-time link, and `cloudmail connect <link>` on the other signs it in with a token of its own.
  Nothing is copied between them and none is signed out; `cloudmail machine list` shows them and
  `cloudmail machine remove <id>` signs one out. With no signed-in machine at hand, `cloudmail setup`
  on the new one (logged in to Cloudflare) adds its token the same way.
- `cloudmail user revoke sam` signs them out (their mail stays; `--purge` deletes it, and you remove
  their addresses' routing).
- Everyone may send at most 50 messages an hour and 300 a day, you included, so a runaway script or a lost
  token can't send much from your domains before you notice. `cloudmail user limit sam` shows someone's limits,
  `cloudmail user limit sam --per-hour 20 --per-day 100` changes them (`0` stops their sending, `--reset` is
  the default again), and `cloudmail user limit owner …` is yours. A send over a limit is refused and says when
  sending works again; a message waiting out its undo window goes back to Drafts, saying why.
- `cloudmail mailbox share support@yourdomain.com sam` shares a mailbox: sam gets their own copy of its mail from
  then on (their own Screener decisions, labels and read state) and may send from it, and whatever one of you sends
  from it shows in the others' copy of the thread. `cloudmail mailbox list --all` shows who shares each;
  `cloudmail mailbox unshare support@yourdomain.com sam` takes sam off (what they have stays theirs).
- They should know that, as the Cloudflare account's owner, you can read their mail in D1 and R2.

In the app, **People** in the sidebar (shown only to you, the admin) does the same: lists who's on
your worker and whether they've connected, invites someone and copies their link or `connect`
command, makes a new link, adds an address, sets their copy-to address, and signs them out or
removes them. Routing an address still takes `cloudmail mailbox add … --route`.

## For AI agents

The CLI is its own documentation. When output is piped, every command prints a JSON envelope
(`ok`, `data`, `summary`, `breadcrumbs` suggesting next commands), and nothing ever prompts. A command
exits 0 on success and 1 on any failure, with the error on stderr: JSON with a stable `code` and `kind`
(`usage`, `auth`, `not_found`, `unavailable`, `other`) when piped.

```sh
cloudmail skill install       # install the agent skill (setup, inviting people, daily use) for
                              # Claude Code, Codex and other agents reading ~/.agents/skills
cloudmail skill remove        # remove it again
cloudmail agent-guide         # concepts, output format, errors, workflows
cloudmail help output         # one part of it: also exit-codes, environment
cloudmail commands --json     # every command, flag and example
```

The skill ([skills/cloudmail/SKILL.md](skills/cloudmail/SKILL.md)) walks an agent through setting
up all your domains with the Cloudflare CLI (or connecting with an invite), inviting others,
and using the CLI, in about 2,000 tokens. The installed copy is
refreshed automatically when a new cloudmail runs, and only a copy cloudmail wrote (marked
`.managed-by-cloudmail`) is ever changed or removed.

### From claude.ai and other apps (MCP)

An agent that can't run `cloudmail`, such as claude.ai and Claude's phone apps, uses your mail through MCP instead:
your worker is also a remote MCP server, at the web client's host. Set up the [web client](#web-client) first (the
app signs you in through it), then in claude.ai: *Settings* → *Connectors* → *Add custom connector*, with the URL

```text
https://<your web host>/mcp
```

and nothing in the advanced settings (the app registers itself). *Connect* opens your web client's sign-in, then a
page naming the app, the site it goes back to, whose mail it gets and what it may do; *Allow* sends you back. A
connector added on claude.ai is in Claude's phone apps too. Anyone you gave the web client to (`cloudmail web allow`)
connects their own mail the same way.

Its tools list threads by folder (Imbox, The Feed, Paper Trail, Screener, Reply Later, Set Aside, Sent, Drafts,
Archive, Starred) or label, search, read a thread with its mailbox's reply notes, mark read, archive or move back,
star, label, put on a pile, screen senders in or out, and write, change, discard and send drafts (replies and forwards
too) or send a new message. Sending counts against the person's sending limit. Nothing deletes mail (only a draft
the agent discards), attachments are listed but not read or added, and nothing of the admin's (people, mailboxes,
settings) is there.

```sh
cloudmail mcp list            # the apps you let in, when each last used your mail, and the URL to connect another
cloudmail mcp revoke <id>     # disconnect one: its tokens stop working at once
```

`cloudmail user revoke` disconnects all of that person's apps. An app that takes a header instead of signing in may
send a machine's token (`Authorization: Bearer …`, from `cloudmail config show --show-token`); it opens that person's
mail the same way.

## Limitations

What it doesn't do (yet), so you know before you move a domain:

- **Only mail on domains you own.** HEY, Gmail and iCloud Mail are not shown or sent from here: use
  [`hey`](https://github.com/basecamp/hey-cli) (HEY's own CLI),
  [`gwscli`](https://developers.google.com/workspace/guides/workspace-cli) (Google's Workspace CLI) and
  [iCloud for Omarchy](https://github.com/ferdousbhai/icloud-for-omarchy)'s `icloud` for those.
- **Linux only.** The desktop app (GTK4 + WebKitGTK) is packaged for Arch/Omarchy on x86_64 and
  aarch64; the CLI runs on other Linux systems too. Both keep their token in a Secret Service
  keyring, which macOS and Windows don't have.
- **No mobile app.** On a phone, use the [web client](#web-client) (it installs to the home screen), Claude's app
  with [the MCP connector](#from-claudeai-and-other-apps-mcp), or `--forward-to` a copy to an inbox you already use
  there. The web client needs a host on one of your domains and an
  OAuth client you make in the Cloudflare dashboard; people other than you need a Google account.
- **Sending needs Cloudflare's Workers Paid plan** (about $5/month, 3,000 emails/month included,
  then $0.35 per 1,000). Receiving works on the free plan, and so does `cloudmail watch`'s push (its Durable
  Object keeps its data in SQLite, the kind the free plan has: 100,000 requests a day, which a few people's mail
  is far from).
- **Cloudflare's Email Sending is still in beta.** One outgoing message can be at most 5 MiB
  once encoded, which leaves about 3.5 MiB for attachments. Messages to at most 50 recipients.
- **No import of existing mail.** Cloudmail starts from the mail that arrives after setup.
- **A few people, not an organization.** You can invite someone to read their own mail on your
  deployment ([Share it](#share-it-with-someone)) and share a mailbox among several of you, but you're the admin of
  their mail, and there are no roles or groups. A shared mailbox's new member gets its mail from then on, not what
  came before.
- **It's young.** The first release was on 29 September 2026.

## How it compares

- **[cloudflare/agentic-inbox](https://github.com/cloudflare/agentic-inbox)** is Cloudflare's own
  self-hosted email client on the same platform: a web app with a built-in AI agent (Workers AI),
  one Durable Object per mailbox, and Cloudflare Access for sign-in. It has a deploy button, but
  you turn on Email Routing and Email Service yourself in the dashboard. Cloudmail is a native
  desktop app and CLI instead of a web app. It has the Screener. `cloudmail setup` does the routing,
  sending and DNS for you. And rather than build an agent in, it gives a CLI to whichever agent
  you already use.
- **[maillab/cloud-mail](https://github.com/maillab/cloud-mail)** ("Cloud Mail") is a separate
  project: a responsive web mail service on Cloudflare Workers, with multiple users and admin
  roles, sending through Resend, and a live demo. Pick it if you need a browser or phone UI, or
  accounts for many people. Cloudmail is for your mail across several domains, plus a few people you
  invite, with a Screener and a native app.
- **HEY** is where the Screener idea comes from. HEY is hosted. Cloudmail runs on your domain in
  your Cloudflare account.

## Security notes

- Each person has their own bearer token, kept in their keyring (the Secret Service) and nowhere
  else; a config.toml from an older version has its token moved there on first use. Without a
  keyring, Cloudmail stops and says so rather than keep it in a file. The first machine's token
  is the worker's `API_TOKEN` secret. Every other machine's token (the admin's later ones and invited
  people's) and one-time invite codes are stored on the worker only as SHA-256 hashes, and every API call answers for its token's user only.
- Message HTML is untrusted. The desktop app renders it with JavaScript disabled, remote loads
  blocked and links opened in your browser. The web client has the worker strip scripts, handlers, forms and
  frames from it and shows it in a sandboxed frame under its own Content Security Policy, with remote images off
  until asked.
- The web client lets in nobody but you, signed in to your Cloudflare account through your own private OAuth client,
  and the Google accounts you gave to someone with `web allow`: the worker verifies each sign-in's id token itself
  (signature, issuer, audience, expiry, nonce; PKCE and state for the code), and a session is a signed cookie naming
  a row in D1 that sign-out, `user revoke` and `web remove` delete. A mailbox's address signs nobody in. Its writes
  need a same-origin request with a header a form can't send.
- An app connected through MCP gets one person's mail and no admin powers. It signs in by OAuth 2.1 on the web
  client's host, which the worker runs itself: an app registers its redirect URIs (matched exactly), the person signs
  in to the web client and allows it on a page that runs no script, and the app trades a two-minute, single-use code
  with its PKCE (S256) verifier for an access token (an hour) and a refresh token (30 days, replaced each time it is
  used). A code or refresh token used twice ends the connection. Every code and token is random, kept only as a
  SHA-256 hash, and ended by `cloudmail mcp revoke` and `user revoke`. Mail is untrusted input to the agent too: the
  server tells it so, and to draft unless asked to send.
- Screening trusts the `From` address only when its domain authenticated the message: DMARC, or,
  for domains without a DMARC policy, DKIM or SPF aligned with the From domain (the same test DMARC
  applies). Mail from a domain with no working SPF or DKIM therefore waits in the Screener each time.
- Mail that can't be parsed or stored is never bounced: the raw message is kept in R2 under `failed/`.

## Contributing

Development setup, tests and how releases are cut:
[CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT

## Optional Recall search

Enter `~ QUERY` in the mail search field. Recall ranks the currently loaded thread subjects, senders, and snippets; it does not search the whole archive or fetch message bodies.

Recall is an optional extra. Normal operation never contacts it. Missing, incompatible, busy, or warming-up Recall leaves the existing server text search available. Requests run in the background with a bounded wait. This project does not install Recall, download embedding weights, or start its own model runtime. When enabled, the owner-local Recall service owns one shared model cache and inference worker; records stay on this machine.
