-- Sending limits: before a message goes out, the worker counts the messages its user sent in the last hour and the
-- last day (messages.date, Unix ms). Sent mail only, so the count reads no received mail.
CREATE INDEX messages_sent ON messages (user_id, date) WHERE outgoing = 1;
