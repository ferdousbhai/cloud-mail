# Contributing to Cloudmail

Thanks for taking a look. Issues and pull requests are welcome at
[github.com/ferdousbhai/cloud-mail](https://github.com/ferdousbhai/cloud-mail).

## Development

You need Rust 1.89+ (1.95+ for the desktop app, `cloudmail-gtk`), Bun and Node.js with npm, and for the desktop app
GTK 4 and WebKitGTK 6.0.

```sh
cd worker && npm ci
bun run types                        # cf workers types, from cloudflare.config.ts
bun test && bun run typecheck

bin/check                            # everything: rustfmt, clippy, Rust tests, worker tests and types, packaging
```

With `git config core.hooksPath .githooks`, every push of a branch runs `bin/check` first and stops if it
fails (`NO_CHECK=1` skips it). GitHub runs the same script on every push (`.github/workflows/check.yml`), in an
Arch Linux container with GTK 4 and WebKitGTK 6.0. Without those two `bin/check` fails rather than skip the desktop
app; `CLOUDMAIL_CHECK_NO_GTK=1 bin/check` checks the rest on a machine that cannot build it. The bar widget
(`bin/check-plugin`) needs Omarchy's Quickshell the same way, and `CLOUDMAIL_CHECK_NO_SHELL=1` leaves it out, as
GitHub's run does. GitHub also
builds releases: the packages on a version tag, and the CLI archives once a release is published.

The hook, and GitHub for a push to `main`, run it as `bin/check --changed`: only the groups of checks the push can
affect, by the table in `bin/check-changed.rules`, named first with those it skips. Anything it cannot place runs
everything, and `CHECK_ALL=1` asks for that. Everything still runs for a version tag, a pull request, and on `main`
every night.

## The worker

The worker deploys with Cloudflare's `cf` CLI from `worker/cloudflare.config.ts`, which reads the
install's names and IDs from `worker/install.json`. `cloudmail setup` writes that file and it is not
committed (an install made before cf has a generated `wrangler.jsonc` instead; setup carries its
names over). `cf` builds the worker through Cloudflare's Vite plugin (`worker/vite.config.ts`); Wrangler
is not used, as a command, a config file or a dependency.
Mail that can't be parsed or stored is never bounced: the raw message is kept in R2 under `failed/`.

The Deploy to Cloudflare button ([docs/deploy.md](docs/deploy.md)) deploys `worker/` from a fork with Workers
Builds, whose deploy command is the `deploy` script in `worker/package.json` (`cf deploy`). There is no install.json
there, so the config's defaults stand in and `cf deploy` creates the D1 database and R2 bucket they name. Nothing
runs `cf d1 migrations apply` in that build, so the Worker applies its own migrations on its first request
(`src/migrate.ts`, bundled with Vite's `import.meta.glob`; it keeps cf's `d1_migrations` record, so the two never
apply a file twice). The Worker then sets itself up at `/setup` (`src/firstrun.ts`, `src/provision.ts`), signing
its owner in to Cloudflare with OAuth.

That sign-in uses one OAuth client on the maintainer's Cloudflare account (*Manage Account › OAuth clients*). It is a
public client: authorization code with PKCE, token authentication `none`, grant type `authorization_code`, response
type `code`, the one redirect URL `https://ferdousbhai.com/cloudmail-oauth`, and the scopes in `OAUTH.scopes` in
`src/firstrun.ts`, all required. Its client ID goes in `OAUTH.clientId`, and it needs a logo, a client URL and the
domain check before it can be made public. The redirect page is `site/cloudmail-oauth.html` with
`site/cloudmail-oauth.js`. They are published on that site as `/cloudmail-oauth.html` and `/cloudmail-oauth.js`
(its CSP allows scripts from `'self'`), and change only with it.

Packages install the worker source under `/usr/share/cloudmail/worker`. `cloudmail setup` copies it
to `~/.local/share/cloudmail/worker` and deploys from there.

## Tests

`crates/cloudmail-api` is the worker's `Client`, shared by the CLI and the app. Tests and headless runs never touch
a real account: the CLI's tests (`crates/cloudmail/tests/cli.rs`) answer as the worker from an in-process HTTP
server, and the app's QA from `crates/cloudmail-gtk/dev/fake-worker`, both with made-up mail. The CLI tests never
reach the real session bus: each that needs one starts a private `dbus-daemon` (the `dbus` package) with a stand-in
for the Secret Service (`crates/cloudmail/tests/support`); every other test runs with no session bus at all.

## Releasing

Bump `version` in `Cargo.toml` and `pkgver` in the PKGBUILD. `CHANGELOG.md` holds what changed since the last
release that its notes must say: put it in the tag's message and empty the section. If `packaging/repo/install.sh` changed
since the last release, point the install commands in the README and `skills/cloudmail/SKILL.md` at
this version and the file's new SHA-256 (`packaging/repo/test.sh` says which pages; `bin/release`
refuses a release whose pages name an install.sh that is not its own). Commit, then push an annotated
tag whose message is the release notes:

```sh
git config core.hooksPath .githooks          # once per clone
git tag -a v0.3.2 -F notes.md --cleanup=verbatim && git push origin main v0.3.2
```

Pushing the tag is the release: the pre-push hook starts `bin/release-on-tag` in the background.
It drafts the GitHub release from the tag's message, then runs `bin/release`. The native
package workflow, which runs only for version tags, builds and tests unsigned x86_64 and aarch64 packages, and GitHub
attests each package's provenance: that workflow, this repository, the tag and its commit. The aarch64 one is built in
Arch Linux ARM's root filesystem, which `bin/arch-arm-image` imports only once its signature verifies against the Arch
Linux ARM Build System key the repository pins (`packaging/archlinuxarm.asc`). The workflows' Actions are pinned by
commit. The release command
waits for the tag's own Check run, which is always the full check, and for that exact commit's successful package run, verifies each artifact's source commit and
package metadata, refuses a package without that attestation (`gh attestation verify`), and signs the packages and both
repository databases locally. The private
signing key never goes to GitHub. `[cloudmail]` serves x86_64; `[cloudmail-aarch64]` serves ARM,
and the installer chooses the native repository automatically.

After publication, GitHub verifies the exact release on native Arch and Arch Linux ARM
runners. Failed verification reports an error without deleting a release or tag. Run
`bin/verify-release <version> <architecture>` manually on a matching native host; ARM requires
`ARM_BUILD_IMAGE` pointing to an Arch Linux ARM Docker image, which `bin/arch-arm-image <name>` makes. `bin/build-package <architecture>`
builds an unsigned package locally with the same native-container process used by CI.

The release hook then moves the omarchy-pkgs pull request to the new version (while open).
A desktop notification reports the outcome; the log is in
`~/.local/state/cloudmail/release-<version>.log`. `bin/release <version> [CI-run-id]` also works
by hand, and `CLOUDMAIL_NO_AUTO_RELEASE=1 git push …` pushes a tag without releasing it.

When the release is published, the `release-binaries` GitHub Actions workflow builds the `cloudmail`
CLI for Linux (x86_64 and aarch64, static musl) and attaches the archives and a `SHA256SUMS` file
to it. Run it by hand from the Actions tab, giving a tag, to backfill an older release.
