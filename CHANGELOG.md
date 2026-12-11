# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- `cloudmail setup` and `cloudmail web google` set their Worker secret again: cf 1.0, pinned since the last
  release, no longer reads it from stdin (`--body @/dev/stdin` failed with "Invalid JSON in --body"). The value now
  goes as cf's `--text`, and every command setup shows or names in an error has it as `***`.

