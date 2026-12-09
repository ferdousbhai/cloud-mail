# cloud-mail

Cloudmail: a Cloudflare Worker that its admin deploys to their own account (`cloudmail setup`) to
receive and send mail for their domains, and can share with a few invited users (`cloudmail user
invite` / `cloudmail connect`; each sees only their own mail), the `cloudmail` CLI (alias `cmail`) and
a GTK app that read it. Only mail on domains the user owns: HEY, Gmail and iCloud Mail are not covered
(`hey`, `gwscli` and iCloud for Omarchy's `icloud` are). User docs: README.md; worker
HTTP API: docs/API.md; development and releases: CONTRIBUTING.md; unreleased changes: CHANGELOG.md.

The faster-ci skill for this repository's checks is `.agents/skills/faster-ci/SKILL.md`: read it there.

## Layout

| path | what |
|---|---|
| `crates/cloudmail-api` | library shared by CLI and app: worker `Client` (`client.rs`), config (`config.rs`), search refinements (`search.rs`), what `cloudmail open` takes (`open.rs`), `cloudmail watch`'s WebSocket to the worker (`push.rs`), Secret Service (`keyring.rs`) |
| `crates/cloudmail` | the CLI: clap definitions (`cli.rs`), mail commands (`mail.rs`), `draft …` (`drafts.rs`), stars, `label …` and `forward` (`labels.rs`), `setup` on Cloudflare (`setup.rs`), mailboxes, settings, `user` and `connect` (`admin.rs`), JSON envelope, exit codes and error kinds (`output.rs`), `agent-guide`, `commands` and the built-in skill (`docs.rs`). Tests in `tests/cli.rs`, against a stand-in worker written there and a private session bus (`tests/support`) |
| `crates/cloudmail-gtk` | GTK 4 + WebKitGTK 6.0 app (`src/ui/`; the admin's People window in `people.rs`); needs Rust 1.95. Installed as `/usr/lib/cloudmail/cloudmail-gtk` and started by `cloudmail open` (`crates/cloudmail/src/app.rs`), so the CLI links no GTK (`/usr/bin/cloudmail-gtk` is `data/cloudmail-gtk`, a script for the old command that runs `cloudmail open`); to the desktop it is `cloudmail` (Wayland app id, set by `omui::name_window` from the prgname; `data/cloudmail.desktop`, icon), while its D-Bus id stays `com.ferdousbhai.Cloudmail` (GApplication needs a dot). Its look, icons, toasts, dialogs, keys, file chooser and language are [omui](https://github.com/ferdousbhai/omui)'s, a git dependency pinned by revision; `src/style.css` holds only what is Cloudmail's own, in omui's `@om_*` colours and `--om-radius` corners |
| `worker/` | the Worker (TypeScript, `cf` CLI): `src/api.ts` (bearer-token JSON API under `/api/*`, plus `/health`), `src/ingest.ts` (incoming email), `src/drafts.ts` (`/api/drafts`), `src/labels.ts` (stars and labels), `src/forward.ts` (a forward, quoted into a draft), `src/store.ts`, `src/mailboxes.ts`, `src/users.ts` (tokens, invites; the `API_TOKEN` secret is the admin, user `owner`), `src/watchers.ts` (the Durable Object, one per user, whose WebSockets tell `cloudmail watch` the moment mail is stored; reached as `ctx.exports.Watchers`, handed on as `env.WATCHERS`). The web client: `src/web.ts` (its host), `src/signin.ts` (the Worker's own sign-in: OpenID Connect with Cloudflare for the admin and Google for others, id tokens verified here, sessions in D1), `src/extras.ts` (the endpoints only it uses, also open to tokens), `src/mcp.ts` (an MCP server at `/mcp` on its host: JSON-RPC over POST, tools that call `handleApi` as the caller, never deleting mail) with `src/oauth.ts` (the OAuth 2.1 server MCP apps sign in through: registration, PKCE, consent page, hashed tokens; `/api/mcp/clients`), `web/` (the page, dependency-free JS, bundled with `?raw`); `bun --preload ./test/runtime.ts dev/web-preview.ts` runs it on made-up mail. A Worker deployed by the Deploy to Cloudflare button (docs/deploy.md) sets itself up at `/setup` until it has an admin: `src/firstrun.ts` (Cloudflare OAuth with PKCE, via the redirect page in `site/`), `src/provision.ts` (the Cloudflare API calls), `src/migrate.ts` (the Worker applies its own migrations). D1 schema in `migrations/`; tests in `test/` (bun, with `test/runtime.ts` standing in for what workerd has and Bun lacks) |
| `skills/cloudmail/SKILL.md` | the agent skill; compiled into the CLI (`include_str!` in `docs.rs`) and printed by `cloudmail skill`; `skill install|remove` and the startup refresh live in `src/agent_skill.rs`, shared verbatim with our other product CLIs |
| `manifest.json`, `plugin/` | the Omarchy bar widget (plugin `ferdousbhai.cloudmail`, installed with `omarchy plugin add`, not part of the package): `Widget.qml` runs `check.sh` (`cloudmail inbox --unread` and `cloudmail screener`, as JSON) at start, every fifteen minutes and as its card (`Card.qml`) opens, and `open.sh` starts the app (`cloudmail open cloudmail:screener` for the Screener). Everything read from the command is untrusted: plain text, bounded, never part of a command. `bin/check-plugin` runs it headless on a stand-in `cloudmail` and stand-ins for the shell's types (`tests/plugin/`); `tests/plugin/preview.sh` draws `preview.png` (the README's and the plugin marketplace's picture) offscreen from made-up mail |
| `bin/` | `check` (every check), release and package scripts |
| `packaging/` | Arch repo packaging and the PKGBUILD omarchy-pkgs builds, with their tests. `check-links.sh` lists the shared libraries a binary may link and the newest glibc it may need, so that a package built on the newest ring loads on the older ones: the PKGBUILD's `package()` runs it over all it ships, `bin/check` over its own builds |

## Commands

```sh
bin/check                                   # everything below, plus the app's QA and packaging tests
bin/check --changed                         # only what the change can affect; .githooks/pre-push runs it so, against what the remote has
cargo fmt --all -- --check
cargo clippy --locked -p cloudmail-api -p cloudmail --all-targets -- -D warnings   # add -p cloudmail-gtk with gtk4 + webkitgtk-6.0
cargo test --locked -p cloudmail-api -p cloudmail
cd worker && npm ci && bun test && bun run typecheck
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
CLI): a new such link is a new line there and an example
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
  (`cloudmail_api::open::Target`, told by shape; a test in `tests/cli.rs` holds the
  two together). The CLI hands the app a link, `cloudmail:thread/<id>` or `cloudmail:draft/<id>`, which
  `main.rs` reads on a start and on a second start alike (`Ui::show_thread`, `Ui::show_draft`).
- A draft lives in the worker (`d_…`, `/api/drafts`). Nothing keeps a second copy; the app's `drafts.rs` is only
  the net under an open compose window, and for a change to a draft in Drafts it keeps what the window first held
  (`util::Opened`), since the window saves only what differs. `draft send` sends: no check runs it against a real
  account. Under `/api/drafts` the worker never answers a plain `not found`, which is how the client knows a worker
  from before drafts (`drafts_answer`).
- The worker's committed lockfile is `package-lock.json`, which `cloudmail setup` and `bin/check` install with `npm ci`.
- Every worker query that touches mail, senders, mailboxes or settings is scoped by `user_id`; a new
  endpoint or query must be too (`worker/test/users.test.ts` checks isolation). Only the admin runs
  `setup`, manages users and adds or routes mailboxes; docs and messages for "not configured" offer
  `cloudmail connect <invite link>` before `setup`.

## Gotchas

- Tests never touch real accounts or the session bus: the worker is a stand-in on a local port
  (`CLOUDMAIL_API_URL`), and tests needing D-Bus start a private `dbus-daemon` (the `dbus` package).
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
- The app's flows are checked by omui's scripted QA: `dev/qa.sh <app built with --features qa> dev/qa/*.jsonl` runs
  them against the same made-up mail on a hidden broadway display (bin/check does), and any GLib warning fails it.
  It runs each script by omui's own `dev/qa.sh`, of the omui Cargo.lock pins, and adds only Cloudmail's part: the
  stand-in worker and what the app starts with and leaves.
  Release builds and the PKGBUILD's `check()` leave the feature off (`check()` runs the app's unit tests only).
  A `<script>.args` beside a script is what the app is started with, a line an argument (`dev/qa/open.args`: the link
  `cloudmail open <id>` hands it), and a running app is asked with the action `app.open-link`, since the hidden display
  has no session bus to carry a second start.
  A `<script>.state` directory beside a script is the state directory the app starts with, and `<script>.state-after`
  lists the files that must be left in it. A QA build carries the few Danish strings of `dev/qa/da.json`, which omui's
  `{"do":"language","code":"da"}` switches to, and a script answers the file chooser with omui's `picker` (a failure,
  or `attachment.txt`, which omui reads beside the script: `dev/qa/attachment.txt`).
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
