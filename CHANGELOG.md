# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- `cloudmail watch` prints new mail the moment the worker stores it, instead of asking every 30 seconds. The
  worker tells it over a WebSocket held by a Durable Object of the user's own (`GET /api/watch`, the same token and
  the same scoping as the rest of the API, on SQLite storage, which the Workers Free plan includes). It reconnects by
  itself, backing off when the connection keeps failing, and catches up from where it was on every connection; the
  lines it prints, `--since` and `--folder` are as before. Signing a machine or a user out closes their sockets.
  Run `cloudmail setup` again to update the worker: the deploy brings the Durable Object along. Until then `watch`
  checks every `--interval` seconds as before, says so once on stderr, and tries the push again every ten minutes.
