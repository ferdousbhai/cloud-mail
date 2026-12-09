# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- **The web client has one Inbox: the Imbox, The Feed and the Paper Trail are gone.** Mail from everyone you let in
  is in the Inbox, as in the CLI and the desktop app; the Screener's *Yes* lets a sender in, with no place to choose,
  and a thread no longer has a *Goes to* button (`p`). `2` opens the Inbox and `6` the Starred box, as in the desktop
  app. For other clients: `GET /api/views/inbox` replaces `imbox`, `feed` and `paper_trail` (and `inbox_unread` the
  three counts), `POST /api/senders/:email/category` is gone, and the MCP tools' `list_threads` takes `inbox` while
  `screen_sender` takes no `category`. The worker gains a D1 migration (0017) that drops where each sender's mail went;
  run `cloudmail setup` to update it.

- Signing in to the web client with Cloudflare failed on Cloudflare's consent page ("authorization failed"): it
  asked for `openid` alone, and Cloudflare's own server fails to grant a sign-in that asks for no permission. It now
  asks for `openid` with *User Details Read*, the scope the OAuth client's steps already gave it; a client made with
  another read scope needs *User Details Read* added. The access token that comes with it is never used.

- Sending limits hold for sends at the same moment: the worker takes a send's place in the last hour and day in one
  statement before the message goes to the Email Service, where it counted sent mail first and stored the message
  after, so several sends at once could all pass the last place. A send the Email Service refused outright gives its
  place back; one that failed without saying whether it went keeps it. What a member sends from a shared mailbox no
  longer counts against the other members' limits. The worker gains a D1 migration (0016, `sends`, filled from the
  last day's sent mail); run `cloudmail setup` to update it.
- Shared mailboxes: what one member sends from one no longer screens its recipients in for the other members. It
  approved them in every member's Screener, those still waiting there included, so one member's mail let senders past
  another's Screener; now only the member who wrote lets them in, and each member's Screener is theirs alone.
- MCP sign-in: a code traded twice at the same moment leaves no connection. The worker claimed the code first and kept
  the grant it gave after, so a second trade caught in between revoked a grant that was not there yet and the first
  kept a working connection; now the claim, the grant and its tokens are one batch, and a trade that finds the code
  taken revokes whatever it gave.
- A draft is sent once: `POST /api/drafts/:id/send` takes it for sending before it goes, as the undo window's send
  already did, so two sends at once (or one during the undo window's) can't both deliver it; the second is a 409.
  When the Email Service fails without saying whether it sent the message (`E_DELIVERY_FAILED`,
  `E_INTERNAL_SERVER_ERROR`, an error with no code), or the draft can't be removed after it went, the draft stays
  but is not sent again: a send says why, and its writer deletes it. A draft the Email Service refused outright is a
  draft again, and a refused message gives its place in the sending limits back for every documented refusal, not
  only for a message too large or with too many files.
- App: a message with Bcc shows it in its compose window, and the sender can take anyone off. A draft written
  elsewhere with Bcc (`cloudmail draft create --bcc`, an agent) opened in the app used to be sent to its Bcc unseen;
  now a change to a draft in Drafts always carries the Bcc the window shows, so it goes to no one the window did not
  show, a draft kept on this computer by an earlier version included.
- Release packages: the aarch64 package is built in Arch Linux ARM's root filesystem only once its signature verifies
  against the Arch Linux ARM Build System key the repository pins (`bin/arch-arm-image`, `packaging/archlinuxarm.asc`);
  before, the workflow imported whatever the mirror served. GitHub attests each package's provenance (the packages
  workflow, the tag, its commit), and `bin/release` signs only a package whose attestation `gh attestation verify`
  accepts. Every GitHub Action the workflows use is pinned to a commit.
