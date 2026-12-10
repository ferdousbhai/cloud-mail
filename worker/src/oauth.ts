/**
 * OAuth 2.1 for apps that use a person's mail through MCP (src/mcp.ts): claude.ai's custom connectors, phone apps. The
 * Worker is its own authorization server, on the web client's host:
 *
 * - `/.well-known/oauth-protected-resource` (RFC 9728; also with `/mcp` after it) names the resource,
 *   `https://<host>/mcp`, and this host as its authorization server. A 401 from /mcp points to it.
 * - `/.well-known/oauth-authorization-server` (RFC 8414) names the endpoints below.
 * - `POST /oauth/register` (RFC 7591): an app registers itself and its redirect URIs. It is public (PKCE, no secret)
 *   unless it asks for a secret.
 * - `GET /oauth/authorize`: the authorization code flow, with PKCE S256 alone and a redirect URI the app registered,
 *   matched exactly. A browser without a session signs in to the web client first (signin.ts brings it back here); then
 *   a consent page names the app and what it may do, and its form comes back as `POST /oauth/authorize`.
 * - `POST /oauth/token`: a code (one use, two minutes) and its verifier for an access token (an hour) and a refresh
 *   token (30 days); a refresh token for new ones, itself replaced each time. A code or a refresh token used a second
 *   time ends what it gave: whoever holds it may not be the app it was given to.
 * - `POST /oauth/revoke` (RFC 7009).
 *
 * Every code and token is random and opaque, kept in D1 only as a SHA-256 hash, with its expiry. A grant is one
 * person's yes to one app: `cloudmail mcp list` shows them and `mcp revoke` ends one (`/api/mcp/clients`), as does
 * `cloudmail user revoke`. A token opens its person's mail and nothing else, never the admin's powers.
 *
 * Not @cloudflare/workers-oauth-provider: it keeps grants and tokens in a KV namespace, which this Worker has none of
 * (`cloudmail setup` and the Deploy button would have to make one), and it wraps the Worker's whole fetch handler, which
 * routes first-run setup, the web client and the API itself.
 */
import { readJson } from "./api";
import { getSettings, mailboxes } from "./mailboxes";
import { b64url, esc, HEADERS, json64, random, sessionFor, sha256, sign, STYLE, unsign } from "./signin";
import type { Caller } from "./users";
import { error, json, newId, timingSafeEqual, toHex, webSettings } from "./util";

/** The one scope: this person's mail, to read, organize, draft and send. */
export const SCOPE = "mail";

const ACCESS_TTL_MS = 60 * 60 * 1000;
const REFRESH_TTL_MS = 30 * 24 * 60 * 60 * 1000;
const CODE_TTL_MS = 2 * 60 * 1000;
const CONSENT_TTL_S = 10 * 60;
/** How stale a grant's `used_at` may grow before a request writes it again. */
const USED_EVERY_MS = 10 * 60 * 1000;
/** An app registered and never let in is forgotten after a month, and beyond this many such apps, the oldest first. */
const UNUSED_CLIENT_MS = 30 * 24 * 60 * 60 * 1000;
const MAX_UNUSED_CLIENTS = 1000;

const PREFIX = { client: "mcp_client_", secret: "mcp_secret_", code: "mcp_code_", access: "mcp_at_", refresh: "mcp_rt_" };

interface ClientRow {
  id: string;
  name: string;
  redirect_uris: string;
  secret_hash: string | null;
  created_at: number;
}

async function hash(s: string): Promise<string> {
  return toHex(await sha256(s));
}

/** The MCP endpoint, which these tokens are for. */
export function mcpResource(url: URL): string {
  return `${url.origin}/mcp`;
}

function isOurResource(url: URL, value: string): boolean {
  const v = value.replace(/\/+$/, "");
  return v === mcpResource(url) || v === url.origin;
}

/** Where an app sends the person back to, said short: its host, or an app's own scheme. */
export function siteOf(uri: string): string {
  try {
    const u = new URL(uri);
    return u.protocol === "https:" || u.protocol === "http:" ? u.host : u.protocol;
  } catch {
    return "";
  }
}

// ---------- metadata ----------

function metadata(doc: Record<string, unknown>): Response {
  // Public documents: a browser-based client may read them from anywhere.
  return new Response(JSON.stringify(doc), {
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "public, max-age=300",
      "access-control-allow-origin": "*",
      "x-content-type-options": "nosniff",
    },
  });
}

function protectedResource(url: URL): Response {
  return metadata({
    resource: mcpResource(url),
    authorization_servers: [url.origin],
    scopes_supported: [SCOPE],
    bearer_methods_supported: ["header"],
    resource_name: "Cloudmail",
  });
}

function authorizationServer(url: URL): Response {
  const o = url.origin;
  return metadata({
    issuer: o,
    authorization_endpoint: `${o}/oauth/authorize`,
    token_endpoint: `${o}/oauth/token`,
    registration_endpoint: `${o}/oauth/register`,
    revocation_endpoint: `${o}/oauth/revoke`,
    scopes_supported: [SCOPE],
    response_types_supported: ["code"],
    response_modes_supported: ["query"],
    grant_types_supported: ["authorization_code", "refresh_token"],
    token_endpoint_auth_methods_supported: ["none", "client_secret_post", "client_secret_basic"],
    revocation_endpoint_auth_methods_supported: ["none", "client_secret_post", "client_secret_basic"],
    code_challenge_methods_supported: ["S256"],
    authorization_response_iss_parameter_supported: true,
  });
}

/** The 401 of the MCP endpoint, pointing an app at the metadata, and saying so when the token it sent was no good. */
export function unauthorized(url: URL, sentToken: boolean): Response {
  const params = [`resource_metadata="${url.origin}/.well-known/oauth-protected-resource"`, `scope="${SCOPE}"`];
  if (sentToken) params.unshift('error="invalid_token"', 'error_description="The access token is unknown, expired or revoked"');
  return new Response(JSON.stringify({ error: sentToken ? "the access token is unknown, expired or revoked" : "sign in first" }), {
    status: 401,
    headers: { "content-type": "application/json; charset=utf-8", "www-authenticate": `Bearer ${params.join(", ")}` },
  });
}

// ---------- routes ----------

function notAllowed(allow: string): Response {
  const res = error("method not allowed", 405);
  res.headers.set("allow", allow);
  return res;
}

/** The OAuth endpoints and their metadata, on the web client's host; null for any other path. */
export async function handleOAuth(req: Request, env: Env, url: URL): Promise<Response | null> {
  const path = url.pathname;
  const method = req.method;
  const get = method === "GET" || method === "HEAD";
  if (path === "/.well-known/oauth-protected-resource" || path === "/.well-known/oauth-protected-resource/mcp" || path === "/.well-known/oauth-authorization-server") {
    if (method === "OPTIONS") {
      return new Response(null, {
        status: 204,
        headers: { "access-control-allow-origin": "*", "access-control-allow-methods": "GET", "access-control-allow-headers": "mcp-protocol-version" },
      });
    }
    if (!get) return notAllowed("GET");
    return path.endsWith("/oauth-authorization-server") ? authorizationServer(url) : protectedResource(url);
  }
  if (path === "/oauth/register") return method === "POST" ? register(req, env) : notAllowed("POST");
  if (path === "/oauth/authorize") return get ? authorize(req, env, url) : method === "POST" ? decide(req, env, url) : notAllowed("GET, POST");
  if (path === "/oauth/token") return method === "POST" ? token(req, env, url) : notAllowed("POST");
  if (path === "/oauth/revoke") return method === "POST" ? revoke(req, env) : notAllowed("POST");
  return null;
}

// ---------- housekeeping ----------

/**
 * What has run out: codes and tokens past their time, grants with no token left (their last refresh token expired),
 * and apps registered a month ago that nobody let in. Run after a batch's own inserts, which it never touches.
 */
function prune(env: Env, now: number): D1PreparedStatement[] {
  return [
    env.DB.prepare("DELETE FROM mcp_codes WHERE expires_at < ?").bind(now),
    env.DB.prepare("DELETE FROM mcp_tokens WHERE expires_at < ?").bind(now),
    env.DB.prepare("DELETE FROM mcp_grants WHERE NOT EXISTS (SELECT 1 FROM mcp_tokens k WHERE k.grant_id = mcp_grants.id)"),
    env.DB.prepare("DELETE FROM mcp_clients WHERE created_at < ? AND NOT EXISTS (SELECT 1 FROM mcp_grants g WHERE g.client_id = mcp_clients.id)").bind(
      now - UNUSED_CLIENT_MS,
    ),
  ];
}

/** Ends a grant with its tokens; with `userId`, only if it is theirs. False when there was no such grant. */
export async function revokeGrant(env: Env, id: string, userId?: string): Promise<boolean> {
  const scoped = userId === undefined ? "" : " AND user_id = ?";
  const binds = userId === undefined ? [id] : [id, userId];
  const [, grant] = await env.DB.batch([
    env.DB.prepare(`DELETE FROM mcp_tokens WHERE grant_id IN (SELECT id FROM mcp_grants WHERE id = ?${scoped})`).bind(...binds),
    env.DB.prepare(`DELETE FROM mcp_grants WHERE id = ?${scoped}`).bind(...binds),
  ]);
  return !!grant.meta.changes;
}

async function findClient(env: Env, id: string | null): Promise<ClientRow | null> {
  if (!id) return null;
  return env.DB.prepare("SELECT * FROM mcp_clients WHERE id = ?").bind(id).first<ClientRow>();
}

async function activeUser(env: Env, id: string): Promise<boolean> {
  return !!(await env.DB.prepare("SELECT 1 AS hit FROM users WHERE id = ? AND revoked_at IS NULL").bind(id).first());
}

// ---------- registration (RFC 7591) ----------

const LOOPBACK = new Set(["localhost", "127.0.0.1", "[::1]"]);
/** Schemes that load, run or name something other than an app to come back to. */
const NOT_REDIRECTS = new Set(["javascript", "data", "vbscript", "file", "blob", "about", "filesystem", "ws", "wss", "ftp", "mailto", "tel", "sms"]);

/** Why a URI can't be a redirect URI, if it can't: https, http to this computer only, or an app's own scheme (RFC 8252). */
function redirectProblem(uri: string): string | null {
  if (uri.length > 2000) return "a redirect URI is too long";
  let u: URL;
  try {
    u = new URL(uri);
  } catch {
    return `${uri} is not an absolute URI`;
  }
  if (uri.includes("#")) return "a redirect URI has no fragment";
  if (u.username || u.password) return "a redirect URI has no user or password";
  const scheme = u.protocol.slice(0, -1);
  if (scheme === "https") return null;
  if (scheme === "http") return LOOPBACK.has(u.hostname) ? null : "an http redirect URI must be on this computer (localhost); use https";
  if (NOT_REDIRECTS.has(scheme)) return `a ${scheme}: URI can't be a redirect URI`;
  return null;
}

function registrationError(code: string, description: string): Response {
  return json({ error: code, error_description: description }, 400);
}

async function register(req: Request, env: Env): Promise<Response> {
  const body = await readJson<Record<string, unknown>>(req);
  if (!body || typeof body !== "object" || Array.isArray(body)) return registrationError("invalid_client_metadata", "send the app's metadata as a JSON object");
  const uris = body.redirect_uris;
  if (!Array.isArray(uris) || !uris.length || uris.length > 10 || uris.some((u) => typeof u !== "string")) {
    return registrationError("invalid_redirect_uri", "redirect_uris must list 1 to 10 URIs");
  }
  for (const u of uris as string[]) {
    const why = redirectProblem(u);
    if (why) return registrationError("invalid_redirect_uri", why);
  }
  const method = body.token_endpoint_auth_method ?? "none";
  if (method !== "none" && method !== "client_secret_post" && method !== "client_secret_basic") {
    return registrationError("invalid_client_metadata", "token_endpoint_auth_method must be none, client_secret_post or client_secret_basic");
  }
  const grants = body.grant_types ?? ["authorization_code"];
  if (!Array.isArray(grants) || grants.some((g) => g !== "authorization_code" && g !== "refresh_token")) {
    return registrationError("invalid_client_metadata", "grant_types may be authorization_code and refresh_token");
  }
  const responses = body.response_types ?? ["code"];
  if (!Array.isArray(responses) || responses.some((r) => r !== "code")) return registrationError("invalid_client_metadata", "response_types may only be code");
  if (body.client_name !== undefined && typeof body.client_name !== "string") return registrationError("invalid_client_metadata", "client_name must be a string");
  const name = ((body.client_name as string | undefined) ?? "").replace(/[\u0000-\u001f\u007f]/g, "").replace(/\s+/g, " ").trim().slice(0, 100);

  const id = PREFIX.client + random(16);
  const secret = method === "none" ? null : PREFIX.secret + random(32);
  const now = Date.now();
  await env.DB.batch([
    env.DB.prepare("INSERT INTO mcp_clients (id, name, redirect_uris, secret_hash, created_at) VALUES (?, ?, ?, ?, ?)").bind(
      id,
      name,
      JSON.stringify(uris),
      secret && (await hash(secret)),
      now,
    ),
    ...prune(env, now),
    // Anyone may register: beyond this many apps nobody let in, the oldest go.
    env.DB.prepare(
      `DELETE FROM mcp_clients WHERE id IN (SELECT c.id FROM mcp_clients c WHERE NOT EXISTS (SELECT 1 FROM mcp_grants g WHERE g.client_id = c.id)
         ORDER BY c.created_at DESC, c.rowid DESC LIMIT -1 OFFSET ?)`,
    ).bind(MAX_UNUSED_CLIENTS),
  ]);
  const res = json(
    {
      client_id: id,
      client_id_issued_at: Math.floor(now / 1000),
      client_name: name,
      redirect_uris: uris,
      grant_types: ["authorization_code", "refresh_token"],
      response_types: ["code"],
      token_endpoint_auth_method: method,
      ...(secret ? { client_secret: secret, client_secret_expires_at: 0 } : {}),
    },
    201,
  );
  res.headers.set("cache-control", "no-store");
  return res;
}

// ---------- authorization ----------

/** What a person is asked to allow, signed into the consent page's form so that it comes back unchanged. */
interface Consent {
  /** client_id */
  c: string;
  /** redirect_uri, and whether the request named it */
  r: string;
  g: 0 | 1;
  /** code_challenge */
  ch: string;
  /** state */
  s: string | null;
  /** the user who saw the page */
  u: string;
  exp: number;
}

/** Back to the app at its redirect URI, with `params` and this server's name (RFC 9207). */
function backToApp(url: URL, redirectUri: string, params: Record<string, string | null | undefined>): Response {
  const to = new URL(redirectUri);
  for (const [k, v] of Object.entries(params)) if (v !== null && v !== undefined) to.searchParams.set(k, v);
  to.searchParams.set("iss", url.origin);
  return new Response(null, { status: 303, headers: { ...HEADERS, location: to.toString() } });
}

async function authorize(req: Request, env: Env, url: URL): Promise<Response> {
  const p = url.searchParams;
  // Until the app and where it goes back to are known good, nothing goes back to it: the person is told here.
  const [client, session] = await Promise.all([
    p.getAll("client_id").length === 1 ? findClient(env, p.get("client_id")) : Promise.resolve(null),
    sessionFor(req, env),
  ]);
  if (!client) {
    return errorPage(400, "This app isn't known here", "It may have registered with another Cloudmail, or been forgotten after a month without use. Remove it from the app you were connecting and add it again.");
  }
  const uris = JSON.parse(client.redirect_uris) as string[];
  const given = p.getAll("redirect_uri");
  const redirectUri = given.length === 1 ? given[0] : given.length === 0 && uris.length === 1 ? uris[0] : null;
  if (!redirectUri || !uris.includes(redirectUri)) {
    return errorPage(400, "This sign-in doesn't check out", "The app asked to send you back to an address it didn't register. Nothing was shared.");
  }
  const state = p.get("state");
  const back = (code: string, description: string) => backToApp(url, redirectUri, { error: code, error_description: description, state });
  const twice = ["response_type", "code_challenge", "code_challenge_method", "state", "scope", "resource"].find((n) => p.getAll(n).length > 1);
  if (twice) return back("invalid_request", `${twice} is given more than once`);
  if (p.get("response_type") !== "code") return back("unsupported_response_type", "response_type must be code");
  const challenge = p.get("code_challenge") ?? "";
  if (!challenge) return back("invalid_request", "code_challenge is required: PKCE, with S256");
  if (p.get("code_challenge_method") !== "S256") return back("invalid_request", "code_challenge_method must be S256");
  if (!/^[A-Za-z0-9_-]{43}$/.test(challenge)) return back("invalid_request", "code_challenge must be the base64url SHA-256 of the code verifier");
  const resource = p.get("resource");
  if (resource !== null && !isOurResource(url, resource)) return back("invalid_target", `this server's resource is ${mcpResource(url)}`);

  if (!session) {
    return new Response(null, { status: 303, headers: { ...HEADERS, location: `/auth/login?next=${encodeURIComponent(url.pathname + url.search)}` } });
  }
  const consent: Consent = {
    c: client.id,
    r: redirectUri,
    g: given.length ? 1 : 0,
    ch: challenge,
    s: state,
    u: session.caller.id,
    exp: Math.floor(Date.now() / 1000) + CONSENT_TTL_S,
  };
  const signed = await sign(env, "mcp-consent", b64url(new TextEncoder().encode(JSON.stringify(consent))));
  return consentPage(env, session.caller, client, redirectUri, signed);
}

async function decide(req: Request, env: Env, url: URL): Promise<Response> {
  // Only the consent page itself answers it (its session cookie is SameSite=Lax as well).
  const site = req.headers.get("sec-fetch-site");
  const origin = req.headers.get("origin");
  if ((site && site !== "same-origin") || (origin && origin !== url.origin)) return errorPage(403, "Refused", "That answer didn't come from this page.");
  const session = await sessionFor(req, env);
  if (!session) return errorPage(401, "Your sign-in has expired", "Start connecting again from the app.");
  let form: FormData;
  try {
    form = await req.formData();
  } catch {
    return errorPage(400, "That answer can't be read", "Start connecting again from the app.");
  }
  const raw = form.get("request");
  const value = typeof raw === "string" ? await unsign(env, "mcp-consent", raw) : null;
  const c = value ? (json64(value) as Consent | null) : null;
  if (!c || typeof c.exp !== "number" || c.exp < Date.now() / 1000 || c.u !== session.caller.id) {
    return errorPage(400, "This request has expired", "Start connecting again from the app.");
  }
  const client = await findClient(env, c.c);
  if (!client || !(JSON.parse(client.redirect_uris) as string[]).includes(c.r)) {
    return errorPage(400, "This app isn't known here", "Remove it from the app you were connecting and add it again.");
  }
  if (form.get("decision") !== "allow") return backToApp(url, c.r, { error: "access_denied", error_description: "the person said no", state: c.s });
  const code = PREFIX.code + random(32);
  await env.DB.prepare(
    "INSERT INTO mcp_codes (hash, client_id, user_id, redirect_uri, redirect_given, challenge, scope, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
  )
    .bind(await hash(code), client.id, session.caller.id, c.r, c.g, c.ch, SCOPE, Date.now() + CODE_TTL_MS)
    .run();
  return backToApp(url, c.r, { code, state: c.s });
}

// ---------- tokens ----------

function tokenError(code: string, description: string, status = 400): Response {
  return new Response(JSON.stringify({ error: code, error_description: description }), {
    status,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store", pragma: "no-cache" },
  });
}

/** A token request's parameters: a form, as RFC 6749 has it, or JSON, which some clients send. */
async function bodyParams(req: Request): Promise<URLSearchParams | null> {
  const type = req.headers.get("content-type") ?? "";
  const text = await req.text().catch(() => null);
  if (text === null) return null;
  if (type.includes("application/json")) {
    try {
      const body = JSON.parse(text) as Record<string, unknown>;
      if (!body || typeof body !== "object" || Array.isArray(body)) return null;
      return new URLSearchParams(Object.entries(body).filter(([, v]) => typeof v === "string") as [string, string][]);
    } catch {
      return null;
    }
  }
  return new URLSearchParams(text);
}

/** The app making a token or revocation request, authenticated as it registered: its secret, or PKCE alone. */
async function clientFor(env: Env, req: Request, params: URLSearchParams): Promise<ClientRow | Response> {
  let id = params.get("client_id");
  let secret = params.get("client_secret");
  const basic = (req.headers.get("authorization") ?? "").match(/^Basic\s+(\S+)$/i);
  if (basic) {
    let pair: string;
    try {
      pair = atob(basic[1]);
    } catch {
      return tokenError("invalid_client", "the Basic credentials can't be read", 401);
    }
    // Each half form-encoded (RFC 6749 2.3.1).
    const colon = pair.indexOf(":");
    let user: string;
    try {
      user = decodeURIComponent(colon < 0 ? pair : pair.slice(0, colon));
      secret = colon < 0 ? null : decodeURIComponent(pair.slice(colon + 1));
    } catch {
      return tokenError("invalid_client", "the Basic credentials can't be read", 401);
    }
    if (id && id !== user) return tokenError("invalid_request", "client_id differs from the Basic credentials");
    id = user;
  }
  if (!id) return tokenError("invalid_client", "client_id is required", 401);
  const client = await findClient(env, id);
  if (!client) return tokenError("invalid_client", "this app isn't registered here; register it again", 401);
  if (client.secret_hash && !(secret && timingSafeEqual(await hash(secret), client.secret_hash))) return tokenError("invalid_client", "wrong client_secret", 401);
  return client;
}

async function token(req: Request, env: Env, url: URL): Promise<Response> {
  const params = await bodyParams(req);
  if (!params) return tokenError("invalid_request", "send the parameters as application/x-www-form-urlencoded");
  const client = await clientFor(env, req, params);
  if (client instanceof Response) return client;
  const resource = params.get("resource");
  if (resource !== null && !isOurResource(url, resource)) return tokenError("invalid_target", `this server's resource is ${mcpResource(url)}`);
  const grant = params.get("grant_type");
  if (grant === "authorization_code") return exchange(env, client, params);
  if (grant === "refresh_token") return refresh(env, client, params);
  return tokenError("unsupported_grant_type", "grant_type must be authorization_code or refresh_token");
}

/** A new access token and refresh token for a grant, and the statements that keep them while the grant is there. */
async function issue(env: Env, grantId: string, now: number) {
  const access = PREFIX.access + random(32);
  const refresh = PREFIX.refresh + random(32);
  const keep = async (t: string, kind: string, ttl: number) =>
    env.DB.prepare("INSERT INTO mcp_tokens (hash, grant_id, kind, expires_at) SELECT ?, id, ?, ? FROM mcp_grants WHERE id = ?").bind(
      await hash(t),
      kind,
      now + ttl,
      grantId,
    );
  return { access, refresh, statements: await Promise.all([keep(access, "access", ACCESS_TTL_MS), keep(refresh, "refresh", REFRESH_TTL_MS)]) };
}

function tokenResponse(t: { access: string; refresh: string }): Response {
  return new Response(JSON.stringify({ access_token: t.access, token_type: "Bearer", expires_in: ACCESS_TTL_MS / 1000, refresh_token: t.refresh, scope: SCOPE }), {
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store", pragma: "no-cache" },
  });
}

interface CodeRow {
  hash: string;
  client_id: string;
  user_id: string;
  redirect_uri: string;
  redirect_given: number;
  challenge: string;
  scope: string;
  expires_at: number;
  grant_id: string | null;
}

async function exchange(env: Env, client: ClientRow, p: URLSearchParams): Promise<Response> {
  const code = p.get("code") ?? "";
  const verifier = p.get("code_verifier") ?? "";
  if (!code) return tokenError("invalid_request", "code is required");
  if (!verifier) return tokenError("invalid_request", "code_verifier is required (PKCE)");
  const key = await hash(code);
  const now = Date.now();
  const row = await env.DB.prepare("SELECT * FROM mcp_codes WHERE hash = ?").bind(key).first<CodeRow>();
  if (!row || row.client_id !== client.id || row.expires_at <= now) return tokenError("invalid_grant", "the code is unknown, expired or another app's");
  const reused = async (grantId: string | null | undefined) => {
    if (grantId) await revokeGrant(env, grantId);
    return tokenError("invalid_grant", "the code was used already, so the tokens it gave are revoked");
  };
  if (row.grant_id) return reused(row.grant_id);
  const redirect = p.get("redirect_uri");
  if (row.redirect_given ? redirect !== row.redirect_uri : redirect !== null && redirect !== row.redirect_uri) {
    return tokenError("invalid_grant", "redirect_uri is not the one the code was given for");
  }
  if (!/^[A-Za-z0-9._~-]{43,128}$/.test(verifier) || b64url(await sha256(verifier)) !== row.challenge) {
    return tokenError("invalid_grant", "code_verifier doesn't match the code_challenge");
  }
  if (!(await activeUser(env, row.user_id))) return tokenError("invalid_grant", "this person can no longer use this Cloudmail");
  const grantId = newId("mc");
  const tokens = await issue(env, grantId, now);
  // Whoever sets grant_id first has the code, and keeps its grant and tokens in the same batch: a second request
  // finds the code free, or taken with a grant there to revoke, never taken by a grant still to come.
  const [claimed] = await env.DB.batch([
    env.DB.prepare("UPDATE mcp_codes SET grant_id = ? WHERE hash = ? AND grant_id IS NULL").bind(grantId, key),
    env.DB.prepare(
      `INSERT INTO mcp_grants (id, user_id, client_id, redirect_uri, scope, created_at, used_at)
       SELECT grant_id, user_id, client_id, redirect_uri, scope, ?, ? FROM mcp_codes WHERE hash = ? AND grant_id = ?`,
    ).bind(now, now, key, grantId),
    ...tokens.statements,
    ...prune(env, now),
  ]);
  if (!claimed.meta.changes) {
    const taken = await env.DB.prepare("SELECT grant_id FROM mcp_codes WHERE hash = ?").bind(key).first<{ grant_id: string | null }>();
    return reused(taken?.grant_id);
  }
  return tokenResponse(tokens);
}

async function refresh(env: Env, client: ClientRow, p: URLSearchParams): Promise<Response> {
  const presented = p.get("refresh_token") ?? "";
  if (!presented) return tokenError("invalid_request", "refresh_token is required");
  const key = await hash(presented);
  const now = Date.now();
  const row = await env.DB.prepare(
    `SELECT k.grant_id, k.used, k.expires_at, g.client_id, g.user_id FROM mcp_tokens k JOIN mcp_grants g ON g.id = k.grant_id
     WHERE k.hash = ? AND k.kind = 'refresh'`,
  )
    .bind(key)
    .first<{ grant_id: string; used: number; expires_at: number; client_id: string; user_id: string }>();
  if (!row || row.client_id !== client.id || row.expires_at <= now) return tokenError("invalid_grant", "the refresh token is unknown, expired or revoked");
  const reused = async () => {
    await revokeGrant(env, row.grant_id);
    return tokenError("invalid_grant", "this refresh token was used already, so the connection is ended: connect the app again");
  };
  if (row.used) return reused();
  if (!(await activeUser(env, row.user_id))) return tokenError("invalid_grant", "this person can no longer use this Cloudmail");
  const claimed = await env.DB.prepare("UPDATE mcp_tokens SET used = 1 WHERE hash = ? AND used = 0").bind(key).run();
  if (!claimed.meta.changes) return reused();
  const tokens = await issue(env, row.grant_id, now);
  await env.DB.batch([...tokens.statements, env.DB.prepare("UPDATE mcp_grants SET used_at = ? WHERE id = ?").bind(now, row.grant_id), ...prune(env, now)]);
  return tokenResponse(tokens);
}

async function revoke(req: Request, env: Env): Promise<Response> {
  const params = await bodyParams(req);
  if (!params) return tokenError("invalid_request", "send the parameters as application/x-www-form-urlencoded");
  const client = await clientFor(env, req, params);
  if (client instanceof Response) return client;
  const presented = params.get("token") ?? "";
  if (!presented) return tokenError("invalid_request", "token is required");
  const key = await hash(presented);
  const row = await env.DB.prepare("SELECT k.kind, k.grant_id, g.client_id FROM mcp_tokens k JOIN mcp_grants g ON g.id = k.grant_id WHERE k.hash = ?")
    .bind(key)
    .first<{ kind: string; grant_id: string; client_id: string }>();
  // A token that isn't there, or isn't this app's, changes nothing, and the answer is the same (RFC 7009 2.2).
  if (row && row.client_id === client.id) {
    if (row.kind === "refresh") await revokeGrant(env, row.grant_id);
    else await env.DB.prepare("DELETE FROM mcp_tokens WHERE hash = ?").bind(key).run();
  }
  return new Response(null, { status: 200, headers: { "cache-control": "no-store" } });
}

/** The person an MCP access token opens the mail of, while it lasts and they are not revoked; null for anything else. */
export async function oauthCaller(env: Env, token: string): Promise<Caller | null> {
  if (!isAccessToken(token)) return null;
  const now = Date.now();
  const row = await env.DB.prepare(
    `SELECT g.id AS grant_id, g.used_at, u.id, u.name FROM mcp_tokens k JOIN mcp_grants g ON g.id = k.grant_id
     JOIN users u ON u.id = g.user_id AND u.revoked_at IS NULL WHERE k.hash = ? AND k.kind = 'access' AND k.expires_at > ?`,
  )
    .bind(await hash(token), now)
    .first<{ grant_id: string; used_at: number; id: string; name: string }>();
  if (!row) return null;
  if (now - row.used_at > USED_EVERY_MS) await env.DB.prepare("UPDATE mcp_grants SET used_at = ? WHERE id = ?").bind(now, row.grant_id).run();
  return { id: row.id, name: row.name, admin: false, machine: null };
}

export function isAccessToken(token: string): boolean {
  return token.startsWith(PREFIX.access);
}

// ---------- the person's own list (`cloudmail mcp list|revoke`) ----------

/** `GET /api/mcp/clients` and `DELETE /api/mcp/clients/:id`: the apps the caller let in, and ending one; null otherwise. */
export async function connections(env: Env, u: Caller, req: Request, url: URL): Promise<Response | null> {
  const path = url.pathname;
  if (path === "/api/mcp/clients") {
    if (req.method !== "GET") return error("method not allowed", 405);
    const rows = await env.DB.prepare(
      `SELECT g.id, g.client_id, g.redirect_uri, g.created_at, g.used_at, c.name FROM mcp_grants g JOIN mcp_clients c ON c.id = g.client_id
       WHERE g.user_id = ? AND EXISTS (SELECT 1 FROM mcp_tokens k WHERE k.grant_id = g.id AND k.used = 0 AND k.expires_at > ?)
       ORDER BY g.created_at, g.rowid`,
    )
      .bind(u.id, Date.now())
      .all<{ id: string; client_id: string; redirect_uri: string; created_at: number; used_at: number; name: string }>();
    const web = webSettings(env);
    return json({
      clients: rows.results.map((r) => ({ id: r.id, name: r.name, site: siteOf(r.redirect_uri), client_id: r.client_id, connected_at: r.created_at, used_at: r.used_at })),
      url: web ? `https://${web.host}/mcp` : null,
    });
  }
  const m = path.match(/^\/api\/mcp\/clients\/([^/]+)$/);
  if (!m) return null;
  if (req.method !== "DELETE") return error("method not allowed", 405);
  return (await revokeGrant(env, m[1], u.id)) ? json({ ok: true }) : error("no such connected app", 404);
}

// ---------- pages ----------

const PAGE_STYLE = `${STYLE}
ul{margin:.25rem 0 1rem;padding-left:1.25rem}li{margin:.2rem 0}form{display:flex;gap:.75rem;margin-top:1.5rem}
button{flex:1;padding:.7rem 1rem;border-radius:6px;border:1px solid var(--accent);background:var(--accent);color:var(--accent-fg);font:inherit;font-weight:600;cursor:pointer}
button.other{background:var(--raised);color:var(--fg);border-color:var(--line)}code{font-size:.9em}`;

/** A page of this flow, under a policy that lets nothing run and the form go only here and on to `formTo`. */
function page(status: number, title: string, body: string, formTo?: string): Response {
  const nonce = random(16);
  const policy = ["default-src 'none'", `style-src 'nonce-${nonce}'`, `form-action 'self'${formTo ? ` ${formTo}` : ""}`, "base-uri 'none'", "frame-ancestors 'none'"].join("; ");
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex"><title>${esc(title)} · Cloudmail</title><style nonce="${nonce}">${PAGE_STYLE}</style></head><body><main><h1>${esc(title)}</h1>${body}</main></body></html>`;
  return new Response(html, {
    status,
    headers: {
      ...HEADERS,
      // Its form's Origin header is this host's own; nothing goes on to the app.
      "referrer-policy": "same-origin",
      "content-type": "text/html; charset=utf-8",
      "content-security-policy": policy,
      "x-frame-options": "DENY",
    },
  });
}

function errorPage(status: number, title: string, text: string): Response {
  return page(status, title, `<p class="note">${esc(text)}</p>`);
}

/** The source a form may go on to after this host: the redirect URI's origin, or an app's own scheme. */
function formSource(redirectUri: string): string {
  const u = new URL(redirectUri);
  return u.protocol === "https:" || u.protocol === "http:" ? u.origin : u.protocol;
}

async function consentPage(env: Env, caller: Caller, client: ClientRow, redirectUri: string, signed: string): Promise<Response> {
  const [boxes, settings] = await Promise.all([mailboxes(env, caller.id), getSettings(env, caller.id)]);
  const app = client.name || "An app";
  const addresses = boxes.length ? `: ${boxes.map((b) => esc(b.email)).join(", ")}` : "";
  const body = `<p><strong>${esc(app)}</strong> asks for the mail of <strong>${esc(caller.name)}</strong>${addresses}. Once you allow it, you go back to <strong>${esc(siteOf(redirectUri))}</strong>.</p>
<p>It will be able to:</p>
<ul><li>read and search your mail</li><li>mark it read, archive, star and label it, and screen senders</li><li>write drafts</li><li>send mail from your addresses, at most ${settings.send_per_hour} messages an hour and ${settings.send_per_day} a day</li></ul>
<p class="muted">It can't delete mail. The name is the one the app gave itself: allow it only if you began connecting it just now. <code>cloudmail mcp revoke</code> disconnects it.</p>
<form method="post" action="/oauth/authorize"><input type="hidden" name="request" value="${esc(signed)}"><button type="submit" name="decision" value="deny" class="other">Deny</button><button type="submit" name="decision" value="allow">Allow</button></form>`;
  return page(200, `Let ${app} use your mail?`, body, formSource(redirectUri));
}
