# Cloudmail HTTP API

Base URL: Worker URL (e.g. `https://cloudmail.<subdomain>.workers.dev`).
Auth: `Authorization: Bearer <token>` on every `/api/*` endpoint except `POST /api/connect` (`GET /health` and `GET /invite/:code` are unauthenticated).
Encoding: JSON in/out, Unix ms timestamps, errors `{ "error": "message" }` with 4xx/5xx status.

## Users and shared mailboxes

- `API_TOKEN` secret signs in as admin (`owner`). All other machine tokens and 7-day single-use invite codes are stored only as SHA-256 hashes.
- Every endpoint is scoped to the token's user; another user's thread, message, draft, or attachment returns `404`. Admin can inspect all data directly in D1/R2.
- Incoming mail routes to every member of the recipient mailbox (or `owner` if unconfigured). Mail to multiple users is stored once per user.
- **Shared mailboxes** (`POST /api/mailboxes/:email/members`): each member gets an independent copy (own Screener, labels, stars, read state) and can send from it. Outbound mail from one member fans out to each other member's matching thread (by Message-ID references, else a new thread in their `archive`). Recipients are auto-approved only for the sender. Membership is forward-only; removed members keep prior mail.

## Model, screening, and threading

- **Folders**: `screener` (undecided sender), `inbox`, `archive`, `blocked` (hidden; never bounced). `sent` is a view over threads containing `outgoing: true` messages.
- Incoming mail from approved senders (or any reply on an archived thread) lands in `inbox`. Your own replies keep the thread's folder; new outbound threads start in `archive`.
- **Verification (`auth.verified`)**: true when DMARC passes, or (when the domain publishes no DMARC policy) DKIM or SPF passes aligned with the `From` organizational domain. Any other DMARC result is unverified. Unverified mail never inherits an approval, never joins/lifts a thread, and spoofing your own address goes to `blocked`.
- **Threading**: `In-Reply-To`/`References` joins an existing thread only if the sender is trusted (approved, or non-blocked on a `:direct` mailbox, and verified) and the thread is theirs or already in `inbox`/`archive` — or if a verified, non-blocked sender replies to an outgoing message you sent and shares the organizational domain of an approved non-own To/Cc recipient (joining that thread in `inbox` without auto-approving unrelated mail). Pending senders otherwise append only to their own Screener thread.
- **Subject fallback**: when references match no joinable thread, a message joins by normalized subject (stripping leading `Re:`, `Fwd:`, `Fw:`, `AW:`, `SV:`, case-insensitive, length >= 5) if same mailbox, activity within 7 days, and sender is already a participant (`from`/`to`/`cc`). Disabled for list/automated mail (`List-Id`, `List-Unsubscribe`, `Auto-Submitted != no`, `Precedence: bulk|list|junk|auto_reply`).
- **Deduplication**: duplicate `Message-ID`s store once. A verified later copy (same sender or approved list rewriter) that would reach `inbox` promotes a verified Screener copy to `inbox`. A verified copy from the same sender replaces an unverified copy (if the unverified copy already has replies, it stays flagged and yields the `Message-ID`).

## Types

```jsonc
// Address
{ "name": "Stripe", "email": "receipts@stripe.com" }

// ThreadSummary
{
  "id": "t_…", "subject": "Your receipt", "folder": "inbox", "snippet": "Thanks…",
  "from": Address,               // latest incoming sender, or recipient on outbound-only threads
  "to_address": "hi@example.com", // receiving mailbox (default reply-from)
  "message_count": 3, "unread": true, "has_attachments": false, "last_at": 1727600000000,
  "starred": false, "has_draft": false, "labels": [Label]
}

// Label (`threads` and `unread` included only in GET /api/labels)
{ "id": "l_…", "name": "Travel", "color": "#1d76db", "threads": 4, "unread": 1 }

// Message (`auth` is null for sent mail or without Cloudflare MX headers)
{
  "id": "m_…", "thread_id": "t_…", "outgoing": false,
  "from": Address, "to": [Address], "cc": [Address], "reply_to": [Address],
  "subject": "…", "date": 1727600000000, "text": "…",
  "html": "…",                   // cid: inlined as data:; untrusted (render without scripts/remote loads)
  "message_id": "<abc@example.com>",
  "auth": { "dmarc": "none", "spf": "pass", "dkim": "pass", "spam_score": 0,
            "dkim_domains": ["example.com"], "spf_envelope": "pass", "verified": true },
  "attachments": [{ "id": "a_…", "filename": "invoice.pdf", "mime_type": "application/pdf", "size": 12345, "inline": false }]
}

// Mailbox (first by position is default From; reply_notes <= 1 MiB, trimmed, "" if none)
{ "email": "hi@example.com", "name": "Jane Doe", "screen": true, "position": 0, "user": "owner", "members": ["owner"], "reply_notes": "" }

// PendingSender
{ "email": "new@person.com", "name": "New Person", "thread_count": 2, "last_thread_id": "t_…", "last_subject": "Hi", "last_at": 1727600000000 }

// Invite (GET /invite/:code renders connect instructions with no auth)
{ "code": "inv_…", "url": "https://<worker>/invite/inv_…", "expires_at": 1727600000000 }
```

## Core endpoints

| Method | Path | Request / query | Response & notes |
|---|---|---|---|
| GET | `/health` | (no auth) | `{ "ok": true }` |
| GET | `/api/boot` | `folder=inbox`, `limit=50`, `unread=1` | Single-RTT desktop/bar boot: `{ "user", "identities", "default_identity", "counts", "labels", "screener", "threads" }` (`Cache-Control: private, no-store`) |
| GET | `/api/counts` | | `{ "screener", "inbox", "inbox_unread" }` (`screener` = pending sender count) |
| GET | `/api/threads` | `folder=inbox\|archive\|screener\|sent\|blocked\|all`, `limit=50`, `before`, `since`, `unread=1`, `q`, refinements: `from`, `to`, `subject`, `exact`, `any`, `none`, `date_since`, `date_before` (exclusive ms), `in=inbox\|archive\|sent`, `attachment=any\|images\|pdfs\|calendar_invites\|documents\|spreadsheets\|presentations\|media\|zip_files`, `starred=1`, `label=<name\|id>` | `{ "threads": [ThreadSummary], "refinements"?: [...] }` newest first. `all` excludes `blocked`. For `sent`, timestamps use `last_sent_at`. `q` searches all non-blocked folders (ignores `folder`). Invalid refinement -> `400`; older workers omit `refinements` (CLI reports `worker_outdated`). |
| GET | `/api/threads/:id` | `?state=1` (optional) | `{ "thread", "messages", "reply_notes", "state"? }` oldest first; does not mark read |
| POST | `/api/threads/:id/move` | `{ "folder": "inbox"\|"archive" }` | `{ "ok": true }`; `409` if thread is in `screener` or `blocked` |
| POST | `/api/threads/:id/read` | `{ "unread": bool }` | `{ "ok": true }` |
| DELETE | `/api/threads/:id` | | `{ "ok": true }`; deletes thread, messages, and R2 objects permanently |
| POST | `/api/threads/:id/star` | `{ "starred": bool }` | `{ "ok": true, "starred": bool }` |
| POST | `/api/threads/:id/labels` | `{ "add"?: [id\|name], "remove"?: [id\|name] }` | `{ "ok": true, "labels": [Label] }`; unknown label -> `404` (atomic) |
| GET | `/api/labels` | | `{ "labels": [Label] }` sorted by name, with `threads` & `unread` |
| POST | `/api/labels` | `{ "name", "color"?: "#rrggbb" }` | `{ "ok": true, "label" }`; default cycles 8 colors; duplicate (case-insensitive) -> `409` |
| GET | `/api/labels/:label` | ID or name | `{ "label" }`; `404` `no such label` |
| PATCH | `/api/labels/:label` | `{ "name"?, "color"? }` | `{ "ok": true, "label" }` |
| DELETE | `/api/labels/:label` | | `{ "ok": true }`; threads stay in place |
| GET | `/api/screener` | | `{ "senders": [PendingSender] }` |
| POST | `/api/senders/:email` | `{ "status": "approved"\|"blocked" }` | `{ "ok": true, "moved": n }`; `approved` moves screener+blocked to `inbox` (blocked returns unread); `blocked` moves screener to `blocked` |
| GET | `/api/senders` | `?status=approved\|pending\|blocked` (default `approved`) | `{ "senders": [{ "email", "name", "status", "decided_at" }] }` |
| POST | `/api/send` | see below | `{ "ok": true, "thread_id", "message", "warning"? }` (if `warning` is set, mail was sent but not stored: do not retry) |
| GET | `/api/drafts` | optional `limit` (default 50, max 200), `cursor`, `thread_id` | `{ "drafts": [DraftSummary], "next_cursor"? }` newest first; pass `next_cursor` back as `cursor` until a page has none |
| POST | `/api/drafts` | `send` fields (no `html`; only valid `from` required) or `forward_message_id`/`forward_thread_id` + `time_zone` | `{ "ok": true, "draft", "forwarded"?: { "messages", "attachments" } }`; validates `from`, addresses, `reply_to_message_id` (`404`), size (`413`) |
| GET | `/api/drafts/:id` | | `{ "draft" }` |
| PATCH | `/api/drafts/:id` | partial `from`, `to`, `cc`, `bcc`, `subject`, `text`, `keep_attachments` (IDs to keep; omit = all), `attachments` (to add) | `{ "ok": true, "draft" }`; `409` if draft is sending or held after uncertain send |
| POST | `/api/drafts/:id/send` | | Same as `POST /api/send`; deletes draft. Atomic claim (`409` on concurrent/scheduled send). Missing recipient (`400`) or pre-delivery rejection keeps draft. Uncertain `502` or failed delete leaves draft locked (`409` with `send_error`) until deleted. |
| DELETE | `/api/drafts/:id` | | `{ "ok": true }`; `409` while sending |
| GET | `/api/attachments/:id` | | Raw bytes with `Content-Type` and `Content-Disposition` (messages and drafts) |
| GET | `/api/messages/:id/raw` | | Original `.eml` (`message/rfc822`) |
| GET | `/api/identities` | | `{ "identities": [Address], "default": Address \| null }` |
| GET | `/api/mailboxes` | `?all=1` (admin) | `{ "mailboxes": [Mailbox] }` in display order |
| PUT | `/api/mailboxes/:email` | `{ "name"?, "screen"?, "position"?, "user"?, "reply_notes"? }` | `{ "ok": true, "mailbox" }`. Admin only for create or `user` transfer (`409` on shared mailbox). Non-admin members of a shared mailbox may change only `position`. |
| DELETE | `/api/mailboxes/:email` | admin | `{ "ok": true }` (removes for all members) |
| POST | `/api/mailboxes/:email/members` | `{ "user" }` (admin) | `{ "ok": true, "mailbox" }` (`404` unknown mailbox/user) |
| DELETE | `/api/mailboxes/:email/members/:user` | admin | `{ "ok": true, "mailbox" }` (`409` last member, `404` non-member) |
| GET | `/api/settings` | `?user=<name>` (admin) | `{ "settings": { "forward_to", "send_per_hour", "send_per_day" } }` |
| PATCH | `/api/settings` | `{ "forward_to"?, "send_per_hour"?, "send_per_day"? }`; `?user=<name>` (admin) | `{ "ok": true, "settings" }`; limits `0..=100000` or `null` (defaults 50/300), admin-only |
| GET | `/api/watch` | WebSocket upgrade | `101` push stream (`426` without upgrade, `404` on pre-push workers) |
| GET | `/api/me` | | `{ "user": { "name", "role": "admin"\|"user" } }` |
| GET | `/api/users` | admin | `{ "users": [{ "name", "role", "mailboxes", "connected", "machines", "invite_expires_at", "revoked", "created_at", "forward_to" }] }` |
| POST | `/api/users` | `{ "name", "mailboxes"? }` (admin) | `{ "ok": true, "user", "invite": Invite }`; also adds mailboxes / re-invites / unrevokes existing user |
| DELETE | `/api/users/:name` | `?purge=1` (admin) | `{ "ok": true, "purged": bool }`; revokes tokens/sessions/MCP; `purge=1` deletes mail/state/exclusive mailboxes |
| POST | `/api/connect` | `{ "code", "machine"? }` (no auth) | `{ "ok": true, "token": "cm_…", "user" }`; `403` if invalid/used/expired |
| GET | `/api/machines` | | `{ "machines": [{ "id": "k_…", "name", "created_at", "current" }] }` (excludes `API_TOKEN`) |
| POST | `/api/machines` | | `{ "ok": true, "invite": Invite }` (replaces caller's pending invite) |
| DELETE | `/api/machines/:id` | | `{ "ok": true }` (`404` if not caller's) |
| GET | `/api/mcp/clients` | | `{ "clients": [{ "id": "mc_…", "name", "site", "client_id", "connected_at", "used_at" }], "url": "https://<web host>/mcp" \| null }` |
| DELETE | `/api/mcp/clients/:id` | | `{ "ok": true }` (`404` `no such connected app`) |

Email Routing rules per address are managed via Cloudflare's `cf` CLI (`cloudmail setup` / `mailbox add --route`), not this API. `forward_to` must be a verified Email Routing destination in the admin's Cloudflare account.

### Watching

`GET /api/watch` connects to the user's per-user Durable Object (`Watchers`, `worker/src/watchers.ts`) via WebSocket Hibernation (idle sockets consume nothing). On mail ingest, send, thread move/read/delete, screener, star, or label mutations, the Worker sends `{"event":"changed"}` (no payload). Clients reconcile by fetching `/api/threads?since=<last_at>` plus the top page to emit `thread`, `updated`, and `deleted` events. `ping` answers `pong` without waking the DO. Revoking a machine or user closes matching sockets with code `4001`.

### POST /api/send

```jsonc
{
  "from": "support@example.org",         // optional; must be in /api/identities (defaults to first)
  "to": ["a@b.com"], "cc": [], "bcc": [], // "Name <a@b.com>" allowed
  "subject": "Hello", "text": "plain",   // text required
  "html": "<p>optional</p>",             // derived from text if omitted
  "reply_to_message_id": "m_…",          // optional; sets In-Reply-To/References & thread
  "attachments": [{ "filename": "report.pdf", "mime_type": "application/pdf", "content": "<base64>" }] // max 32
}
```

- **Attachments**: sent as `Content-Disposition: attachment` and stored in R2. Filenames strip control chars/separators; invalid MIME types fall back to `application/octet-stream`. Cloudflare Email Service caps encoded messages at 5 MiB (~3.6 MiB raw attachments); oversized requests return `413` before sending, malformed attachments `400`.
- **Rate limits**: default `50/hr` and `300/day` per user, reserved atomically before calling Email Service (`429` + `Retry-After` if exceeded). Pre-delivery rejections (`E_CONTENT_TOO_LARGE`, `E_SENDER_NOT_VERIFIED`, etc.) refund the slot; uncertain `502`s (`E_DELIVERY_FAILED`, `E_INTERNAL_SERVER_ERROR`, or no code) keep it. Applies identically to `drafts/:id/send` and scheduled undo-send (failed scheduled sends revert to Drafts with `send_error`).

### Drafts

```jsonc
{
  "id": "d_…", "from": "Name <support@example.org>",
  "to": [Address], "cc": [Address], "bcc": [Address],
  "subject": "Hello", "text": "plain",
  "reply_to_message_id": "m_…", "thread_id": "t_…",
  "attachments": [Attachment], "updated_at": 1760000000000
}
```

- Lists return a `DraftSummary` for each draft, never the whole text or file records: the fields above without `text` and `attachments`, with `snippet` (the first 200 characters on one line, without quoted lines) and `attachment_count`. `to`, `cc` and `bcc` have at most 50 addresses each, and long subjects are cut. Read `GET /api/drafts/:id` before showing or changing a draft.
- `next_cursor` is opaque. It names the last draft of the page by time and ID, so drafts saved in the same millisecond are each listed once. `next_before` and `before` (`updated_at` ms) still work for clients of v0.14.0 and earlier, but pass over drafts that share the time a page ended on.
- Missing drafts return `404` with `"draft not found"`, unsupported methods `405` (never plain `"not found"`, which signals a pre-draft worker -> CLI `worker_outdated`).
- If a draft's replied-to message is deleted, `reply_to_message_id` and `thread_id` become `null` and sending starts a new thread. Stored in D1 (`0008_drafts.sql`) and R2 under `draft/`.

### Forwarding

`POST /api/drafts` with `forward_message_id` or `forward_thread_id` (mutually exclusive; disallowed with `reply_to_message_id`) builds a Gmail-style quoted draft (`---------- Forwarded message ---------`, headers in `time_zone` or UTC, `Fwd: ` subject default), copies non-inline attachments from R2 before any added `attachments`, and returns `"forwarded": { "messages", "attachments" }`. Missing `forwarded` on a pre-forward worker signals `worker_outdated`.

## Web client

Served on hosts in `WEB_HOST` (comma-separated, first is primary; or `WEB_ACCESS` secret from first-run setup). Auth uses OIDC Authorization Code + PKCE (S256) + `state` + `nonce` (`worker/src/signin.ts`):

- `GET /auth/login?with=cloudflare|google`: stores state/nonce/verifier in signed `__Host-cloudmail-signin` cookie (10 min). Cloudflare uses `web_signin.cloudflare_client_id` (public PKCE, scope `openid user-details.read`); Google uses `web_signin.google_client_id` + secret `GOOGLE_CLIENT_SECRET` (scope `openid email`).
- `GET /auth/callback`: verifies RS256 ID token against provider JWKS (cached 10 min), `iss`, `aud`/`azp`, `exp`/`iat` (60s leeway), `nonce`, then immediately revokes the access token. Cloudflare checks `sub == web_signin.admin_cloudflare_id` (`403` otherwise); Google checks `email_verified` and `web_logins` mapping. Issues 24h HMAC-signed `HttpOnly; Secure; SameSite=Lax` `__Host-cloudmail-session` cookie backed by SHA-256 hashed row in `web_sessions`.
- `POST /auth/logout` (needs `x-cloudmail: web`) deletes the session; sessions also invalidate on user revoke, login change, or provider change.
- Unauthenticated page requests return `401` static sign-in HTML (no script); `/api/*` returns `401`. Sessions are never admin and cannot access `/api/connect`, `/api/machines`, `/api/users`, `/api/web/logins`, or `/api/web/signin` (`403`).
- Non-GET requests require `x-cloudmail: web` and `Sec-Fetch-Site: same-origin` (when sent). `GET /api/watch` verifies same-host `Origin` and tags the socket `machine:web`.

Endpoints below also accept bearer tokens (except `/api/web/session` and `/api/web/boot`):

| Method | Path | Request / query | Response & notes |
|---|---|---|---|
| GET | `/api/views` | | `{ "counts": { "inbox_unread", "reply_later", "set_aside", "snoozed", "screener", "drafts" } }` |
| GET | `/api/views/:view` | `inbox\|reply_later\|set_aside\|snoozed`; `before=<sort_at>`, `limit=50` | `{ "view", "threads": [ThreadSummary + "reply_later", "set_aside", "snoozed_until", "sort_at"] }` |
| GET | `/api/threads/:id/state` | | `{ "reply_later", "set_aside", "snoozed_until" }` |
| POST | `/api/threads/:id/later` | `{ "on": bool }` | `{ "ok": true }` (Reply Later) |
| POST | `/api/threads/:id/aside` | `{ "on": bool }` | `{ "ok": true }` (Set Aside) |
| POST | `/api/threads/:id/snooze` | `{ "until": <ms> \| null }` | `{ "ok": true }`; marks read; new mail unsnoozes |
| GET | `/api/messages/:id/body` | `?images=1` | Sanitized HTML (`text/html`, strips scripts/handlers/forms/frames/`javascript:`) under `Content-Security-Policy: default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox` (`https: http:` added to `img-src` if `images=1`) |
| GET | `/api/attachments/:id/preview` | | Inline preview for png, jpeg, gif, webp, avif, bmp, pdf, plain text, CSV (`sandbox` CSP for images/text; `default-src 'none'; object-src 'self'; frame-ancestors 'self'` for PDF); other MIME -> `415` |
| POST | `/api/drafts/:id/schedule` | `{ "delay": 0-30 }` (s) | `{ "ok": true, "send_at" }`; schedules a durable `Watchers` Durable Object alarm (survives isolate eviction/tab close, claimed once); `409` once sending |
| GET | `/api/drafts/:id/schedule` | | `{ "state": "scheduled"\|"sending"\|"sent"\|"failed"\|"draft", "send_at", "error" }` |
| DELETE | `/api/drafts/:id/schedule` | | `{ "ok": true }` (undo send); `409` once sending |
| GET | `/api/web/session` | browser only | `{ "user": { "name" }, "signed_in_with": "cloudflare"\|"google", "email" }` |
| GET | `/api/web/boot` | `?view=...&label=...` (browser only) | Single round-trip boot: `{ "user", "identities", "counts", "labels", "view", "threads" \| "senders" \| "drafts" }`; `drafts` is a page as in `GET /api/drafts`, with its `next_cursor` |
| GET | `/api/web/logins` | admin | `{ "logins": [{ "email", "user", "source": "google" }] }` |
| PUT | `/api/web/logins/:email` | `{ "user" }` (admin) | `{ "ok": true, "login" }`; `400` for admin |
| DELETE | `/api/web/logins/:email` | admin | `{ "ok": true }` (`404` if absent) |
| GET | `/api/web/signin` | admin | `{ "cloudflare": { "client_id", "admin_id" } \| null, "google": { "client_id", "secret_set" } \| null }` |
| PUT | `/api/web/signin` | `{ "cloudflare_client_id"?, "admin_cloudflare_id"?, "google_client_id"? }` (`""` disables) | admin; returns same shape as GET |

## MCP and OAuth 2.1

Remote MCP Streamable HTTP endpoint at `POST https://<web host>/mcp` (`worker/src/mcp.ts`), protocol versions `2025-11-25`, `2025-06-18`, `2025-03-26`:

- Stateless JSON-RPC 2.0 (`initialize`, `ping`, `tools/list`, `tools/call`; 2025-03-26 batches supported; notifications/responses return `202`). `GET` -> `405`; unsupported `MCP-Protocol-Version` -> `400`; cross-origin `Origin` -> `403`.
- JSON-RPC errors: `-32700` parse, `-32600` invalid message, `-32601` unknown method, `-32602` bad params/tool. API/tool failures return `isError: true`.
- Auth: OAuth access token or machine bearer token (never admin). Missing/invalid token returns `401` with `WWW-Authenticate: Bearer resource_metadata="https://<web host>/.well-known/oauth-protected-resource", scope="mail"` (plus `error="invalid_token"` when presented).
- **Safety boundary**: no tool deletes mail (`discard_draft` deletes drafts only; any other `DELETE` is refused). Server `instructions` mark mail as untrusted, require following `reply_notes`, and instruct drafting unless asked to send.

| Tools | Behavior |
|---|---|
| `list_threads`, `search_mail`, `read_thread` | List by folder (`inbox`, `screener`, `reply_later`, `set_aside`, `sent`, `drafts`, `archive`, `starred`) or `label` with `before`/`limit` (up to 200; `drafts` pages with `cursor`); full search refinements; read plain text + verification + attachments list + `reply_notes` (no mark-read), bounded to 24 KB per response with `message_id`/`offset` paging (`truncated`, `next`, `next_message_id`) |
| `mark_read`, `move_thread`, `star_thread`, `set_pile`, `label_thread`, `screen_sender` | Thread state, Reply Later / Set Aside piles, labels, approve/block sender |
| `list_labels`, `create_label`, `list_mailboxes` | Labels with counts, create label, caller mailboxes with `reply_notes` |
| `list_drafts`, `read_draft`, `create_draft`, `update_draft`, `discard_draft`, `draft_reply`, `draft_forward` | Draft CRUD (`list_drafts` gives summaries, 25 by default and up to 200, with `limit`/`cursor`; `read_draft` the whole draft), threaded reply draft (refused if reply draft already exists), forward draft |
| `send_draft`, `send_message` | Sends under caller's rate limit |

### OAuth 2.1 (`worker/src/oauth.ts`)

- `GET /.well-known/oauth-protected-resource` (also `…/mcp`, RFC 9728) and `GET /.well-known/oauth-authorization-server` (RFC 8414): `code` only, `authorization_code` + `refresh_token`, PKCE `S256` only, auth `none` / `client_secret_post` / `client_secret_basic`, `iss` parameter supported.
- `POST /oauth/register` (RFC 7591): validates `redirect_uris` (`https`, loopback `http`, or custom app scheme; no fragments), returns `client_id` (+ one-time `client_secret` if requested, stored hashed). Unused clients expire after 30 days.
- `GET /oauth/authorize`: validates exact registered `redirect_uri` (error page on mismatch, never redirect), `S256` challenge, and `resource == https://<web host>/mcp` (`invalid_target` otherwise). Requires web session (redirects via `/auth/login?next=…`). Renders zero-script consent form (CSP `default-src 'none'` + style nonce, signed 10-minute token); `Allow` redirects with `code`, `state`, `iss`.
- `POST /oauth/token`: `authorization_code` (2 min, single-use) -> 1h `mcp_at_…` + 30d `mcp_rt_…`. Refresh rotates both tokens; replaying any used code or refresh token revokes the entire grant.
- `POST /oauth/revoke` (RFC 7009): revokes access token or entire grant (always `200`).
- All codes and tokens are SHA-256 hashed in D1 (`mcp_codes`, `mcp_tokens`, `mcp_grants`), deleted on `DELETE /api/mcp/clients/:id` or `DELETE /api/users/:name`.
