/**
 * Signing in to the web client, which this Worker does itself (no Cloudflare Access in front of it): OpenID Connect's
 * authorization code flow with PKCE (S256), a state and a nonce, at /auth/login, /auth/callback and /auth/logout.
 *
 * - The admin signs in with their Cloudflare account, through an OAuth client they made in it (private, PKCE, no
 *   secret; `cloudmail web cloudflare`). The scope is `openid` with User Details Read: Cloudflare's consent page fails
 *   (a 500 from its own server) when nothing but `openid` is asked, and a client made in the dashboard may allow no
 *   more of OpenID's. The access token is never used. The id_token's `sub` must be the Cloudflare user id recorded for
 *   the admin.
 * - Everyone else signs in with Google (`cloudmail web google`; a web client, whose secret is the Worker secret
 *   GOOGLE_CLIENT_SECRET), scope `openid email`. The address, which Google must have verified, opens the mail of the
 *   user `cloudmail web allow` gave it to.
 *
 * Each id_token is checked here: an RS256 signature by a key of the provider's (its JWKS, found through its discovery
 * document), the issuer, this client as its audience, its time window and the nonce this sign-in sent. A sign-in that
 * passes gets a session: a cookie signed with a key the Worker made for itself, naming a row in `web_sessions`, which
 * signing out or `user revoke` deletes. Every request checks that what let the session in still does.
 */
import type { Caller } from "./users";
import { OWNER } from "./users";
import { normalizeEmail, toHex } from "./util";

export type ProviderName = "cloudflare" | "google";

interface Provider {
  /** Where its endpoints are said (OpenID Connect Discovery). */
  discovery: string;
  /** What its id_tokens' `iss` may be. */
  issuers: string[];
  scope: string;
  label: string;
}

export const PROVIDERS: Record<ProviderName, Provider> = {
  cloudflare: {
    discovery: "https://dash.cloudflare.com/.well-known/openid-configuration",
    issuers: ["https://dash.cloudflare.com"],
    scope: "openid user-details.read",
    label: "Cloudflare",
  },
  google: {
    discovery: "https://accounts.google.com/.well-known/openid-configuration",
    issuers: ["https://accounts.google.com", "accounts.google.com"],
    scope: "openid email",
    label: "Google",
  },
};

const SESSION_COOKIE = "__Host-cloudmail-session";
const PENDING_COOKIE = "__Host-cloudmail-signin";
const SESSION_TTL_S = 24 * 60 * 60;
const PENDING_TTL_S = 10 * 60;
// A minute of leeway for clocks.
const LEEWAY_S = 60;

/** How sign-in is set up (the `web_signin` row). */
export interface SignInConfig {
  cloudflare_client_id: string;
  admin_cloudflare_id: string;
  google_client_id: string;
}

export async function signInConfig(env: Env): Promise<SignInConfig> {
  const row = await env.DB.prepare("SELECT cloudflare_client_id, admin_cloudflare_id, google_client_id FROM web_signin WHERE id = 1").first<SignInConfig>();
  return row ?? { cloudflare_client_id: "", admin_cloudflare_id: "", google_client_id: "" };
}

/** Which sign-ins work: Cloudflare's needs its client and the admin's id, Google's its client and secret. */
export function enabled(config: SignInConfig, env: Env): Record<ProviderName, boolean> {
  return {
    cloudflare: !!config.cloudflare_client_id && !!config.admin_cloudflare_id,
    google: !!config.google_client_id && !!env.GOOGLE_CLIENT_SECRET,
  };
}

/** An OAuth client ID, or a Cloudflare user ID: short, printable, no spaces. */
export const CLIENT_ID_RE = /^[\x21-\x7e]{1,200}$/;

/**
 * How the admin makes the OAuth client they sign in with, in their Cloudflare account (no API makes one: the
 * dashboard does), for the web client at `host`; `last` says what to do with its ID. The command line prints the
 * same (crates/cloudmail/src/web.rs).
 */
export function clientSteps(host: string, last: string): string[] {
  return [
    "In the Cloudflare dashboard, open Manage Account → OAuth clients → Create client.",
    "Response types: Code and ID Token. Grant type: Authorization Code. Token endpoint authentication: None (PKCE).",
    `Redirect URL: https://${host}/auth/callback`,
    "Scopes: User Details Read (sign-in asks for it; Cloudflare refuses a sign-in that asks for no permission).",
    `Create it, ${last}`,
  ];
}

// ---------- bytes ----------

export function b64url(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function unb64url(s: string): Uint8Array {
  return Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/") + "===".slice((s.length + 3) % 4)), (c) => c.charCodeAt(0));
}

/** `bytes` random bytes, base64url. */
export function random(bytes: number): string {
  return b64url(crypto.getRandomValues(new Uint8Array(bytes)));
}

const ENC = new TextEncoder();
const DEC = new TextDecoder();

export async function sha256(s: string): Promise<Uint8Array> {
  return new Uint8Array(await crypto.subtle.digest("SHA-256", ENC.encode(s)));
}

/** A JSON object, base64url-encoded; null for anything else. */
export function json64(s: string): Record<string, unknown> | null {
  try {
    const v = JSON.parse(DEC.decode(unb64url(s)));
    return v && typeof v === "object" && !Array.isArray(v) ? v : null;
  } catch {
    return null;
  }
}

// ---------- the Worker's own key ----------

const hmacKeys = new Map<string, CryptoKey>();

async function importHmacKey(hex: string): Promise<CryptoKey> {
  let key = hmacKeys.get(hex);
  if (!key) {
    const raw = Uint8Array.from(hex.match(/../g) ?? [], (h) => Number.parseInt(h, 16));
    key = await crypto.subtle.importKey("raw", raw, { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]);
    hmacKeys.set(hex, key);
  }
  return key;
}

/** The key cookies are signed with: made once, by whichever request first needs it, and kept in D1. */
async function signingKey(env: Env): Promise<CryptoKey> {
  let hex = (await env.DB.prepare("SELECT session_key FROM web_signin WHERE id = 1").first<{ session_key: string }>())?.session_key ?? "";
  if (!hex) {
    // Two requests at once: the first one's stays, and both read it back.
    await env.DB.prepare("UPDATE web_signin SET session_key = ? WHERE id = 1 AND session_key = ''").bind(toHex(crypto.getRandomValues(new Uint8Array(32)))).run();
    hex = (await env.DB.prepare("SELECT session_key FROM web_signin WHERE id = 1").first<{ session_key: string }>())?.session_key ?? "";
    if (!hex) throw new Error("no web_signin row");
  }
  return importHmacKey(hex);
}

function splitSigned(signed: string): { value: string; mac: Uint8Array } | null {
  const dot = signed.lastIndexOf(".");
  if (dot <= 0) return null;
  try {
    return { value: signed.slice(0, dot), mac: unb64url(signed.slice(dot + 1)) };
  } catch {
    return null;
  }
}

/** `value.signature`, the signature over the purpose and the value, so one kind of cookie never passes for another. */
export async function sign(env: Env, purpose: string, value: string): Promise<string> {
  const mac = await crypto.subtle.sign("HMAC", await signingKey(env), ENC.encode(`${purpose}.${value}`));
  return `${value}.${b64url(new Uint8Array(mac))}`;
}

export async function unsign(env: Env, purpose: string, signed: string): Promise<string | null> {
  const parts = splitSigned(signed);
  if (!parts) return null;
  const ok = await crypto.subtle.verify("HMAC", await signingKey(env), parts.mac, ENC.encode(`${purpose}.${parts.value}`));
  return ok ? parts.value : null;
}

function cookie(req: Request, name: string): string | null {
  const c = (req.headers.get("cookie") ?? "").split(/;\s*/).find((p) => p.startsWith(`${name}=`));
  return c ? c.slice(name.length + 1) : null;
}

function setCookie(name: string, value: string, maxAge: number): string {
  return `${name}=${value}; Path=/; Max-Age=${maxAge}; HttpOnly; Secure; SameSite=Lax`;
}

// ---------- sessions ----------

export interface Session {
  caller: Caller;
  provider: ProviderName;
  /** The Cloudflare user id, or the Google address. */
  identity: string;
}

/** A new session for a user who just signed in; the cookie that carries it. */
export async function createSession(env: Env, userId: string, provider: ProviderName, identity: string): Promise<string> {
  const sid = random(32);
  const now = Date.now();
  await env.DB.batch([
    env.DB.prepare("DELETE FROM web_sessions WHERE expires_at < ?").bind(now),
    env.DB.prepare("INSERT INTO web_sessions (id, user_id, provider, identity, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?)").bind(
      toHex(await sha256(sid)),
      userId,
      provider,
      identity,
      now,
      now + SESSION_TTL_S * 1000,
    ),
  ]);
  return setCookie(SESSION_COOKIE, await sign(env, "session", sid), SESSION_TTL_S);
}

/**
 * The session a request's cookie names, while it lasts and what let it in still does: the admin's Cloudflare id as
 * recorded now, or the Google address still given to the same user; that sign-in still on; the user not revoked.
 */
export async function sessionFor(req: Request, env: Env): Promise<Session | null> {
  const raw = cookie(req, SESSION_COOKIE);
  if (!raw) return null;
  const parts = splitSigned(raw);
  if (!parts) return null;
  const row = await env.DB.prepare(
    `SELECT s.user_id, s.provider, s.identity, u.name, c.session_key
     FROM web_sessions s JOIN users u ON u.id = s.user_id AND u.revoked_at IS NULL
     JOIN web_signin c ON c.id = 1
     WHERE s.id = ?1 AND s.expires_at > ?2 AND c.session_key != '' AND (
       (s.provider = 'cloudflare' AND s.user_id = ?3 AND c.cloudflare_client_id != '' AND c.admin_cloudflare_id != '' AND s.identity = c.admin_cloudflare_id)
       OR (s.provider = 'google' AND c.google_client_id != '' AND s.user_id = (SELECT user_id FROM web_logins WHERE email = s.identity)))`,
  )
    .bind(toHex(await sha256(parts.value)), Date.now(), OWNER)
    .first<{ user_id: string; provider: ProviderName; identity: string; name: string; session_key: string }>();
  if (!row) return null;
  if (!(await crypto.subtle.verify("HMAC", await importHmacKey(row.session_key), parts.mac, ENC.encode(`session.${parts.value}`)))) return null;
  // In the browser nobody is the admin: managing people and machines stays with the command line.
  return { caller: { id: row.user_id, name: row.name, admin: false, machine: null }, provider: row.provider, identity: row.identity };
}

async function endSession(req: Request, env: Env): Promise<void> {
  const raw = cookie(req, SESSION_COOKIE);
  const sid = raw ? await unsign(env, "session", raw) : null;
  if (sid) await env.DB.prepare("DELETE FROM web_sessions WHERE id = ?").bind(toHex(await sha256(sid))).run();
}

// ---------- the providers' documents and keys ----------

interface Discovery {
  issuer: string;
  authorization_endpoint: string;
  token_endpoint: string;
  jwks_uri: string;
  revocation_endpoint?: string;
}

const DISCOVERY_TTL_MS = 60 * 60 * 1000;
// Brief: a provider rotates its keys now and then, and a token signed by a key not seen yet reads them again (at most
// once a minute).
const KEYS_TTL_MS = 10 * 60 * 1000;
const REFETCH_MS = 60 * 1000;
const discoveries = new Map<string, { at: number; doc: Discovery }>();
const keySets = new Map<string, { at: number; keys: Map<string, CryptoKey> }>();

/** Forgets every document and key read so far (tests). */
export function clearSignInCaches() {
  discoveries.clear();
  keySets.clear();
}

async function discover(provider: Provider): Promise<Discovery> {
  const cached = discoveries.get(provider.discovery);
  if (cached && Date.now() - cached.at < DISCOVERY_TTL_MS) return cached.doc;
  const res = await fetch(provider.discovery, { headers: { accept: "application/json" } });
  if (!res.ok) throw new Error(`${provider.discovery} answered ${res.status}`);
  const doc = (await res.json()) as Discovery;
  for (const k of ["authorization_endpoint", "token_endpoint", "jwks_uri"] as const) {
    if (typeof doc[k] !== "string" || !doc[k].startsWith("https://")) throw new Error(`${provider.discovery} has no ${k}`);
  }
  discoveries.set(provider.discovery, { at: Date.now(), doc });
  return doc;
}

interface Jwk {
  kid?: string;
  kty: string;
  alg?: string;
  use?: string;
  n: string;
  e: string;
}

async function readKeys(uri: string): Promise<Map<string, CryptoKey>> {
  const res = await fetch(uri, { headers: { accept: "application/json" } });
  if (!res.ok) throw new Error(`${uri} answered ${res.status}`);
  const body = (await res.json()) as { keys?: Jwk[] };
  const keys = new Map<string, CryptoKey>();
  for (const k of body.keys ?? []) {
    if (k.kty !== "RSA" || (k.alg && k.alg !== "RS256") || (k.use && k.use !== "sig") || !k.kid) continue;
    keys.set(
      k.kid,
      await crypto.subtle.importKey("jwk", { kty: "RSA", n: k.n, e: k.e, alg: "RS256", ext: true }, { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }, false, ["verify"]),
    );
  }
  return keys;
}

async function keyFor(uri: string, kid: string): Promise<CryptoKey | null> {
  const now = Date.now();
  let cached = keySets.get(uri);
  if (!cached || now - cached.at > KEYS_TTL_MS || (!cached.keys.has(kid) && now - cached.at > REFETCH_MS)) {
    cached = { at: now, keys: await readKeys(uri) };
    keySets.set(uri, cached);
  }
  return cached.keys.get(kid) ?? null;
}

export interface IdTokenCheck {
  jwksUri: string;
  issuers: string[];
  clientId: string;
  nonce: string;
}

/** An id_token's claims once it is shown to be what it says, or why it isn't. */
export async function verifyIdToken(token: string, check: IdTokenCheck): Promise<Record<string, unknown> | string> {
  const parts = token.split(".");
  if (parts.length !== 3) return "malformed id_token";
  const header = json64(parts[0]);
  const claims = json64(parts[1]);
  if (!header || !claims) return "malformed id_token";
  if (header.alg !== "RS256" || typeof header.kid !== "string") return "unexpected id_token algorithm";
  let key: CryptoKey | null;
  try {
    key = await keyFor(check.jwksUri, header.kid);
  } catch (err) {
    console.error("sign-in keys", err);
    return "couldn't read the provider's keys";
  }
  if (!key) return "unknown signing key";
  let signature: Uint8Array;
  try {
    signature = unb64url(parts[2]);
  } catch {
    return "malformed id_token";
  }
  if (!(await crypto.subtle.verify("RSASSA-PKCS1-v1_5", key, signature, new TextEncoder().encode(`${parts[0]}.${parts[1]}`)))) return "bad signature";

  if (typeof claims.iss !== "string" || !check.issuers.includes(claims.iss)) return "wrong issuer";
  const aud = Array.isArray(claims.aud) ? claims.aud : [claims.aud];
  if (!aud.includes(check.clientId)) return "wrong audience";
  // Meant for several clients: then it must have been given to this one.
  if (aud.length > 1 && claims.azp !== check.clientId) return "wrong authorized party";
  const now = Date.now() / 1000;
  if (typeof claims.exp !== "number" || claims.exp < now - LEEWAY_S) return "expired id_token";
  if (typeof claims.iat !== "number" || claims.iat > now + LEEWAY_S) return "id_token issued in the future";
  if (typeof claims.nbf === "number" && claims.nbf > now + LEEWAY_S) return "id_token not valid yet";
  if (typeof claims.nonce !== "string" || claims.nonce !== check.nonce) return "wrong nonce";
  if (typeof claims.sub !== "string" || !claims.sub) return "no subject";
  return claims;
}

// ---------- /auth/* ----------

interface Pending {
  provider: ProviderName;
  state: string;
  nonce: string;
  verifier: string;
  exp: number;
  /** Where to go once signed in (`safeNext`), else the app. */
  next?: string;
}

/**
 * A page of this host's that a sign-in may come back to: an app asking for the person's mail (src/oauth.ts), and nothing
 * else, so a link can't make a sign-in end somewhere of someone else's choosing.
 */
export function safeNext(next: string | null | undefined): string | null {
  return typeof next === "string" && next.length <= 2000 && /^\/oauth\/authorize(\?[^#\s\\]*)?$/.test(next) ? next : null;
}

export const HEADERS = {
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
  "cache-control": "no-store",
};

function redirect(to: string, cookies: string[] = []): Response {
  const res = new Response(null, { status: 303, headers: { ...HEADERS, location: to } });
  for (const c of cookies) res.headers.append("set-cookie", c);
  return res;
}

/** The callback address both providers are given: `https://<host>/auth/callback`. */
export function callbackUrl(url: URL): string {
  return `${url.origin}/auth/callback`;
}

/** `GET /auth/login?with=…`, `GET /auth/callback`, `POST /auth/logout`; null for any other path. */
export async function handleAuth(req: Request, env: Env, url: URL, ctx?: ExecutionContext): Promise<Response | null> {
  const path = url.pathname;
  if (path === "/auth/login" && req.method === "GET") return login(env, url);
  if (path === "/auth/callback" && req.method === "GET") return callback(req, env, url, ctx);
  if (path === "/auth/logout") {
    if (req.method !== "POST") return new Response("method not allowed\n", { status: 405, headers: HEADERS });
    // Only the page itself signs out: a form elsewhere can't add this header.
    if (req.headers.get("x-cloudmail") !== "web") return new Response("cross-site request refused\n", { status: 403, headers: HEADERS });
    await endSession(req, env);
    const res = Response.json({ ok: true }, { headers: { ...HEADERS, "clear-site-data": '"cache", "storage"' } });
    res.headers.append("set-cookie", setCookie(SESSION_COOKIE, "", 0));
    return res;
  }
  return null;
}

async function login(env: Env, url: URL): Promise<Response> {
  const name = url.searchParams.get("with");
  const next = safeNext(url.searchParams.get("next")) ?? undefined;
  const config = await signInConfig(env);
  const on = enabled(config, env);
  if (name !== "cloudflare" && name !== "google") return signInPage(env, { config, next });
  if (!on[name]) return signInPage(env, { config, next, error: `Sign-in with ${PROVIDERS[name].label} isn't set up here.` }, 404);
  const provider = PROVIDERS[name];
  let doc: Discovery;
  try {
    doc = await discover(provider);
  } catch (err) {
    console.error("sign-in discovery", err);
    return signInPage(env, { config, next, error: `${provider.label} can't be reached just now. Try again in a moment.` }, 502);
  }
  const pending: Pending = { provider: name, state: random(16), nonce: random(16), verifier: random(32), exp: Math.floor(Date.now() / 1000) + PENDING_TTL_S, next };
  const to = new URL(doc.authorization_endpoint);
  const params: Record<string, string> = {
    response_type: "code",
    client_id: name === "cloudflare" ? config.cloudflare_client_id : config.google_client_id,
    redirect_uri: callbackUrl(url),
    scope: provider.scope,
    state: pending.state,
    nonce: pending.nonce,
    code_challenge: b64url(await sha256(pending.verifier)),
    code_challenge_method: "S256",
  };
  if (name === "google") params.prompt = "select_account";
  for (const [k, v] of Object.entries(params)) to.searchParams.set(k, v);
  const value = await sign(env, "signin", b64url(new TextEncoder().encode(JSON.stringify(pending))));
  return redirect(to.toString(), [setCookie(PENDING_COOKIE, value, PENDING_TTL_S)]);
}

async function readPending(req: Request, env: Env): Promise<Pending | null> {
  const raw = cookie(req, PENDING_COOKIE);
  const value = raw ? await unsign(env, "signin", raw) : null;
  const p = value ? (json64(value) as Pending | null) : null;
  if (!p || (p.provider !== "cloudflare" && p.provider !== "google") || typeof p.state !== "string" || typeof p.nonce !== "string" || typeof p.verifier !== "string") return null;
  return typeof p.exp === "number" && p.exp > Date.now() / 1000 ? p : null;
}

async function callback(req: Request, env: Env, url: URL, ctx?: ExecutionContext): Promise<Response> {
  const [config, pending] = await Promise.all([signInConfig(env), readPending(req, env)]);
  const clear = setCookie(PENDING_COOKIE, "", 0);
  const page = (error: string, status: number) => {
    const res = signInPage(env, { config, error }, status);
    res.headers.append("set-cookie", clear);
    return res;
  };
  const state = url.searchParams.get("state") ?? "";
  if (!pending || !state || state !== pending.state) return page("This sign-in has expired. Sign in again.", 400);
  if (url.searchParams.get("error")) return page("Sign-in was cancelled.", 400);
  const code = url.searchParams.get("code") ?? "";
  if (!code) return page("This sign-in has expired. Sign in again.", 400);
  const name = pending.provider;
  const provider = PROVIDERS[name];
  if (!enabled(config, env)[name]) return page(`Sign-in with ${provider.label} isn't set up here.`, 404);
  const clientId = name === "cloudflare" ? config.cloudflare_client_id : config.google_client_id;

  let doc: Discovery;
  let tokens: { id_token?: unknown; access_token?: unknown };
  try {
    doc = await discover(provider);
    const body = new URLSearchParams({ grant_type: "authorization_code", code, redirect_uri: callbackUrl(url), client_id: clientId, code_verifier: pending.verifier });
    if (name === "google") body.set("client_secret", env.GOOGLE_CLIENT_SECRET ?? "");
    const res = await fetch(doc.token_endpoint, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded", accept: "application/json" },
      body,
    });
    tokens = res.ok ? ((await res.json()) as typeof tokens) : {};
    if (!res.ok) console.error(`${provider.label} sign-in: the token endpoint answered ${res.status}`);
  } catch (err) {
    console.error("sign-in", err);
    return page(`${provider.label} can't be reached just now. Try again in a moment.`, 502);
  }
  // Only the id_token was wanted; the access token that came with it is given back at once.
  if (typeof tokens.access_token === "string" && doc.revocation_endpoint) {
    const revoke = fetch(doc.revocation_endpoint, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ token: tokens.access_token, token_type_hint: "access_token", client_id: clientId }),
    }).catch(() => {});
    ctx?.waitUntil(revoke);
  }
  if (typeof tokens.id_token !== "string") return page(`${provider.label} didn't accept that sign-in. Sign in again.`, 400);
  const claims = await verifyIdToken(tokens.id_token, { jwksUri: doc.jwks_uri, issuers: provider.issuers, clientId, nonce: pending.nonce });
  if (typeof claims === "string") {
    console.error(`${provider.label} sign-in refused: ${claims}`);
    return page(`${provider.label}'s answer didn't check out (${claims}). Sign in again.`, 403);
  }

  let userId: string;
  let identity: string;
  if (name === "cloudflare") {
    identity = claims.sub as string;
    if (identity !== config.admin_cloudflare_id) {
      // The one line that says a Cloudflare id_token's sub is not the id `cloudmail web cloudflare` recorded (from the
      // API's /user): someone else's account, or the two ids differ.
      console.log(`Cloudflare sign-in refused: the id_token's sub ${JSON.stringify(identity)} is not the admin's recorded Cloudflare user id ${JSON.stringify(config.admin_cloudflare_id)}`);
      return page(`That Cloudflare account (user ${identity}) isn't this Cloudmail's admin.`, 403);
    }
    userId = OWNER;
  } else {
    const verified = claims.email_verified === true || claims.email_verified === "true";
    if (typeof claims.email !== "string" || !verified) return page("Google hasn't verified that account's address. Sign in with another.", 403);
    identity = normalizeEmail(claims.email);
    const row = await env.DB.prepare("SELECT l.user_id FROM web_logins l JOIN users u ON u.id = l.user_id WHERE l.email = ? AND u.revoked_at IS NULL")
      .bind(identity)
      .first<{ user_id: string }>();
    if (!row) return page(`${identity} may not sign in here. The admin can let it in with: cloudmail web allow ${identity} <user>`, 403);
    userId = row.user_id;
  }
  // A browser signed in already gets a new session in place of the old one.
  await endSession(req, env);
  return redirect(safeNext(pending.next) ?? "/", [clear, await createSession(env, userId, name, identity)]);
}

// ---------- the sign-in page ----------

export function esc(s: string): string {
  return s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}

/** The page's policy: its own nonce'd styles, and nothing else at all. */
export function signInPolicy(nonce: string): string {
  return ["default-src 'none'", `style-src 'nonce-${nonce}'`, "form-action 'none'", "base-uri 'none'", "frame-ancestors 'none'"].join("; ");
}

export const STYLE = `
:root{--bg:#1a1b26;--raised:#1f2335;--line:#2a2e42;--fg:#c0caf5;--muted:#737aa2;--accent:#7aa2f7;--accent-fg:#16161e;--bad:#f7768e;color-scheme:dark}
@media (prefers-color-scheme:light){:root{--bg:#f6f6f8;--raised:#fff;--line:#d9dbe4;--fg:#343b58;--muted:#6b7091;--accent:#3d59a1;--accent-fg:#fff;--bad:#b0384b;color-scheme:light}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.5 system-ui,sans-serif}
main{max-width:26rem;margin:0 auto;padding:4rem 1.25rem}h1{font-size:1.5rem;margin:0 0 1rem}p{margin:.5rem 0 1rem}.muted{color:var(--muted)}
a.button{display:block;margin:.75rem 0;padding:.7rem 1rem;border-radius:6px;background:var(--accent);color:var(--accent-fg);font-weight:600;text-align:center;text-decoration:none}
a.button.other{background:var(--raised);color:var(--fg);border:1px solid var(--line)}
.note{border:1px solid var(--line);border-left:3px solid var(--bad);border-radius:6px;padding:.75rem 1rem;background:var(--raised)}`;

/**
 * The sign-in page: a button for each sign-in that is set up, each coming back to `next` when it is given. Never a
 * 200, so the service worker never keeps it as the app's page.
 */
export function signInPage(env: Env, { config, error, next }: { config: SignInConfig; error?: string; next?: string }, status = 401): Response {
  const on = enabled(config, env);
  const back = safeNext(next) ? `&amp;next=${encodeURIComponent(next as string)}` : "";
  const buttons = [
    on.cloudflare ? `<a class="button" href="/auth/login?with=cloudflare${back}">Sign in with Cloudflare</a>` : "",
    on.google ? `<a class="button${on.cloudflare ? " other" : ""}" href="/auth/login?with=google${back}">Sign in with Google</a>` : "",
  ].join("");
  const body = buttons
    ? `${buttons}<p class="muted">The admin signs in with their Cloudflare account${on.google ? "; everyone else with the Google account the admin let in" : ""}.</p>`
    : `<p>Sign-in isn't set up yet. The admin runs <code>cloudmail web cloudflare --client-id …</code>.</p>`;
  const nonce = random(16);
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex"><title>Sign in · Cloudmail</title><style nonce="${nonce}">${STYLE}</style></head><body><main><h1>Cloudmail</h1>${error ? `<p class="note">${esc(error)}</p>` : ""}${body}</main></body></html>`;
  return new Response(html, {
    status,
    headers: { ...HEADERS, "content-type": "text/html; charset=utf-8", "content-security-policy": signInPolicy(nonce), "x-frame-options": "DENY" },
  });
}
