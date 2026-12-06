# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- Stars, labels and forwarding, as in Gmail, in the CLI, the desktop app and the web client. A thread has a star or
  not and any number of your own labels, each with a colour; neither moves it, so the Screener, Inbox and Archive
  and the web's Imbox, The Feed and Paper Trail stay as they are. A Starred box and a box per label, `is:starred`
  and `label:` in search (`--starred`, `--label` in the CLI), `cloudmail thread star|unstar`, `cloudmail starred`
  and `cloudmail label list|create|rename|color|delete|apply|remove|threads`. Forward sends a message, or a whole
  thread, on with its attached files, quoted as Gmail does under your note, from your address, through a draft: the
  web's undo send works for it too (`cloudmail forward <id> --to …`, `--all`, `--draft`). Keys: in the app `s` star,
  `l` labels, `f` forward, `F` the whole thread and `6` the Starred box (Mark unread and Load remote images moved
  into the reader's ⋮ menu, which also forwards the whole thread); in the browser, where `s` and `l` are HEY's Set Aside and Reply Later, `*` star, `t`
  labels, `f` forward and `F` the whole thread, and `8` the Starred box. The worker gains a D1 migration (0010) and
  the endpoints in docs/API.md (`/api/labels`, `/api/threads/:id/star`, `/api/threads/:id/labels`, forwarding
  through `POST /api/drafts`); run `cloudmail setup` to update it. Until then the CLI says the worker is outdated.

- Cloudmail without the command line: a Deploy to Cloudflare button (README, docs/deploy.md) copies the worker into
  your GitHub and deploys it to your Cloudflare account, and the Worker then sets itself up at `/setup` on its
  workers.dev address. You sign in to Cloudflare there (Cloudflare's OAuth, with PKCE), and it does what
  `cloudmail setup` and `cloudmail web enable` do: Email Routing and a rule for your address, sending, and the web
  client at `mail.<your domain>` behind Cloudflare Access. It also sets the admin key, which it shows you once.
  The sign-in token is used in that one request and revoked; the Worker keeps only its own secrets, and acts only
  on the account it runs on. The page is gone once the Worker has an admin. The Worker now applies its own D1
  migrations when they are missing, keeping the same record as `cf d1 migrations apply`.
- Cloudmail in the browser: `cloudmail web enable mail.<your domain>` serves a web client from your worker at that
  host, behind a Cloudflare Access application whose policy lets in each user's mailbox addresses (and others given
  with `cloudmail web allow`); `user invite` and `user revoke` keep it in step. The worker verifies Access's token
  itself and opens only that person's mail. It brings HEY's Imbox, The Feed and Paper Trail (chosen in the
  Screener), Reply Later and Set Aside, and Gmail's threads, search words, snooze, undo send, attachment previews
  and the desktop app's keys; new mail appears at once over the same push as `cloudmail watch`. It works on phones
  and installs from the browser. No third-party code, a strict Content Security Policy, and mail HTML cleaned and
  sandboxed with remote images off. The worker gains a D1 migration (0009) and the endpoints in docs/API.md, "Web
  client"; run `cloudmail setup` to update it.
- `cloudmail watch` prints new mail the moment the worker stores it, instead of asking every 30 seconds. The
  worker tells it over a WebSocket held by a Durable Object of the user's own (`GET /api/watch`, the same token and
  the same scoping as the rest of the API, on SQLite storage, which the Workers Free plan includes). It reconnects by
  itself, backing off when the connection keeps failing, and catches up from where it was on every connection; the
  lines it prints, `--since` and `--folder` are as before. Signing a machine or a user out closes their sockets.
  Run `cloudmail setup` again to update the worker: the deploy brings the Durable Object along. Until then `watch`
  checks every `--interval` seconds as before, says so once on stderr, and tries the push again every ten minutes.
