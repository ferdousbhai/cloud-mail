# cloudmail API

Base URL: the Worker URL (e.g. `https://cloudmail.<subdomain>.workers.dev`).
Every `/api/*` request except `POST /api/connect` needs `Authorization: Bearer <token>`. JSON in, JSON
out. Timestamps are Unix milliseconds. Errors: `{ "error": "message" }` with a 4xx/5xx status.

## Users

One worker can hold several people's mail. The worker's `API_TOKEN` secret signs in as the admin, user
`owner`, who has everything from before users existed. The admin invites others; each sees only their
own mailboxes, threads, screening decisions and settings. Every machine has a token of its own (stored
here as a SHA-256 hash): an invite adds one for the machine that redeems it, and anyone adds more
machines of their own with `POST /api/machines`, the admin included, so the secret never has to be
copied or rotated for a second computer. Every endpoint below
answers for the token's user, and someone else's thread, message or attachment is a 404. Incoming mail
belongs to the members of the mailbox it was sent to (the admin's when the address has no mailbox). Mail to
two users is stored once for each, and a reply only joins its own user's threads.

A mailbox can be shared: it has one member or several (`POST /api/mailboxes/:email/members`). Each member gets their
own copy of its mail, with their own screening decisions, labels, stars and read state, and may send from it. A
message one member sends from it is also kept in each other member's copy of the thread (found by the Message-IDs it
refers to; else a thread of its own in their Archive). Its recipients are screened in for the member who sent it
alone: each member's Screener is theirs to decide. A new member gets the mail that comes after; one taken off keeps
what they had.

An invite works once, for 7 days; redeeming it adds a new token for that machine without signing out
the user's other machines. The admin can read every user's mail in D1 and R2: users keep their mail
apart from each other, not from the Cloudflare account's owner.

## Model

Mail is grouped into **threads**. A thread has one `folder`:

- `screener` – first message from a sender you haven't decided on yet
- `inbox`
- `archive`
- `blocked` – from a blocked sender (kept so a mistake can be undone; not shown in normal UI)

Sent mail is stored as messages with `outgoing: true` inside its thread; the "Sent" view is a
query, not a folder. Threads from approved senders land in `inbox`; an incoming message on an archived
thread moves it back to `inbox` (your own replies leave the thread where it is, and a new conversation
you start is created in `archive` until someone replies).

Senders are screened by lowercase address, only on mailboxes configured with `screen: true`; mail to
direct mailboxes (e.g. `support@example.org`) from unknown senders goes straight to `inbox`.
A message is **verified** when its From domain authenticated it: DMARC passed, or (the domain publishes no
DMARC policy) DKIM passed for that organizational domain or SPF passed for an envelope sender on it. A
DMARC result other than pass or none is never verified. Unverified mail can't use an approval.
A reply only joins an existing thread (by In-Reply-To/References) when its sender is trusted (approved,
or anyone not blocked on a direct mailbox, and verified) and the thread is either their own or
already in your Inbox/Archive. A sender still in the Screener keeps adding to their own Screener thread.
Anything else starts a new thread, so no mail hides inside another sender's Screener or Blocked thread.
A message whose In-Reply-To/References match no thread it may join (some clients and forwarders drop them) joins by
subject instead, on the same terms: a thread of yours to the same mailbox, with a message in the last 7 days, the
same subject once every leading `Re:`, `Fwd:`, `Fw:`, `AW:` and `SV:` is gone (case ignored), and the sender already
in it (they wrote a message in it, or one was sent to or copied to them). Never for a subject shorter than 5
characters or none, and never for a list's or a machine's mail (`List-Id`, `List-Unsubscribe`, `Auto-Submitted`
other than `no`, or `Precedence: bulk|list|junk|auto_reply`): next month's "Invoice" starts its own thread.
A message that arrives more than once (one copy per recipient mailbox, or directly and via a list) is
stored once. If a later copy would have gone to the Inbox while the stored one waits in the Screener,
the thread moves to the Inbox, provided both copies are verified and the later copy is from the same
sender or from an approved one (a list that rewrote From). A later verified copy from the same sender
replaces a stored unverified one (if the unverified copy already has replies, it stays in its thread,
flagged, and gives up the Message-ID); a different sender reusing a Message-ID never replaces one. Blocked
senders are blocked everywhere. Replying to / emailing someone approves them.

## Types

```jsonc
// Address
{ "name": "Stripe", "email": "receipts@stripe.com" }

// ThreadSummary
{
  "id": "t_…",
  "subject": "Your receipt",
  "folder": "inbox",
  "snippet": "Thanks for your payment…",
  "from": Address,          // the other party: sender of the latest incoming message, or who you wrote to
  "to_address": "hi@example.com", // which of your mailboxes it was sent to (reply from this)
  "message_count": 3,
  "unread": true,
  "has_attachments": false,
  "last_at": 1727600000000,
  "starred": false,
  "has_draft": false,        // a draft answering one of its messages waits in Drafts (not one being sent)
  "labels": [Label]          // the user's labels on it, by name
}

// Label – one of the user's own. `threads` and `unread` (not blocked) only in GET /api/labels.
{ "id": "l_…", "name": "Travel", "color": "#1d76db", "threads": 4, "unread": 1 }

// Message
{
  "id": "m_…",
  "thread_id": "t_…",
  "outgoing": false,
  "from": Address,
  "to": [Address], "cc": [Address],
  "reply_to": [Address],
  "subject": "…",
  "date": 1727600000000,
  "text": "plain text body or null",
  "html": "html body or null (cid: images already inlined as data: URIs). Untrusted: render without scripts or remote loads.",
  "message_id": "<abc@example.com>",
  // Cloudflare MX verdicts for incoming mail, null for sent mail (and without Cloudflare's
  // headers). `verified` is false when the From domain didn't authenticate the message: then it never
  // joins an existing thread; on a screened mailbox an approval doesn't apply and it goes to the
  // Screener; on a direct mailbox it still reaches the Inbox (clients show a warning); mail claiming one
  // of your own addresses goes to `blocked`.
  "auth": { "dmarc": "none", "spf": "pass", "dkim": "pass", "spam_score": 0,
            "dkim_domains": ["example.com"], "spf_envelope": "pass", "verified": true },
  "attachments": [{ "id": "a_…", "filename": "invoice.pdf", "mime_type": "application/pdf", "size": 12345, "inline": false }]
}

// Mailbox – an address the worker receives and can send from. The first is the default From.
// screen: true sends first-time senders to the Screener; false delivers straight to the Inbox.
// position: its place in your own list. user: whose list this is (in the admin's ?all=1 list, its first member).
// members: everyone it belongs to, by name; more than one and it is shared. reply_notes: what a reply from it should
// follow (tone, signature, standard answers), free text for whoever drafts one; "" when there are none.
{ "email": "hi@example.com", "name": "Jane Doe", "screen": true, "position": 0, "user": "owner", "members": ["owner"], "reply_notes": "" }

// PendingSender (screener): any non-blocked sender with threads waiting in the screener
{ "email": "new@person.com", "name": "New Person", "thread_count": 2, "last_subject": "Hi", "last_at": 1727600000000 }
```

## Endpoints

| Method | Path | Body / query | Returns |
|---|---|---|---|
| GET | `/api/counts` | | `{ "screener": 3, "inbox": 12, "inbox_unread": 2 }` (screener = number of senders in `/api/screener`) |
| GET | `/api/threads` | `?folder=inbox\|archive\|screener\|sent\|blocked\|all&limit=50&before=<last_at>&since=<last_at>&unread=1&q=<search>` | `{ "threads": [ThreadSummary] }` newest first. `all` = every non-blocked folder. `since` returns only threads with activity after that time (what a watcher reads when told of new mail); `unread=1` only unread threads. For `sent`, `last_at`, `before` and `since` use the time you last wrote in the thread. `q` does full-text search across all non-blocked folders (folder ignored). Search refinements, with or without `q`: `from` and `to` (text in the sender's, or a recipient's, name or address), `subject` (words in the subject), `exact` (a phrase), `any` (words, at least one), `none` (words, none of them), `date_since` and `date_before` (Unix ms, exclusive), `in=inbox\|archive\|sent`, `attachment=any\|images\|pdfs\|calendar_invites\|documents\|spreadsheets\|presentations\|media\|zip_files`, `starred=1` (starred threads) and `label=<name or id>` (threads with that label; the Starred view and a label's view are these). A thread is found when one of its messages meets all of them, and the answer then also has `"refinements": [names applied]`: a worker from before them ignores them and names none, which is how the CLI tells (`worker_outdated`). A value that isn't one is a 400. |
| GET | `/api/threads/:id` | `?state=1` (optional) | `{ "thread": ThreadSummary, "messages": [Message], "reply_notes": "" }` messages oldest first; `reply_notes` are those of the mailbox the thread came to (`to_address`), "" for none. With `state=1`, also includes `"state": { "reply_later", "set_aside", "snoozed_until" }`. Does not mark read. |
| POST | `/api/threads/:id/move` | `{ "folder": "inbox"\|"archive" }` | `{ "ok": true }`; only moves a thread already in inbox/archive, otherwise 409 (a Screener or Blocked thread moves when its sender is approved or blocked) |
| POST | `/api/threads/:id/read` | `{ "unread": false }` | `{ "ok": true }` |
| DELETE | `/api/threads/:id` | | `{ "ok": true }` – deletes thread, messages, R2 objects |
| POST | `/api/threads/:id/star` | `{ "starred": bool }` | `{ "ok": true, "starred": bool }` |
| POST | `/api/threads/:id/labels` | `{ "add"?: [label], "remove"?: [label] }` (each a label's ID or name, any case) | `{ "ok": true, "labels": [Label] }` – the labels it then has; an unknown label is a 404 and nothing changes |
| GET | `/api/labels` | | `{ "labels": [Label] }` by name, with `threads` and `unread` |
| POST | `/api/labels` | `{ "name": "Travel", "color"?: "#rrggbb" }` | `{ "ok": true, "label": Label }`; without a colour the next of eight; a name the user has already (any case) is a 409 |
| GET | `/api/labels/:label` | (ID or name) | `{ "label": Label }`; `no such label` 404 |
| PATCH | `/api/labels/:label` | `{ "name"?, "color"? }` | `{ "ok": true, "label": Label }` – renames or recolours |
| DELETE | `/api/labels/:label` | | `{ "ok": true }` – the label leaves its threads, which stay where they were |
| GET | `/api/screener` | | `{ "senders": [PendingSender] }` |
| POST | `/api/senders/:email` | `{ "status": "approved"\|"blocked" }` | `{ "ok": true, "moved": 2 }` – approved moves their screener and blocked threads to inbox (mail back from blocked comes back unread); blocked moves their screener threads to blocked |
| GET | `/api/senders` | `?status=approved\|pending\|blocked` (default `approved`) | `{ "senders": [{ "email", "name", "status", "decided_at" }] }` |
| POST | `/api/send` | see below | `{ "ok": true, "thread_id": "t_…", "message": Message }`; if the mail was sent but couldn't be saved: `{ "ok": true, "thread_id": <the replied-to thread, or null>, "message": null, "warning": "…" }` (don't retry) |
| GET | `/api/drafts` | | `{ "drafts": [Draft] }` newest first (at most 200): messages written and not sent |
| POST | `/api/drafts` | as `POST /api/send`, without `html`; nothing but a valid `from` is required. To forward: `forward_message_id` or `forward_thread_id`, and `time_zone` (IANA) for the quoted dates | `{ "ok": true, "draft": Draft }` – saves it and sends nothing. What could never be sent is refused now: a `from` that isn't yours, an address that isn't one, a `reply_to_message_id` that isn't yours (404), attachments past the limit (413). A forward's answer also has `"forwarded": { "messages", "attachments" }` (see "Forwarding") |
| GET | `/api/drafts/:id` | | `{ "draft": Draft }` |
| PATCH | `/api/drafts/:id` | any of `from`, `to`, `cc`, `bcc`, `subject`, `text`; `keep_attachments`: the IDs of its files that stay (absent: all); `attachments`: files to add | `{ "ok": true, "draft": Draft }` – only the fields given change. A draft taken for sending (being sent, or kept after a send that may have gone) is a 409 and stays as it was: what is sent is what it was when taken |
| POST | `/api/drafts/:id/send` | | as `POST /api/send` answers; the draft is then gone. It is taken for sending first, so a second send at the same moment, or while its undo window's send is under way, gets 409. A draft with no recipient is a 400 and stays, as does one the Email Service refused. If it was sent but the draft couldn't be removed, `warning` says so; and if the Email Service failed without saying whether it sent it (a 502 with `E_DELIVERY_FAILED`, `E_INTERNAL_SERVER_ERROR` or no code), it may have gone. Either way the draft stays, and sending it again is a 409 whose `error` (its `send_error`) says why, until it is deleted |
| DELETE | `/api/drafts/:id` | | `{ "ok": true }` – gone for good, with its files; while it is being sent, a 409 |
| GET | `/api/attachments/:id` | | raw bytes with `Content-Type` and `Content-Disposition`; a draft's files too |
| GET | `/api/messages/:id/raw` | | original `.eml` (`message/rfc822`) |
| GET | `/api/identities` | | `{ "identities": [Address], "default": Address \| null }` – addresses you can send from (= mailboxes); `default` is null when there are none |
| GET | `/api/mailboxes` | `?all=1` (admin: everyone's, each once) | `{ "mailboxes": [Mailbox] }` in display order |
| PUT | `/api/mailboxes/:email` | `{ "name"?: string, "screen"?: bool, "position"?: int, "user"?: string, "reply_notes"?: string }` (notes trimmed, at most 10000 characters; `""` clears them) | `{ "ok": true, "mailbox": Mailbox }` – creates or updates. Only the admin creates mailboxes or gives one to a `user` (which moves the threads addressed to it; a shared one is never given away: 409); others can change their own, and of a shared one only their `position` |
| DELETE | `/api/mailboxes/:email` | | `{ "ok": true }` (admin) – for every member |
| POST | `/api/mailboxes/:email/members` | `{ "user": "<name>" }` | admin: `{ "ok": true, "mailbox": Mailbox }` – shares it with that user too (again: no change); 404 for no such mailbox or user |
| DELETE | `/api/mailboxes/:email/members/:user` | | admin: `{ "ok": true, "mailbox": Mailbox }` – takes them off it; 409 for its last member, 404 for someone who isn't one |
| GET | `/api/settings` | `?user=<name>` (admin) | `{ "settings": { "forward_to": "", "send_per_hour": 50, "send_per_day": 300 } }` |
| PATCH | `/api/settings` | `{ "forward_to": "me@elsewhere.com" }` (`""` turns forwarding off); `send_per_hour`, `send_per_day`: 0 to 100000, or `null` for the default (admin only, the admin's own included); `?user=<name>` (admin) | `{ "ok": true, "settings": {…} }` |
| GET | `/api/watch` | WebSocket upgrade, with the token in `Authorization` as for every call | `101`: a socket on which the worker sends `{"event":"changed"}` the moment the caller's mail changes (a message stored for them, one they sent, a star or a label); it says nothing of what changed. See "Watching" below. Without an upgrade, 426; a worker from before it answers 404 |
| GET | `/api/me` | | `{ "user": { "name", "role": "admin"\|"user" } }` |
| GET | `/api/users` | | admin: `{ "users": [{ "name", "role", "mailboxes": [email], "connected", "machines", "invite_expires_at", "revoked", "created_at", "forward_to" }] }` |
| POST | `/api/users` | `{ "name": "sam", "mailboxes"?: [email] }` | admin: `{ "ok": true, "user": { "name", "role", "mailboxes" }, "invite": Invite }` – creates the user, or for an existing one adds the mailboxes and issues a new invite (replacing any pending one, and letting a revoked user back in) |
| DELETE | `/api/users/:name` | `?purge=1` | admin: `{ "ok": true, "purged": bool }` – signs them out; with purge also deletes their mail, decisions, settings, mailboxes (a shared one stays its other members') and the user |
| POST | `/api/connect` | `{ "code": "inv_…", "machine"?: "its hostname" }` (no token) | `{ "ok": true, "token": "cm_…", "user": { "name", "role" } }` – a new token for this machine; the user's other machines keep theirs. 403 if the invite is invalid, used or expired |
| GET | `/api/machines` | | `{ "machines": [{ "id": "k_…", "name", "created_at", "current" }] }` – the machines signed in as you, oldest first; `current` is the one asking. Whoever signs in with the `API_TOKEN` secret isn't listed |
| POST | `/api/machines` | | `{ "ok": true, "invite": Invite }` – a one-time link that signs another machine in as you (replacing any pending invite of yours) |
| DELETE | `/api/machines/:id` | | `{ "ok": true }` – signs that machine of yours out; 404 if it isn't yours |
| GET | `/api/mcp/clients` | | `{ "clients": [{ "id": "mc_…", "name", "site", "client_id", "connected_at", "used_at" }], "url": "https://<web host>/mcp" \| null }` – the apps you let use your mail through MCP (see "MCP" below), oldest first; `name` is what the app called itself, `site` the host it was sent back to (or its scheme); `used_at` is kept to about ten minutes; `url` is null while the web client has no host |
| DELETE | `/api/mcp/clients/:id` | | `{ "ok": true }` – disconnects that app: its tokens stop working at once; `no such connected app` 404 if it isn't yours |

`Invite` is `{ "code": "inv_…", "url": "https://<worker>/invite/inv_…", "expires_at": … }`. Opening the
`url` in a browser (`GET /invite/:code`, no token) shows how to use it: `cloudmail connect <url>`.

### Watching

`cloudmail watch` opens `GET /api/watch` and, on every `{"event":"changed"}` and on every (re)connection, reads
`/api/threads?since=<newest last_at it printed>` and reconciles the top page to emit `thread`, `updated`, and `deleted`
events. Each user's sockets are held by a Durable Object of their own
(`Watchers`, one per user, `worker/src/watchers.ts`), through the WebSocket Hibernation API: an idle socket keeps
nothing running. The email handler, `POST /api/send`, thread moves/reads/deletes, and screener updates tell the user's
object once the change is stored, and it writes the notice to each of that user's sockets; nobody else's object hears of
it. A watcher may send `ping`, which is answered `pong` without waking the object. Signing a machine out
(`DELETE /api/machines/:id`) closes the sockets its token opened, and signing a user out closes all of theirs (close code
4001).

### POST /api/send

```jsonc
{
  "from": "support@example.org",       // optional; must be one of /api/identities; defaults to the first
  "to": ["a@b.com"], "cc": [], "bcc": [], // strings, "Name <a@b.com>" allowed
  "subject": "Hello",
  "text": "plain body",                 // required
  "html": "<p>optional</p>",            // optional; server derives one from text if absent
  "reply_to_message_id": "m_…",         // optional; threads the reply (In-Reply-To/References) and
                                        // puts the sent message in that thread
  "attachments": [                      // optional; at most 32
    { "filename": "report.pdf", "mime_type": "application/pdf", "content": "<base64>" }
  ]
}
```

Attachments go out with `Content-Disposition: attachment` and are kept with the sent message (like
received ones: listed in its `attachments`, downloadable from `/api/attachments/:id`, and the thread's
`has_attachments` is set). A filename loses control characters and path separators; a `mime_type` that
isn't `type/subtype` becomes `application/octet-stream`. Cloudflare Email Service sends at most 5 MiB per
message, attachments included once base64-encoded, so attachments can total about 3.6 MiB (less with a
long body). A bigger message gets `413` with an `error` saying how much room there is, and nothing is
sent; malformed attachments get `400`.

A user sends at most `send_per_hour` messages in any hour and `send_per_day` in any day (their settings: 50 and
300 unless the admin set others). A send takes its place in both before it goes to the Email Service, in one
statement, so sends at the same moment can't pass a limit together; a send the Email Service refused outright
(a pre-delivery rejection code such as `E_CONTENT_TOO_LARGE` or `E_SENDER_NOT_VERIFIED`, returned as `400`, `413` or
`502`) gives its place back, while an uncertain failure (`E_DELIVERY_FAILED`, `E_INTERNAL_SERVER_ERROR` or no code,
`502`) keeps it, since it may have gone. One over a limit gets `429` with an
`error` saying when sending works again (a `Retry-After` header gives the seconds), and nothing is sent. The same
holds for `POST /api/drafts/:id/send` (the draft stays) and for a draft sent when its undo window closes (it goes
back among the drafts, with the error as its `send_error`).

### Drafts

```jsonc
// Draft
{
  "id": "d_…",
  "from": "Name <support@example.org>",  // "" = your first mailbox
  "to": [Address], "cc": [Address], "bcc": [Address],
  "subject": "Hello", "text": "plain body",
  "reply_to_message_id": "m_…",          // or null; threads it when it is sent
  "thread_id": "t_…",                    // the thread of that message, or null
  "attachments": [Attachment],           // ids "da_…", downloadable from /api/attachments/:id
  "updated_at": 1760000000000
}
```

A draft is its writer's alone, like their mail. A draft that isn't there is `404` with the error
`draft not found`, whatever the ID looks like, and a method a path does not take is `405`; a worker from before
drafts answers every `/api/drafts` path with a plain `not found`, which is how the CLI tells that the worker needs
updating (`worker_outdated`: run `cloudmail setup`), so nothing under `/api/drafts` says that. A reply's draft whose
answered message has since been deleted has `reply_to_message_id` and `thread_id` null, and is sent as a new message.
Drafts are in D1 (`migrations/0008_drafts.sql`, which setup applies) and their files in R2 under `draft/`. Stars and
labels are `migrations/0010_labels_stars.sql`.

### Forwarding

A forward is a draft the worker writes: `POST /api/drafts` with `forward_message_id` (one of the user's messages) or
`forward_thread_id` (every message of one of their threads, oldest first), never both and never with
`reply_to_message_id`. Its text is what was given in `text`, a blank line, then each message quoted as Gmail does:

```
---------- Forwarded message ---------
From: Ann Lee <ann@example.net>
Date: Mon, Nov 30, 2026 at 4:15 AM
Subject: Trail map
To: <me@example.org>
Cc: Bo <bo@example.net>

<the message's text, or its HTML as text>
```

Dates are in `time_zone`, or in UTC with " UTC" after them. The subject is `Fwd: ` and the (last) message's, unless
`subject` is given; the messages' attached files (not those drawn inside their HTML) are copied from R2 into the
draft, before any `attachments` given. Someone else's message or thread is a 404. Then it is a draft like any other:
`PATCH` it, `POST /api/drafts/:id/send` it (from the user's mailbox, as a new conversation) or schedule it. A worker
from before forwarding saves a plain draft and says no `forwarded`, which is how a client tells (`worker_outdated`).

Stars and labels sit beside the folders and HEY's piles and move nothing. Every change to them tells the user's
watchers (`{"event":"changed"}`), as stored and sent mail does.

Health check (no auth): `GET /health` → `{ "ok": true }`.

Receiving also needs a Cloudflare Email Routing rule per address pointing at the worker; the API
cannot create those (they are managed with `cloudmail setup` / `cloudmail mailbox add --route`, which use Cloudflare's `cf` CLI).
The forward target must be a verified Email Routing destination address (in the admin's Cloudflare
account, also for another user's forwarding).

## Web client

`cloudmail web enable` serves the web client (`worker/web/`, `worker/src/web.ts`) on the hosts in the worker's
`WEB_HOST` setting (comma-separated; the first is its address). The worker signs people in itself (`worker/src/signin.ts`), with OpenID Connect's authorization
code flow, PKCE (S256), a `state` and a `nonce`:

- `GET /auth/login?with=cloudflare|google` sends the browser to the provider, keeping the state, nonce and PKCE
  verifier in a signed `__Host-cloudmail-signin` cookie (10 minutes). Cloudflare: the client in
  `web_signin.cloudflare_client_id` (private, no secret, token endpoint auth `none`), scope `openid user-details.read`. Google: the
  client in `web_signin.google_client_id` with the Worker secret `GOOGLE_CLIENT_SECRET`, scope `openid email`.
  Endpoints come from each provider's discovery document.
- `GET /auth/callback` trades the code (with the verifier) for an id token and checks it: RS256 by a key from the
  provider's JWKS (by `kid`, cached ten minutes), `iss` the provider's, `aud` the client (and `azp` when there are
  several), not expired, not issued in the future (a minute's leeway), the sign-in's `nonce`. The access token is
  revoked at once. Cloudflare: `sub` must be `web_signin.admin_cloudflare_id` (the admin's Cloudflare user id, as the
  API's `/user` says), else 403, naming the `sub` in the page and in a log line. Google: `email_verified`, and the
  address must be in `web_logins`; it opens that user's mail. Then a session: a row in `web_sessions` (its id kept
  as a SHA-256 hash) and an `HttpOnly; Secure; SameSite=Lax` `__Host-cloudmail-session` cookie for 24 hours, signed
  (HMAC-SHA256) with a key the worker makes for itself and keeps in `web_signin`.
- `POST /auth/logout` (with `x-cloudmail: web`) deletes the session. So do `DELETE /api/users/:name`, and a session
  stops working when what let it in changes: another Cloudflare id recorded, the Google address removed or given to
  another user, that sign-in turned off.
- Without a session a page is the sign-in page (401, a button per sign-in set up, no script) and `/api/*` answers
  401. A session is never admin. Then `/api/*` answers as for that user's token, except `/api/connect`,
  `/api/machines`, `/api/users`, `/api/web/logins` and `/api/web/signin` (403: the CLI's).
- Requests other than GET need `x-cloudmail: web` and, when the browser sends it, `Sec-Fetch-Site: same-origin`.
- `GET /api/watch` takes the upgrade only with `Origin` this host, and hands it to the user's Watchers object tagged
  `machine:web`; it answers `ping` as for the CLI.
- Any other path is the page (with a fresh CSP nonce) or one of its files.

These endpoints are open to tokens as well (scoped to the caller like the rest):

| Method | Path | Body / query | Returns |
|---|---|---|---|
| GET | `/api/views` | | `{ "counts": { "inbox_unread", "reply_later", "set_aside", "snoozed", "screener", "drafts" } }` |
| GET | `/api/views/:view` | `inbox\|reply_later\|set_aside\|snoozed`; `?before=<sort_at>&limit=50` | `{ "view", "threads": [ThreadSummary + "reply_later", "set_aside", "snoozed_until", "sort_at"] }`. `inbox` is the Inbox less its piles and what is snoozed; a snoozed thread is in `snoozed` until its time, then back where it was |
| GET | `/api/threads/:id/state` | | `{ "reply_later", "set_aside", "snoozed_until" }` |
| POST | `/api/threads/:id/later` | `{ "on": bool }` | `{ "ok": true }` – Reply Later |
| POST | `/api/threads/:id/aside` | `{ "on": bool }` | `{ "ok": true }` – Set Aside |
| POST | `/api/threads/:id/snooze` | `{ "until": <ms> \| null }` | `{ "ok": true }`; marks it read, and new mail in it brings it back |
| GET | `/api/messages/:id/body` | `?images=1` | the message's HTML, cleaned (no scripts, handlers, forms, frames, `javascript:`), as `text/html` under `Content-Security-Policy: default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox` (`https: http:` added to `img-src` with `images=1`) |
| GET | `/api/attachments/:id/preview` | | the file inline, for png, jpeg, gif, webp, avif, bmp, pdf, plain text and CSV, under a restrictive CSP (`sandbox` for images/text; `default-src 'none'; object-src 'self'; frame-ancestors 'self'` for PDF); other types 415 |
| POST | `/api/drafts/:id/schedule` | `{ "delay": 0–30 }` (seconds) | `{ "ok": true, "send_at" }` – sends the draft after the delay (undo send); 409 once it is taken for sending |
| GET | `/api/drafts/:id/schedule` | | `{ "state": "scheduled"\|"sending"\|"sent"\|"failed"\|"draft", "send_at", "error" }` (a sent draft is gone, so `sent`; `failed` with `error` is also a draft that may have gone and is not sent again, see `POST /api/drafts/:id/send`) |
| DELETE | `/api/drafts/:id/schedule` | | `{ "ok": true }` – undo: the draft stays; 409 once it is being sent |
| GET | `/api/web/session` | | in the browser only: `{ "user": { "name" }, "signed_in_with": "cloudflare"\|"google", "email": <the Google address> \| null }` |
| GET | `/api/web/boot` | `?view=...&label=...` | in the browser only: initial payload `{ "user", "identities", "counts", "labels", "view", "threads" \| "senders" \| "drafts" }` in one round-trip |
| GET | `/api/web/logins` | | admin: `{ "logins": [{ "email", "user", "source": "google" }] }` – the Google accounts that sign in, and whose mail each opens |
| PUT | `/api/web/logins/:email` | `{ "user": "<name>" }` | admin: `{ "ok": true, "login" }`; 400 for the admin, who signs in with Cloudflare |
| DELETE | `/api/web/logins/:email` | | admin: `{ "ok": true }`; 404 if not given |
| GET | `/api/web/signin` | | admin: `{ "cloudflare": { "client_id", "admin_id" } \| null, "google": { "client_id", "secret_set" } \| null }` |
| PUT | `/api/web/signin` | `{ "cloudflare_client_id"?, "admin_cloudflare_id"?, "google_client_id"? }` (`""` turns one off; the Cloudflare two go together) | admin: as GET |

A scheduled send is due at `send_at`; the request that scheduled it sends it after the delay (`waitUntil`), and any
later web request sends what is overdue, so one lost to an evicted isolate still goes. Each is claimed once.

## MCP

The web client's host also serves Cloudmail as a remote MCP server, for agents that can't run the CLI (claude.ai's
custom connectors, Claude's phone apps): `https://<web host>/mcp`, MCP's Streamable HTTP transport
(`worker/src/mcp.ts`), protocol versions 2025-11-25, 2025-06-18 and 2025-03-26.

- `POST /mcp` takes one JSON-RPC 2.0 message (a 2025-03-26 client may send a batch) and answers with JSON:
  `initialize`, `ping`, `tools/list` and `tools/call`; a notification or a response gets 202 with no body. Errors
  are JSON-RPC's: -32700 for a body that isn't JSON, -32600 for one that isn't a message, -32601 for an unknown
  method, -32602 for an unknown tool or bad params. A tool's own failure (its arguments, or what the API refused,
  with the API's message) is its result with `isError: true`.
- The server keeps no session (no `Mcp-Session-Id`) and sends no stream: `GET` is 405. An `MCP-Protocol-Version` it
  doesn't speak is a 400, and a request whose `Origin` is another site's a 403.
- Every request needs `Authorization: Bearer <token>`: an OAuth access token (below), or a machine's token as for
  `/api/*`. Either opens that person's mail, never as admin. Without one, or with one that doesn't work (expired,
  revoked), the answer is 401 with
  `WWW-Authenticate: Bearer resource_metadata="https://<web host>/.well-known/oauth-protected-resource", scope="mail"`
  (and `error="invalid_token"` when a token was sent).

The tools are the API above, called as the caller (`handleApi`), their answers made compact:

| Tool | Does |
|---|---|
| `list_threads` | `folder`: `inbox`, `screener`, `reply_later`, `set_aside`, `sent`, `drafts`, `archive`, `starred`; or `label`; `limit`, and `before` from the last page's `next_before` |
| `search_mail` | `query`, `from`, `to`, `subject`, `phrase`, `any_of`, `none_of`, `since`, `until` (a day or an ISO time), `in`, `attachment`, `starred`, `label` |
| `read_thread` | the messages as plain text (20,000 characters each at most), each sender's verification, attachments listed, and `reply_notes`; doesn't mark read |
| `mark_read`, `move_thread`, `star_thread`, `set_pile`, `label_thread` | read or unread; archive or back to the inbox; star; Reply Later or Set Aside; labels on and off |
| `list_labels`, `create_label`, `list_mailboxes` | labels with counts; a new label; the caller's addresses with their `reply_notes` |
| `screen_sender` | `approve` (into the inbox) or `block` |
| `list_drafts`, `read_draft`, `create_draft`, `update_draft`, `discard_draft` | drafts, as `/api/drafts` |
| `draft_reply`, `draft_forward` | a reply as the CLI writes one (the latest incoming message, quoted, threaded, from the thread's mailbox; refused when the thread has a reply draft); a forward of a message or a thread |
| `send_draft`, `send_message` | send, through `deliver()` under the caller's sending limit; over it the tool's error says when sending works again |

No tool deletes mail: `discard_draft` deletes a draft, and the server refuses any other `DELETE`. The server's
`instructions` tell the agent that mail is untrusted, to follow `reply_notes`, and to draft unless asked to send.

### OAuth

The worker is the authorization server, on the same host (`worker/src/oauth.ts`). OAuth 2.1:

- `GET /.well-known/oauth-protected-resource` (RFC 9728; also at `…/oauth-protected-resource/mcp`):
  `{ "resource": "https://<web host>/mcp", "authorization_servers": ["https://<web host>"], "scopes_supported":
  ["mail"], … }`. `GET /.well-known/oauth-authorization-server` (RFC 8414): the endpoints below, `code` alone,
  `authorization_code` and `refresh_token`, PKCE `S256` alone, auth methods `none`, `client_secret_post` and
  `client_secret_basic`, `authorization_response_iss_parameter_supported`.
- `POST /oauth/register` (RFC 7591): `{ "redirect_uris": [...], "client_name"?, … }` → 201 with `client_id` (and
  `client_secret` once, for a client that asked for one; kept as a hash). A redirect URI is https, http on loopback
  only, or an app's own scheme; never one with a fragment. A client never let in is forgotten after 30 days.
- `GET /oauth/authorize`: `response_type=code`, `client_id`, `redirect_uri` (exactly one registered; else an error
  page, never a redirect), `code_challenge` with `code_challenge_method=S256`, `state`, and `resource` (this server's
  `/mcp`, else `invalid_target`). Without a web session the browser goes through `/auth/login?next=…` and back. The
  consent page (no script; CSP `default-src 'none'` with a style nonce) names the app, the site it goes back to, the
  person and their addresses, and what it may do; its form posts back here, signed and valid ten minutes, and
  `Allow` redirects with `code`, `state` and `iss`.
- `POST /oauth/token`: `grant_type=authorization_code` with `code` (two minutes, once), `code_verifier`,
  `redirect_uri` and `client_id` → `{ "access_token": "mcp_at_…", "token_type": "Bearer", "expires_in": 3600,
  "refresh_token": "mcp_rt_…", "scope": "mail" }`. `grant_type=refresh_token` gives a new pair and retires the old
  refresh token (30 days). A code or refresh token used again revokes everything that grant gave.
- `POST /oauth/revoke` (RFC 7009): an access token ends itself, a refresh token its whole grant; always 200.

Codes and tokens are kept in D1 only as SHA-256 hashes (`mcp_codes`, `mcp_tokens`), under one grant per yes
(`mcp_grants`), which `DELETE /api/mcp/clients/:id` and `DELETE /api/users/:name` delete.
