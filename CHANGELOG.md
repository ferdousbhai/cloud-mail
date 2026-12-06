# Changelog

What changed since the last release, for its notes: the notes themselves are the message of each release's tag
(`git tag -n99 v0.9.0`, or the release on GitHub). CONTRIBUTING.md, "Releasing", says how this file is used.

## Unreleased

- In Drafts, the chosen draft stays selected when the list is read again (as the window comes back to the front,
  or after a draft is saved, sent or deleted). Before, Enter could then open a different draft.
- The window no longer wakes every frame while it is open: it checks its width only when it is laid out again.
