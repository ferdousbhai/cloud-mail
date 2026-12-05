# cloud-mail

Cloudmail: a Cloudflare Worker that its admin deploys to their own account (`cloudmail setup`) to
receive and send mail for their domains, and can share with a few invited users (`cloudmail user
invite` / `cloudmail connect`; each sees only their own mail), the `cloudmail` CLI (alias `cmail`) and
a GTK app that read it, with HEY, Gmail and iCloud Mail linked alongside (or on their own, without a
worker). User docs: README.md; worker
HTTP API: docs/API.md; linked accounts: docs/linked-accounts.md; development and releases:
CONTRIBUTING.md.

## Layout

| path | what |
|---|---|
| `crates/cloudmail-api` | library shared by CLI and app: worker `Client` (`client.rs`), config (`config.rs`), the `Provider` trait (`provider.rs`) and its HEY, Gmail and iCloud Mail implementations (`hey.rs`, `gmail.rs`, `icloud.rs`, `session.rs`), merging and screening across providers (`unified.rs`), the Screener's lists kept in Gmail filters and iCloud rules (`screening.rs`), linking (`accounts.rs`), Secret Service (`keyring.rs`) |
| `crates/cloudmail` | the CLI: clap definitions (`cli.rs`), mail commands (`mail.rs`), `draft …` (`drafts.rs`), `setup` on Cloudflare (`setup.rs`), mailboxes, settings, `user` and `connect` (`admin.rs`), JSON envelope, exit codes and error kinds (`output.rs`), `agent-guide`, `commands` and the built-in skill (`docs.rs`). Tests in `tests/cli.rs` with fakes (`tests/fake-hey`, `tests/fake-gws`, `tests/support`) |
| `crates/cloudmail-gtk` | GTK 4 + WebKitGTK 6.0 app (`src/ui/`; the Accounts window in `accounts.rs`, the admin's People window in `people.rs`); needs Rust 1.95. Installed as `/usr/lib/cloudmail/cloudmail-gtk` and started by `cloudmail open` (`crates/cloudmail/src/app.rs`), so the CLI links no GTK (`/usr/bin/cloudmail-gtk` is `data/cloudmail-gtk`, a script for the old command that runs `cloudmail open`); to the desktop it is `cloudmail` (Wayland app id, set by `omui::name_window` from the prgname; `data/cloudmail.desktop`, icon), while its D-Bus id stays `com.ferdousbhai.Cloudmail` (GApplication needs a dot). Its look, icons, toasts, dialogs, keys, file chooser and language are [omui](https://github.com/ferdousbhai/omui)'s, a git dependency pinned by revision; `src/style.css` holds only what is Cloudmail's own, in omui's `@om_*` colours and `--om-radius` corners |
| `worker/` | the Worker (TypeScript, `cf` CLI): `src/api.ts` (bearer-token JSON API under `/api/*`, plus `/health`), `src/ingest.ts` (incoming email), `src/drafts.ts` (`/api/drafts`), `src/store.ts`, `src/mailboxes.ts`, `src/users.ts` (tokens, invites; the `API_TOKEN` secret is the admin, user `owner`). D1 schema in `migrations/`; tests in `test/` (bun) |
| `skills/cloudmail/SKILL.md` | the agent skill; compiled into the CLI (`include_str!` in `docs.rs`) and printed by `cloudmail skill`; `skill install|remove` and the startup refresh live in `src/agent_skill.rs`, shared verbatim with our other product CLIs |
| `manifest.json`, `plugin/` | the Omarchy bar widget (plugin `ferdousbhai.cloudmail`, installed with `omarchy plugin add`, not part of the package): `Widget.qml` runs `check.sh` (`cloudmail inbox --unread` and `cloudmail screener`, as JSON) at start, every fifteen minutes and as its card (`Card.qml`) opens, and `open.sh` starts the app (`cloudmail open cloudmail:screener` for the Screener). Everything read from the command is untrusted: plain text, bounded, never part of a command. `bin/check-plugin` runs it headless on a stand-in `cloudmail` and stand-ins for the shell's types (`tests/plugin/`); `tests/plugin/preview.sh` draws `preview.png` (the README's and the plugin marketplace's picture) offscreen from made-up mail |
| `bin/` | `check` (every check), release and package scripts |
| `packaging/` | Arch repo and AUR packaging, with their tests. `check-links.sh` lists the shared libraries a binary may link and the newest glibc it may need, so that a package built on the newest ring loads on the older ones: the PKGBUILD's `package()` runs it over all it ships, `bin/check` over its own builds |

## Commands

```sh
bin/check                                   # everything below, plus the app's QA and packaging tests
bin/check --changed                         # only what the change can affect; .githooks/pre-push runs it so, against what the remote has
cargo fmt --all -- --check
cargo clippy --locked -p cloudmail-api -p cloudmail --all-targets -- -D warnings   # add -p cloudmail-gtk with gtk4 + webkitgtk-6.0
cargo test --locked -p cloudmail-api -p cloudmail
cd worker && bun install --frozen-lockfile && bun test && bun run typecheck
```

`git config core.hooksPath .githooks` makes every branch push run `bin/check` first, and GitHub runs it on every
push too (`.github/workflows/check.yml`, in an Arch container). A missing GTK 4 or WebKitGTK 6.0 fails `bin/check`
rather than skipping the app; `CLOUDMAIL_CHECK_NO_GTK=1` leaves the app out on purpose. The bar widget's check needs Omarchy's Quickshell in the same way;
`CLOUDMAIL_CHECK_NO_SHELL=1` leaves it out, as GitHub's run does (Arch has no Quickshell package). GitHub also builds release
packages and CLI archives.

`bin/check --changed [BASE]` runs only the groups of checks (`rust`: clippy and the tests; `qa`: the app's QA;
`worker`: the worker's tests and types) that the files differing between BASE and the working tree can affect, and
says first which and why (`--list`: says it and runs nothing; BASE defaults to where HEAD left origin's main). The
rules are the table in `bin/check-changed.rules`, one line a path pattern, with the links folders do not show
(README.md's table of desktop keys is held to the shortcuts by `src/ui/shortcuts.rs`; SKILL.md is compiled into the
CLI; the app's QA signs in to `crates/cloudmail/tests/fake-gws`): a new such link is a new line there and an example
in `bin/check-changed.cases`. A path no rule covers, a base this clone lacks, and anything the build or the check is
made of (Cargo.toml, the lockfiles, bin/check, the workflows, the copies shared with the other apps) run everything,
as `CHECK_ALL=1` does; `bin/test-check-changed`, which bin/check always runs, holds it to that. `bin/check-changed`
and `bin/test-check-changed` are the same file in each Cloud app. The hook checks a push so, and CI a push to main,
against the commit main was at when that commit's own run passed. Everything still runs for a version tag, a pull
request, by hand (Actions, "Run workflow") and on main every night; a group that was skipped is named in the last
line and in the run's summary, and has not passed. `bin/release` waits for the tag's own Check run, which is always
the full check, and refuses without it.

Changes land on `main` directly: once `bin/check` passes, rebase onto `main` and push the commits there as a
fast-forward. Don't open a pull request for the maintainer's own work; those are for outside contributors.

## Conventions

- Rust edition 2024, MSRV 1.89 (CLI and library); rustfmt `max_width = 120`, dense long lines. Keep
  it that way.
- Every CLI command prints one JSON envelope `{ok, data, summary, breadcrumbs, meta}` when piped
  (`output.rs`), never prompts off a terminal (destructive commands need `--yes`), and fails with exit 1 and
  `{ok:false, error:{code, kind, message, hint}}` on stderr (Omarchy's contract: 0 or 1, errors on stderr; the
  failure's class is `kind`, never the exit code). `cloudmail commands` is generated from clap;
  every command needs an entry in `EXAMPLES` in `docs.rs`, and a top-level one a heading in `GROUPS` there, which
  the root help is drawn from (tests enforce both). `cloudmail help <topic>` prints a part of `agent-guide`
  (`TOPICS`): say a thing in the topic's constant, and the guide has it too.
- A command that shows threads says so where `GHOST_SOURCES` names a file (`sources.rs`): a line a thread it
  lists (`listed`) or reads (`read`), which Ghost draws as cards under its answer (Ghost's CONTRACTS.md,
  "Sources"). It is no part of a command's output, and the skill does not speak of it: the model is told nothing.
  Ghost's bar opens a card with `cloudmail open <that line's id>`, so every ID said there is one `open` takes
  (`cloudmail_api::open::Target`, told by shape and the linked accounts' names; a test in `tests/cli.rs` holds the
  two together). The CLI hands the app a link, `cloudmail:thread/<id>` or `cloudmail:draft/<id>`, which
  `main.rs` reads on a start and on a second start alike (`Ui::show_thread`, `Ui::show_draft`).
- A draft lives where its message would be sent from (`Mail::create_draft`, by `sender_for`): a linked account's
  own drafts (Gmail's Drafts, `hey draft`, iCloud Mail's Drafts mailbox; IDs `<account>:draft:<id>`), else the
  worker's (`d_…`, `/api/drafts`). Nothing keeps a second copy; the app's `drafts.rs` is only the net under an open
  compose window, and for a change to a draft in Drafts it keeps what the window first held (`util::Opened`), since
  the window saves only what differs. `draft send` sends: no check runs it against a real account. Gmail and iCloud
  Mail take a changed draft whole: its HTML goes back with it unless the text was changed, and a draft with a file
  shown in its text is refused (`inline_refusal`). Under `/api/drafts` the worker never answers a plain `not found`,
  which is how the client knows a worker from before drafts (`drafts_answer`).
- A new linked provider implements `Provider`, prefixes its IDs with its account name and is added to
  `provider::open`, and to `open::thread_shape` and `draft_shape` with what its thread and draft IDs look like.
- The worker is optional: `Mail.client` is `None` with linked accounts only (`Config::has_worker`).
  Use `Mail::worker()` (errors with what's needed) for worker-only work.
- Gmail's and iCloud Mail's Screener decisions live in the accounts (`screening.rs`: Gmail filters
  marked by hidden labels, iCloud rules named `Cloudmail Screener: …`), read with
  `Provider::screen_lists` and changed with `update_screen_lists` (one read, at most one write);
  never touch filters or rules that aren't Cloudmail's. `unified.rs` records a decision in every screened account and the worker.
- One Google sign-in serves Cloudmail, Cloud Calendar and Cloud Contacts: same OAuth client, the browser sign-in
  asks for all three apps' scopes (`gmail::SIGN_IN_SCOPES`, the same list in each app), and an account that isn't
  signed in first copies a working sign-in from the other two apps' gws directories (`Gmail::adopt`). A copy,
  never a shared directory. Several Gmail accounts are accounts of their own names (`--name`; the window's Gmail
  button uses `accounts::next_name`); each keeps its address in `gws/<name>/address`, a new one takes over an
  address not linked here yet, one signed in again only its own, and linking refuses an address another has.
  With several addresses to take over, the window's Gmail button asks which (`accounts::gmail_candidates`,
  `Gmail::candidates`; `Link.browser` is its "Another account…", which takes over nothing, and `--browser`).
- The worker's committed lockfile is `bun.lock` (`package-lock.json` is ignored).
- Every worker query that touches mail, senders, mailboxes or settings is scoped by `user_id`; a new
  endpoint or query must be too (`worker/test/users.test.ts` checks isolation). Only the admin runs
  `setup`, manages users and adds or routes mailboxes; docs and messages for "not configured" offer
  `cloudmail connect <invite link>` before `setup`, and linking accounts as the no-worker option.

## Gotchas

- Tests never touch real accounts or the session bus: `CLOUDMAIL_HEY_COMMAND` /
  `CLOUDMAIL_GWS_COMMAND` point at the fakes, and tests needing D-Bus start a private
  `dbus-daemon` (the `dbus` package).
- Every string the app shows goes through `omui::tr` / `tr!` / `trn!` (or a wrapper the catalog test in `main.rs` is
  told of) and is listed in `src/i18n/en.json`; the test fails on one that is missing or left over. Text built from
  translated strings and kept (a status line, an error) is written again after a switch of language: `ui::Live` for
  a label, `omui::i18n::bind`/`on_change` otherwise. Dates and sizes shown in the window come from `src/format.rs`,
  never `cloudmail_api::text`, which is the CLI's fixed English. The CLI stays English.
- Work that sends or changes something runs through `util::write` (`omui::background`, which holds the app until it
  is done); reads through `util::run`, which does not hold it.
- Never run the app on your own desktop to look at a change: `crates/cloudmail-gtk/dev/preview.sh <png> [theme-dir]`
  runs a debug build in a nested Hyprland with a private home and session bus against `dev/fake-worker`'s made-up
  mail, and `CLOUDMAIL_SCRIPT` (`src/ui/devscript.rs`) puts it in a scene: for themes and the compositor's picture.
- The app's QA has a stand-in Google (`crates/cloudmail/tests/fake-gws`), and a `<script>.google` beside a script
  lists the Google sign-ins the other Cloud apps have as it starts (`dev/qa/gmail.jsonl`, `gmail-choose.jsonl`).
- The app's flows are checked by omui's scripted QA: `dev/qa.sh <app built with --features qa> dev/qa/*.jsonl` runs
  them against the same made-up mail on a hidden broadway display (bin/check does), and any GLib warning fails it.
  Release builds and the PKGBUILD's `check()` leave the feature off (`check()` runs the app's unit tests only).
  A `<script>.args` beside a script is what the app is started with, a line an argument (`dev/qa/open.args`: the link
  `cloudmail open <id>` hands it), and a running app is asked with the action `app.open-link`, since the hidden display
  has no session bus to carry a second start.
  A `<script>.state` directory beside a script is the state directory the app starts with, and `<script>.state-after`
  lists the files that must be left in it. A QA build carries the few Danish strings of `dev/qa/da.json`, which omui's
  `{"do":"language","code":"da"}` switches to, and a script answers the file chooser with omui's `picker` (a failure,
  or `attachment.txt`, which dev/qa.sh copies to where the app runs).
- `worker/install.json` (written by `cloudmail setup`) holds a user's names and IDs and isn't
  committed; `worker/cloudflare.config.ts` reads it.
- Inbound mail that can't be parsed or stored is never bounced; it's kept in R2 under `failed/`.
- Editing `skills/cloudmail/SKILL.md` changes the CLI's output; rebuild and check `cloudmail skill`.

## Cloudflare CLI

Use the `cf` CLI alone for Cloudflare work in this repository: deploys, builds and
their logs, secrets, D1, R2, Tunnels and network routes. No Wrangler, as a command,
a config file or a dependency. The one trace left is `cloudmail setup` reading the
names out of the `wrangler.jsonc` that a setup from before `cf` generated. Find
commands with `cf cli search "<what you want to do>"`, then check `<command> --help`.
