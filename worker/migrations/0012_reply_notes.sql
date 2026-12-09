-- Reply notes: what the user wants a reply from this mailbox to follow (tone, a signature, standard answers), free
-- text that an agent reads before it drafts one. '' when there are none.
ALTER TABLE mailboxes ADD COLUMN reply_notes TEXT NOT NULL DEFAULT '';
