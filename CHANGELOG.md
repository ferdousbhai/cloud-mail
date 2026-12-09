# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- Sending limits: each user, the admin included, may send at most 50 messages an hour and 300 a day, so a runaway
  script or agent, or a leaked token, can't send much from your domains before you notice. The worker counts what
  they sent in the last hour and day before every send (`POST /api/send`, a draft sent, a send after the web's undo
  window) and refuses one over a limit with a 429 that says when sending works again; a draft stays a draft, and
  one sent after its undo window goes back to Drafts with that reason. The admin shows and changes anyone's limits
  with `cloudmail user limit <name> [--per-hour N] [--per-day N] [--reset]` (`owner` is the admin, `0` stops
  sending), and `cloudmail settings get` shows your own. In the CLI the refusal is `kind: unavailable`, code
  `rate_limited`, with a hint. The worker gains a D1 migration (0011, an index on sent mail) and the settings
  `send_per_hour` and `send_per_day` (docs/API.md); run `cloudmail setup` to update it.

