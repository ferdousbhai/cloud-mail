# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- Fixed in the worker: a draft that is being sent can't be changed or deleted until its send ends, and can't be
  scheduled to go again. An edit or a delete that came while it went could change what was sent or remove its files
  as they were read; now each is a 409 and the draft goes as it was when it was taken. A draft kept after a send that
  may have gone can still be deleted.
- `cloudmail setup` installs the worker's dependencies with `npm ci`, from the `package-lock.json` the worker now
  ships, so a deploy uses the versions the worker's tests ran on; `npm install` took the newest that `package.json`
  allowed. A newer lockfile, as well as a newer `package.json`, makes setup install them again.
