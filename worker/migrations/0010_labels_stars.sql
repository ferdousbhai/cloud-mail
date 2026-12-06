-- Gmail's stars and labels, beside HEY's Imbox, The Feed, Paper Trail and the Screener (which stay as they are).

-- One star a thread, as Gmail shows it: on or off.
ALTER TABLE threads ADD COLUMN starred INTEGER NOT NULL DEFAULT 0;
CREATE INDEX threads_starred ON threads (user_id, last_at DESC) WHERE starred = 1;

-- A user's own labels, each with a colour (#rrggbb). A name is one user's once, whatever its case.
CREATE TABLE labels (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL,
  name TEXT NOT NULL,
  color TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX labels_user_name ON labels (user_id, name COLLATE NOCASE);

-- Which threads carry which labels; several a thread.
CREATE TABLE thread_labels (
  thread_id TEXT NOT NULL,
  label_id TEXT NOT NULL,
  PRIMARY KEY (thread_id, label_id)
);
CREATE INDEX thread_labels_label ON thread_labels (label_id);
