-- Shared mailboxes: a mailbox belongs to one user or several (`cloudmail mailbox share`). Each member is sent their own
-- copy of its mail, as mail to two people here is, with their own Screener decisions, labels and read state, and may
-- send from it. Everything from before is its one user's. mailboxes.user_id and mailboxes.position are no longer read;
-- they stay so a worker one version back keeps working until the new one is deployed.
CREATE TABLE mailbox_members (
  email TEXT NOT NULL,
  user_id TEXT NOT NULL,
  -- Where the mailbox comes in this member's own list: their first is their default From.
  position INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (email, user_id)
);
CREATE INDEX mailbox_members_user ON mailbox_members (user_id, position);
INSERT INTO mailbox_members (email, user_id, position, created_at) SELECT email, user_id, position, created_at FROM mailboxes;
