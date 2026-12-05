-- Drafts: a message written (by its owner, or by an assistant for them) and not yet sent. One is
-- sent, changed or deleted by its owner alone; nothing goes out until `POST /api/drafts/:id/send`.
CREATE TABLE drafts (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL,
  -- "Name <address>" or an address of one of the user's mailboxes; '' for their first.
  from_address TEXT NOT NULL DEFAULT '',
  -- JSON arrays of {name, email}.
  to_json TEXT NOT NULL DEFAULT '[]',
  cc_json TEXT NOT NULL DEFAULT '[]',
  bcc_json TEXT NOT NULL DEFAULT '[]',
  subject TEXT NOT NULL DEFAULT '',
  text_body TEXT NOT NULL DEFAULT '',
  -- The message this is a reply to (messages.id), so it threads when sent.
  reply_to_message_id TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX drafts_user ON drafts (user_id, updated_at);

CREATE TABLE draft_attachments (
  id TEXT PRIMARY KEY,
  draft_id TEXT NOT NULL,
  filename TEXT NOT NULL,
  mime_type TEXT NOT NULL,
  size INTEGER NOT NULL,
  r2_key TEXT NOT NULL
);
CREATE INDEX draft_attachments_draft ON draft_attachments (draft_id);
