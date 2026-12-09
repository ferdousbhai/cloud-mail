-- The web client's Imbox, The Feed and Paper Trail are gone: an approved sender's mail is in the Inbox, as it is in
-- the CLI and the desktop app, so where each sender's mail went is no longer kept.
ALTER TABLE senders DROP COLUMN category;
