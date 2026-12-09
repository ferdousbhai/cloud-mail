-- Agents that can't run the cloudmail command (claude.ai's custom connectors, phone apps) use a person's mail through
-- MCP at https://<web host>/mcp (src/mcp.ts). They sign in with OAuth 2.1 (src/oauth.ts): the app registers itself, the
-- person signs in to the web client and says yes, and the app gets tokens that open that person's mail alone.

-- An app that registered itself (RFC 7591). Its name is what it said it is; the consent page shows it beside the
-- address it sends the person back to. Most are public (PKCE, no secret); one that asked for a secret has its SHA-256.
CREATE TABLE mcp_clients (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  -- JSON array; an authorization request's redirect_uri must be one of them, exactly.
  redirect_uris TEXT NOT NULL,
  secret_hash TEXT,
  created_at INTEGER NOT NULL
);

-- A person said yes to an app: `cloudmail mcp list` shows these, and `mcp revoke` ends one with its tokens.
CREATE TABLE mcp_grants (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL,
  client_id TEXT NOT NULL,
  -- Where the person was sent back to when they said yes: what `mcp list` names the app by, with its name.
  redirect_uri TEXT NOT NULL,
  scope TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  -- When it last got a token or used one (kept to the nearest ten minutes).
  used_at INTEGER NOT NULL
);
CREATE INDEX mcp_grants_user ON mcp_grants (user_id);
CREATE INDEX mcp_grants_client ON mcp_grants (client_id);

-- An authorization code, kept as a SHA-256 hash: it works once, within two minutes, for the client, redirect URI and
-- PKCE challenge (S256) it was given for. grant_id is set when it is traded, so a second try can revoke what the first
-- one got. redirect_given: the authorization request named redirect_uri, so the token request must name the same.
CREATE TABLE mcp_codes (
  hash TEXT PRIMARY KEY,
  client_id TEXT NOT NULL,
  user_id TEXT NOT NULL,
  redirect_uri TEXT NOT NULL,
  redirect_given INTEGER NOT NULL,
  challenge TEXT NOT NULL,
  scope TEXT NOT NULL,
  expires_at INTEGER NOT NULL,
  grant_id TEXT
);

-- Access tokens (an hour) and refresh tokens (30 days; each use gives a new one), kept only as SHA-256 hashes. A
-- refresh token once used stays here, `used`, until it would have expired: used again, it ends its grant.
CREATE TABLE mcp_tokens (
  hash TEXT PRIMARY KEY,
  grant_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('access', 'refresh')),
  used INTEGER NOT NULL DEFAULT 0,
  expires_at INTEGER NOT NULL
);
CREATE INDEX mcp_tokens_grant ON mcp_tokens (grant_id);
