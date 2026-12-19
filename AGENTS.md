# cloudmail

Self-hosted email on user-owned domains: a Cloudflare Worker (`cloudmail setup`, multi-user via `user invite` / `connect`), `cloudmail` CLI (alias `cmail`), GTK4 desktop app, browser PWA, Omarchy bar widget, and remote MCP server. Not for HEY, Gmail, or iCloud Mail (`hey`, `gwscli`, `icloud`).
Docs: `README.md`, `docs/API.md`, `docs/deploy.md`, `docs/screening.md`, `CONTRIBUTING.md`, `CHANGELOG.md`. CI speedups: `.agents/skills/faster-ci/SKILL.md`.

## Codebase index

- `crates/cloudmail-api/src/`: shared library for CLI and desktop app (zero GTK/GLib).
  - `client.rs` (pooled HTTP/1.1 client over `http.rs` + system `libcurl.so.4` TLS in `curl.rs`), `types.rs`, `error.rs`, `config.rs`, `keyring.rs` (Secret Service via self-contained Unix-socket D-Bus 1.0 in `dbus.rs`), `search.rs`, `open.rs` (`Target` parser), `push.rs` (RFC 6455 WebSocket in `ws.rs` to `/api/watch`), `attach.rs`, `text.rs`, `clock.rs`, `xdg.rs`, `base64.rs`, `hash.rs`, `desktop.rs` (pre-0.8 `mimeapps.list` migration).
- `crates/cloudmail/src/`: CLI binary.
  - `cli.rs` (clap), `init.rs`, `mail.rs` (folders, threads, `watch` push + top-page reconciliation), `drafts.rs`, `labels.rs` (stars, labels, forward), `setup.rs` (Cloudflare provisioning via `cf`), `web.rs`, `admin.rs` (mailboxes, settings, `user`, `machine`, `mcp`, `connect`), `app.rs` (`cloudmail open` launcher; CLI links no GTK), `output.rs` (JSON envelope, exit 0/1, stderr error kinds), `render.rs`, `sources.rs` (`GHOST_SOURCES` JSONL), `docs.rs` (`EXAMPLES`, `GROUPS`, `TOPICS`, `agent-guide`, embedded `SKILL.md`), `agent_skill.rs` (shared verbatim installer).
  - Tests: `crates/cloudmail/tests/cli.rs` against an in-process mock worker and private `dbus-daemon` (`crates/cloudmail/tests/support`).
- `crates/cloudmail-gtk/src/`: GTK 4 + WebKitGTK 6.0 app (Rust 1.95+, pinned `omui`).
  - `ui/mod.rs` (window state, lazy WebKitGTK `WebView`, async Secret Service keyring, `/api/boot` startup, `/api/watch` WS push with reconnect backoff, bounded LRU `thread_cache`, open coalescing, 0ms SQLite hydration & SWR), `ui/rows.rs` (virtualized `gtk::ListView` with recycled row widgets), `ui/html.rs` (thread-safe off-thread `ammonia` HTML sanitizer cache + theme CSS), `ui/compose.rs`, `ui/labels.rs`, `ui/people.rs` (admin user management), `ui/settings.rs` (local cache toggle), `ui/shortcuts.rs` (pinned to `README.md`), `ui/devscript.rs`.
  - `cache.rs` (default-on `0600` SQLite cache under `$XDG_CACHE_HOME/cloudmail/cache.db`, `DELETE` journal + `MEMORY` temp store: metadata across boxes + bounded 200-thread / 50 MiB LRU `thread_details` for 0ms startup/reading and full-mailbox Recall `~` search; wiped on disable, `401`, account switch, or `machine remove`), `drafts.rs` (local crash-recovery net under open compose windows only; real drafts live on the Worker), `format.rs` (localized dates/sizes), `recall_client.rs`, `files.rs`, `util.rs`, `i18n/en.json`, `style.css`.
  - Installed at `/usr/lib/cloudmail/cloudmail-gtk` (compat shim `/usr/bin/cloudmail-gtk` from `data/cloudmail-gtk`). Wayland app id is `cloudmail` (`data/cloudmail.desktop`); D-Bus id stays `com.ferdousbhai.Cloudmail`.
- `worker/`: TypeScript Worker built by `cf` + Vite (`vite.config.ts` minifies `?raw` web assets and sets `inlineConst: false` to avoid duplicating `tldts`'s 69 KB suffix table).
  - `src/index.ts` (lazy-imports `ingest.ts`, `web.ts`, `firstrun.ts` to keep HTTP cold starts lean; wires `ctx.exports.Watchers` into `env.WATCHERS`), `src/api.ts` (`/api/*` incl. single-RTT `/api/boot`, `/health`, `/invite/*`), `src/ingest.ts` (inbound email + auth/screening/threading), `src/store.ts`, `src/drafts.ts`, `src/labels.ts`, `src/forward.ts`, `src/mailboxes.ts`, `src/users.ts` (`API_TOKEN` secret = admin `owner`), `src/limits.ts`, `src/shared.ts`, `src/watchers.ts` (per-user SQLite Hibernating DO `Watchers` for `/api/watch` WS + durable undo-send alarms), `src/util.ts`.
  - Web & MCP: `src/web.ts`, `src/signin.ts` (OIDC for Cloudflare/Google, D1 sessions, `Clear-Site-Data` on logout), `src/extras.ts` (piles, snooze, sanitized bodies, scheduled undo send, web boot), `src/mcp.ts` (Streamable HTTP JSON-RPC at `/mcp`, calls `handleApi`, never deletes mail), `src/oauth.ts` (OAuth 2.1 server, `/api/mcp/clients`), `web/` (zero-dep PWA bundled with `?raw`, in-tab RAM + mounted iframe pool + bounded per-account IndexedDB SWR cache + `sw.js` CSP-preserving body cache; preview via `bun --preload ./test/runtime.ts dev/web-preview.ts`).
  - First-run Deploy button: `src/firstrun.ts` (PKCE OAuth via `site/`), `src/provision.ts`, `src/migrate.ts`, `src/migrations.ts`. D1 schema in `migrations/` (`0001`-`0018`). Tests in `test/` (bun + `test/runtime.ts` workerd shim).
- `skills/cloudmail/SKILL.md`: compiled into CLI via `include_str!` in `docs.rs`.
- `manifest.json`, `plugin/`: Omarchy bar widget (`ferdousbhai.cloudmail`, installed via `omarchy plugin add`, separate from package). `Widget.qml` runs `check.sh` (`cloudmail bar --json`, falling back to `inbox --unread` + `screener` on older CLIs) at start, every fifteen minutes, and on card open; `Card.qml` renders plain text only; `open.sh` launches `cloudmail open`. Tested headless via `bin/check-plugin` + `tests/plugin/`; `preview.png` generated by `tests/plugin/preview.sh`.
- `site/`: static OAuth redirect page (`cloudmail-oauth.{html,js}`) for the Deploy button.
- `bin/`, `packaging/`: `bin/check`, `bin/check-changed` (shared copy, see `SHARED_SUPPORT.md`), `bin/check-plugin`, `bin/build-package`, `bin/release*`, `bin/verify-release`, `packaging/aur/cloudmail/PKGBUILD`, `packaging/check-links.sh` (shared-lib / glibc floor gate), `packaging/repo/`.

## Commands

```sh
bin/check                                   # full suite: fmt, clippy, Rust tests, GTK QA, worker, plugin, packaging, link check
bin/check --changed                         # only groups affected by diff (.githooks/pre-push runs this)
cargo fmt --all -- --check
cargo clippy --locked -p cloudmail-api -p cloudmail --all-targets -- -D warnings   # add -p cloudmail-gtk with gtk4 + webkitgtk-6.0
cargo test --locked -p cloudmail-api -p cloudmail
cd worker && npm ci && bun test && bun run typecheck
```

- Enable pre-push hook: `git config core.hooksPath .githooks`.
- Missing GTK4/WebKitGTK or Quickshell fails `bin/check`; opt out explicitly with `CLOUDMAIL_CHECK_NO_GTK=1` or `CLOUDMAIL_CHECK_NO_SHELL=1`. Force full run with `CHECK_ALL=1`.
- Adding a cross-directory dependency (like `README.md` -> `shortcuts.rs` or `SKILL.md` -> `docs.rs`) requires both a rule in `bin/check-changed.rules` and a case in `bin/check-changed.cases` (`bin/test-check-changed` checks them).
- Maintainer work lands directly on `main` as fast-forward commits after `bin/check` passes (no PRs).

## Invariants and gotchas

- **Rust**: edition 2024; MSRV 1.89 (`cloudmail-api`, `cloudmail`) and 1.95 (`cloudmail-gtk`); `rustfmt` `max_width = 120`. `[profile.dev.package."*"]` strips dependency DWARF for fast linking.
- **CLI contract**: piped stdout emits one JSON envelope `{ok, data, summary, breadcrumbs, meta}` (`output.rs`), never prompts (`--yes` for destructive ops), and exits 0 or 1 only (errors as JSON on stderr; classify via `error.kind`, never exit code). Every command requires an entry in `EXAMPLES` and top-level `GROUPS` in `docs.rs` (test-enforced); `cloudmail help <topic>` shares constants with `agent-guide`.
- **`GHOST_SOURCES`**: commands listing/reading threads append JSONL cards (`sources.rs`). Never mention `GHOST_SOURCES` in `SKILL.md`. Every emitted ID must parse in `cloudmail_api::open::Target` (`tests/cli.rs` enforces parity); CLI launches app with `cloudmail:thread/<id>` or `cloudmail:draft/<id>`.
- **Worker isolation & contracts**: every query touching mail, senders, mailboxes, or settings MUST scope by `user_id` (`worker/test/users.test.ts`). Only admin (`owner`) runs `setup`, manages users, and adds/routes mailboxes. Under `/api/drafts`, never return plain `"not found"` (CLI uses that to detect pre-draft workers as `worker_outdated`). Never bounce inbound parse/store errors: save raw mail in R2 under `failed/`.
- **Worker tooling (`cf` only)**: use `cf` for all Cloudflare tasks (search via `cf cli search "<task>"`). Never use Wrangler as a command, config, or dependency (only `setup.rs` reads legacy `wrangler.jsonc` names). `cf` 1.0 sets secrets via `workers secrets bulk-edit --file /dev/stdin` (never in argv). Committed lockfile is `worker/package-lock.json` (`npm ci`); `worker/install.json` is untracked user state.
- **GTK app**: every visible string goes through `omui::tr` / `tr!` / `trn!` and must match `src/i18n/en.json` (catalog test fails on missing or unused keys); dynamic labels re-render on locale change via `ui::Live` or `omui::i18n::bind`/`on_change`. Dates/sizes come from `src/format.rs`, never `cloudmail_api::text`. Mutations run via `util::write` (`omui::background`, holds app until done); reads via `util::run`. Never run `draft send` in tests against real accounts.
- **Isolated tests & previews**: never hit real accounts, the user's session bus, or the live desktop. Preview themes with `crates/cloudmail-gtk/dev/preview.sh <png> [theme-dir]` (nested Hyprland + `dev/fake-worker`, `CLOUDMAIL_SCRIPT`). Run UI flows via Broadway: `crates/cloudmail-gtk/dev/qa.sh <qa-binary> crates/cloudmail-gtk/dev/qa/*.jsonl` (built with `--features qa`, fails on any GLib warning; `<script>.args` passes CLI args, `app.open-link` tests second-instance links, `<script>.state` / `.state-after` check disk state, `da.json` tests locale switch, `attachment.txt` answers file picker). Release/PKGBUILD builds omit `qa`.
- **Test-pinned docs**: `README.md` desktop keys table is checked verbatim by `shortcuts.rs`; `bin/check-plugin` greps `README.md` for `## Install`, `<img src="preview.png"`, and `every fifteen minutes`; `packaging/repo/test.sh` and `bin/release` pin the exact SHA-256 `install.sh` blocks in `README.md` and `skills/cloudmail/SKILL.md`; `docs.rs` checks that every `cloudmail ` line in `SKILL.md` names a real subcommand.
