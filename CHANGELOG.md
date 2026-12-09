# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- **Cloudmail is an MCP server too, for agents that can't run `cloudmail`.** Add a custom connector in claude.ai
  (*Settings* → *Connectors*) with the URL `https://<your web host>/mcp`, sign in to your web client and allow it:
  Claude, on the web and in its phone apps, then reads, searches and organizes your mail (Imbox, The Feed, Paper
  Trail, Screener, Reply Later, Set Aside, stars, labels), screens senders, writes drafts (replies and forwards too,
  following each mailbox's reply notes) and sends, under your sending limit. Nothing it can do deletes mail. The
  worker is its own OAuth 2.1 server for it (dynamic client registration, PKCE S256, single-use codes, hashed
  tokens with refresh rotation); a machine's token works as a bearer token too. `cloudmail mcp list` shows the apps
  you let in and `cloudmail mcp revoke <id>` disconnects one; `user revoke` disconnects all of that person's. The
  worker gains a D1 migration (0015: `mcp_clients`, `mcp_grants`, `mcp_codes`, `mcp_tokens`): run `cloudmail setup`.

- **The web client signs people in itself; Cloudflare Access no longer stands in front of it.** The admin signs in
  with their Cloudflare account, through an OAuth client they make once in the dashboard (*Manage Account* → *OAuth
  clients*; `cloudmail web enable` prints the steps): `cloudmail web cloudflare --client-id <ID>` records it and the
  Cloudflare user `cf` is signed in as (`--user-id` to say another). Everyone else signs in with Google:
  `cloudmail web google --client-id <ID>` reads the client's secret from stdin and keeps it as the Worker secret
  `GOOGLE_CLIENT_SECRET` (`--remove` turns it off), and `cloudmail web allow <email> <user>` (now two words, no
  `--user`) gives a Google account to a user. The worker checks each id token itself (signature against the
  provider's keys, issuer, audience, expiry, nonce; PKCE and state for the code) and gives a signed `__Host-` session
  cookie for a day, kept in D1, so *Sign out* (new in the web client, beside your name) ends it in the worker, as do
  `cloudmail user revoke` and `web remove`. A mailbox's address no longer signs anyone in, and there are no emailed
  codes. `cloudmail web enable` no longer makes an Access application or policy: it deletes the ones an older
  cloudmail made (by their names, and the IDs install.json kept) and says so, and `web sync` is gone, as is the
  Access policy upkeep `user invite`, `user revoke` and `mailbox share` did. `web status` shows the host, both
  sign-ins (the admin's recorded Cloudflare user id marked) and the Google accounts. The Deploy button's setup page
  asks for the OAuth client's ID in place of a second address, reads your Cloudflare user id (its sign-in asks for
  `user-details.read` now, and nothing of Access) and no longer needs a Zero Trust team. The worker gains a D1
  migration (0014: `web_signin`, `web_sessions`; the admin's rows in `web_logins` go); run `cloudmail setup`, then
  `cloudmail web enable <host>` and `cloudmail web cloudflare --client-id <ID>`. Until then the web client shows a
  sign-in page that says sign-in isn't set up.

- The web client answers at more than one host: `cloudmail web enable mail.example.com mails.example.com` serves it
  at both (the first is its address; each run replaces the hosts the last gave). The worker's `WEB_HOST` setting
  holds them comma-separated, and install.json keeps the others as `web.also`. Your OAuth clients list each host's
  redirect URL (`https://<host>/auth/callback`); `web enable` and `web status` say which.

- The Deploy button's setup could not sign in with Cloudflare: it asked for the scope `workers-scripts.write`, which
  Cloudflare calls `workers-scripts.edit`, and Cloudflare refused the whole request. It asks for the right one now.

- The Deploy to Cloudflare page names the app and what it uses: `worker/package.json` gains a `cloudflare` block
  (label Cloudmail; Workers, D1, R2, Durable Objects, Email Routing and Email Sending).

- A reply whose In-Reply-To and References are gone (some clients and forwarders drop them) joins its conversation by
  subject: a thread to the same mailbox with a message in the last 7 days, the same subject once every `Re:`, `Fwd:`,
  `Fw:`, `AW:` and `SV:` is gone (case ignored), and the sender already in it. Never for a subject under 5
  characters, and never for a list's or a machine's mail (`List-Id`, `List-Unsubscribe`, `Auto-Submitted`,
  `Precedence: bulk`…), so next month's "Invoice" still starts its own. The Screener decides as for any reply: a
  sender still waiting only adds to their own Screener thread.

- Reply notes per mailbox: free text (tone, a signature, standard answers) that an agent reads and follows before it
  drafts a reply. `cloudmail mailbox set <address> --reply-notes "…"` sets them (`-` reads stdin, `""` clears),
  `mailbox list` shows which addresses have some, and `cloudmail thread read` gives those of the thread's mailbox as
  `data.reply_notes` and at the end of its text. The skill tells the agent to follow them. The worker gains a D1
  migration (0012) and `reply_notes` on mailboxes and on `GET /api/threads/:id`; run `cloudmail setup` to update it.

- A conversation with a reply waiting in Drafts says *Draft* in the list, in the desktop app and the web client,
  and its JSON has `has_draft: true` (`cloudmail inbox`, `search` and every list; the CLI's text marks it `✎
  draft`). The worker works it out from the drafts that answer a message of the thread; a draft in its undo window
  no longer counts. The app's list is read again when a draft is saved, sent or discarded, and the browser's when a
  reply is kept or discarded.

- Sending limits: each user, the admin included, may send at most 50 messages an hour and 300 a day, so a runaway
  script or agent, or a leaked token, can't send much from your domains before you notice. The worker counts what
  they sent in the last hour and day before every send (`POST /api/send`, a draft sent, a send after the web's undo
  window) and refuses one over a limit with a 429 that says when sending works again; a draft stays a draft, and
  one sent after its undo window goes back to Drafts with that reason. The admin shows and changes anyone's limits
  with `cloudmail user limit <name> [--per-hour N] [--per-day N] [--reset]` (`owner` is the admin, `0` stops
  sending), and `cloudmail settings get` shows your own. In the CLI the refusal is `kind: unavailable`, code
  `rate_limited`, with a hint. The worker gains a D1 migration (0011, an index on sent mail) and the settings
  `send_per_hour` and `send_per_day` (docs/API.md); run `cloudmail setup` to update it.

- **Shared mailboxes.** The admin shares a mailbox with someone (`cloudmail mailbox share support@example.com sam`,
  `mailbox unshare` to stop; `mailbox list` shows who shares each). Every member gets their own copy of its mail,
  with their own Screener decisions, labels and read state, and may send from it; a message one of them sends from it
  shows in the others' copy of the thread too, and new mail tells every member's `cloudmail watch` and browser. A new
  member gets the mail that comes after; the last member can't be taken off. The worker needs updating
  (`cloudmail setup` again), which adds the `mailbox_members` table (D1 migration 0013). A shared mailbox's reply
  notes, like its name and screening, are the admin's to change.

