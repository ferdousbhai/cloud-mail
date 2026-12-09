-- Sending limits (src/limits.ts) count sends, one row each. Before a message goes to the Email Service, a single
-- statement adds its row only if the user's last hour and last day still have room, so two sends at the same moment
-- can't both take the last place. The row stays when the Email Service took the message, and when there is no telling
-- (an error that may have come after it went); it goes when the service refused the message outright. Rows older than
-- a day go as the user's next send is counted.
CREATE TABLE sends (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL,
  -- When it went to the Email Service (Unix ms).
  at INTEGER NOT NULL
);
CREATE INDEX sends_user ON sends (user_id, at);
-- What was sent in the last day still counts.
INSERT INTO sends (id, user_id, at)
  SELECT 's_' || id, user_id, date FROM messages WHERE outgoing = 1 AND date > CAST(strftime('%s', 'now') AS INTEGER) * 1000 - 86400000;
