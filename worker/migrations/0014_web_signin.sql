-- The web client signs people in itself, with OpenID Connect, in place of Cloudflare Access: the admin with their
-- Cloudflare account, everyone else with Google (`cloudmail web cloudflare|google`). No one-time email codes, so a
-- mailbox's address no longer signs anyone in.

-- One row: how sign-in is set up.
CREATE TABLE web_signin (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  -- The OAuth client the admin made in their Cloudflare account (private; PKCE, no secret), and the admin's Cloudflare
  -- user id (the API's /user id), which a Cloudflare sign-in's id_token must name as its `sub`.
  cloudflare_client_id TEXT NOT NULL DEFAULT '',
  admin_cloudflare_id TEXT NOT NULL DEFAULT '',
  -- A Google OAuth web client; its secret is the Worker secret GOOGLE_CLIENT_SECRET, never kept here.
  google_client_id TEXT NOT NULL DEFAULT '',
  -- The key (hex) sessions and sign-ins in progress are signed with: made by the Worker the first time it needs one.
  session_key TEXT NOT NULL DEFAULT '',
  updated_at INTEGER NOT NULL DEFAULT 0
);
INSERT INTO web_signin (id) VALUES (1);

-- A browser signed in: its cookie carries the id, kept here only as a SHA-256 hash. Signing out deletes the row, and so
-- does `cloudmail user revoke`; a session also ends when what let it in changes (the admin's recorded Cloudflare id, a
-- Google address taken away or given to someone else, a sign-in turned off).
CREATE TABLE web_sessions (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL,
  -- 'cloudflare' or 'google', and whom it named: the Cloudflare user id, or the Google address.
  provider TEXT NOT NULL CHECK (provider IN ('cloudflare', 'google')),
  identity TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);
CREATE INDEX web_sessions_user ON web_sessions (user_id);

-- web_logins now holds Google addresses alone, each opening one user's mail. The admin signs in with Cloudflare.
DELETE FROM web_logins WHERE user_id = 'owner';
