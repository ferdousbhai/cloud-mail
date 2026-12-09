# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- `cloudmail setup` installs the worker's dependencies with `npm ci`, from the `package-lock.json` the worker now
  ships, so a deploy uses the versions the worker's tests ran on; `npm install` took the newest that `package.json`
  allowed. A newer lockfile, as well as a newer `package.json`, makes setup install them again.
