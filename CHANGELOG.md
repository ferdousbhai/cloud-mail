# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- Cloudmail is now only for mail on domains you own, through your Cloudflare worker. HEY, Gmail and iCloud Mail
  are no longer shown, searched, screened or sent from here. Use these for them:
  - HEY: [`hey`](https://github.com/basecamp/hey-cli), HEY's own CLI.
  - Gmail: [`gws`](https://github.com/googleworkspace/cli), Google's CLI.
  - iCloud Mail: [iCloud for Omarchy](https://github.com/ferdousbhai/icloud-for-omarchy), which is getting it.
- Removed with them: `cloudmail account add|list|login|remove`, `cloudmail init --link`, `cloudmail senders
  --account` and `--disagreeing`, the folders `feed`, `paper_trail`, `set_aside` and `reply_later`, the app's
  Accounts window and HEY's boxes (keys 6 to 9), and running without a worker. `cloudmail senders` lists the
  worker's decisions as `{email, name, status, decided_at}`.
- Nothing is deleted from an account that was linked: its mail and drafts stay as they are, and so do the Gmail
  filters (marked by `Cloudmail/…` labels) and iCloud Mail rules (named `Cloudmail Screener: …`) that held the
  Screener's decisions for it, which can be removed there. On this computer an `[accounts.…]` section in
  `config.toml` is ignored, and dropped when the file is next written; Gmail's sign-in under
  `~/.config/cloudmail/gws`, the `gws` Cloudmail installed under `~/.local/share/cloudmail/gws` and a Gmail client
  secret in the keyring are no longer used, and can be deleted.
- The worker no longer answers `POST /api/senders/lookup` and `POST /api/senders/batch`, which only linked
  accounts used. Update it with `cloudmail setup`.
- The packages no longer suggest `icloud-session`.
