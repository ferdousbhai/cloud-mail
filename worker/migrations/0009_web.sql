-- The web client (`cloudmail web enable`): who may sign in, and the HEY- and Gmail-like ways of keeping mail.

-- A sign-in email (verified by Cloudflare Access) that opens a user's mail in the browser. A user's own mailbox
-- addresses sign in as them without a row here; this is for anything else (the address they had before).
CREATE TABLE web_logins (
  email TEXT PRIMARY KEY,
  user_id TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX web_logins_user ON web_logins (user_id);

-- Where an approved sender's mail is read: the Imbox, The Feed (newsletters) or the Paper Trail (receipts).
-- NULL is the Imbox.
ALTER TABLE senders ADD COLUMN category TEXT CHECK (category IN ('imbox', 'feed', 'paper_trail'));

-- Reply Later and Set Aside take a thread out of the Imbox into a pile of its own; a snoozed thread is away until
-- the time given (Unix ms), then back in the Imbox as if it had just come.
ALTER TABLE threads ADD COLUMN reply_later INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN set_aside INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN snoozed_until INTEGER;

-- Undo send: a draft given a time to go out (Unix ms) is sent then, unless it is taken back first. -1 while it
-- is being sent; NULL for a draft that waits for nobody. A send that failed says why, and the draft stays.
ALTER TABLE drafts ADD COLUMN send_at INTEGER;
ALTER TABLE drafts ADD COLUMN send_error TEXT;
