# Contributing to Cloudmail

Issues and pull requests: [github.com/ferdousbhai/cloud-mail](https://github.com/ferdousbhai/cloud-mail).
Architecture index and coding invariants: [AGENTS.md](AGENTS.md).

## Development

Requirements: Rust 1.89+ (1.95+ for `cloudmail-gtk`), Bun, Node.js 22.18+ with npm, and (for the desktop app) GTK 4.16+ and WebKitGTK 6.0.

```sh
cd worker && npm ci
bun run types                        # generate Worker types via cf from cloudflare.config.ts
bun test && bun run typecheck
bin/check                            # fmt, clippy, Rust tests, GTK QA, worker, bar widget, packaging, link check
```

- Enable the pre-push hook once per clone: `git config core.hooksPath .githooks` (`NO_CHECK=1` skips it).
- Missing GTK4/WebKitGTK or Omarchy's Quickshell fails `bin/check` instead of silently skipping; pass `CLOUDMAIL_CHECK_NO_GTK=1` or `CLOUDMAIL_CHECK_NO_SHELL=1` to opt out (CI sets the latter).
- Both `.githooks/pre-push` and `main` pushes in `.github/workflows/check.yml` run `bin/check --changed`, selecting groups from `bin/check-changed.rules`. Unmatched paths, `CHECK_ALL=1`, PRs, tags, manual runs, and the nightly run check everything.
- Tests never touch real accounts or your session bus: CLI tests (`crates/cloudmail/tests/cli.rs`) run an in-process mock worker and private `dbus-daemon` (`crates/cloudmail/tests/support`); GTK QA uses `crates/cloudmail-gtk/dev/fake-worker` on Broadway.

## Worker and first-run OAuth

- The Worker builds and deploys via Cloudflare's `cf` CLI and `@cloudflare/vite-plugin` (`worker/cloudflare.config.ts`, `worker/vite.config.ts`); Wrangler is not used. `cloudmail setup` writes untracked `worker/install.json` (and copies packaged worker source from `/usr/share/cloudmail/worker` to `~/.local/share/cloudmail/worker`).
- The Deploy to Cloudflare button ([docs/deploy.md](docs/deploy.md)) forks `worker/` into Workers Builds (`cf deploy`). Without `install.json`, default names create the D1 database and R2 bucket, and the Worker applies its own bundled SQL migrations on first request (`src/migrate.ts`, recording in `d1_migrations` so `cf d1 migrations apply` never double-applies).
- First-run browser setup (`/setup`) authenticates through one public PKCE OAuth client on the maintainer's Cloudflare account (*Manage Account › OAuth clients*: grant `authorization_code`, response `code`, token auth `none`, redirect `https://ferdousbhai.com/cloudmail-oauth`, scopes in `OAUTH.scopes` in `worker/src/firstrun.ts`, client ID in `OAUTH.clientId`). The redirect page `site/cloudmail-oauth.{html,js}` is hosted at `/cloudmail-oauth.{html,js}` (strict `'self'` script CSP) and must stay in sync with `firstrun.ts`.

## Releasing

1. Bump `version` in `Cargo.toml` and `pkgver` in `packaging/aur/cloudmail/PKGBUILD`.
2. Move release notes from `CHANGELOG.md` into the tag message and empty the unreleased section.
3. If `packaging/repo/install.sh` changed since the last release, update the pinned version and SHA-256 in `README.md` and `skills/cloudmail/SKILL.md` (`packaging/repo/test.sh` and `bin/release` enforce this).
4. Commit and push an annotated tag:

```sh
git tag -a v0.14.0 -F notes.md --cleanup=verbatim && git push origin main v0.14.0
```

Pushing a version tag triggers `.githooks/pre-push` -> `bin/release-on-tag` in the background (`CLOUDMAIL_NO_AUTO_RELEASE=1` disables it; logs go to `~/.local/state/cloudmail/release-<version>.log`):

- Drafts the GitHub release from the tag message, then runs `bin/release <version>`.
- Waits for the tag's full `Check` run and native `packages.yml` build (`x86_64` + `aarch64`; ARM uses Arch Linux ARM's rootfs verified against `packaging/archlinuxarm.asc` via `bin/arch-arm-image`; workflow Actions are commit-pinned).
- Verifies commit, package metadata, and GitHub build provenance (`gh attestation verify`) for both architectures before signing packages and repo DBs (`[cloudmail]`, `[cloudmail-aarch64]`) with the local offline GPG key.
- Publishes the release, updates the `omarchy-pkgs` PR if open, and sends a desktop notification.
- After publication, `verify-release.yml` tests the live release on native x86_64 and ARM runners, and `release-binaries.yml` builds and attaches static musl CLI archives + `SHA256SUMS` (also runnable manually to backfill a tag).

Manual tools: `bin/release <version> [CI-run-id]`, `bin/build-package <arch>`, `bin/verify-release <version> <arch>` (ARM needs `ARM_BUILD_IMAGE` from `bin/arch-arm-image <name>`).
