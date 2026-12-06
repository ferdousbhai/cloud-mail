# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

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
