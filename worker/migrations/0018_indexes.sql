-- Composite and partial user-scoped indexes for hot thread, pile, count, draft, and sender queries.
CREATE INDEX drafts_reply_to ON drafts (user_id, reply_to_message_id);
CREATE INDEX drafts_send_at ON drafts (user_id, send_at) WHERE send_at > 0;
CREATE INDEX threads_user_last ON threads (user_id, last_at DESC);
CREATE INDEX threads_unread ON threads (user_id, folder, last_at DESC) WHERE unread = 1;
CREATE INDEX threads_reply_later ON threads (user_id, last_at DESC) WHERE reply_later = 1;
CREATE INDEX threads_set_aside ON threads (user_id, last_at DESC) WHERE set_aside = 1;
CREATE INDEX threads_snoozed ON threads (user_id, snoozed_until) WHERE snoozed_until IS NOT NULL;
CREATE INDEX senders_status_decided ON senders (user_id, status, decided_at DESC);
