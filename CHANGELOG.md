# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- Drafts are listed a page at a time, each by its first words. `GET /api/drafts` and the web client's first load gave
  every draft whole, with its file records, so a large collection could use up the worker's memory and Drafts would
  not open. A page is now 50 drafts (`limit`, up to 200) of `snippet` and `attachment_count`; `GET /api/drafts/:id`
  gives one whole. `next_cursor` goes on from the last draft by time and ID, so drafts saved in the same millisecond
  are all reached.
- The desktop app and the web client load more drafts as you go down the list ("Show more" on the web), and read a
  draft whole when you open it.
- `cloudmail draft list` still lists every draft, and takes `--limit` and `--cursor`. Its JSON has `attachment_count`
  in place of `attachments`; `draft show` has the files.
- MCP: `list_drafts` takes `limit` and `cursor`, and `list_threads` pages `drafts` with `cursor`; both give
  `next_cursor`.
- Update the app and the CLI along with the worker: v0.14.0 and earlier show only the newest 50 drafts of an updated
  worker, with no first words. The new ones work with an older worker.
