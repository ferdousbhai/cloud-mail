import { Database } from "bun:sqlite";
import { afterAll, beforeAll, beforeEach, expect, test } from "bun:test";
import { clearSignInCaches, createSession } from "../src/signin";
import {
  authorizePath,
  browser,
  call,
  connect,
  consentPage,
  decide,
  mcp,
  ORIGIN,
  pkce,
  REDIRECT,
  register,
  tokenRequest,
} from "./mcpapp";
import { type Providers, providers } from "./oidc";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

// OAuth 2.1 for apps that use a person's mail through MCP (src/oauth.ts), on the web client's host.

const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const ADMIN_ID = "cf-user-admin";
const SAM = "sam@example.net";
const SAMS_GOOGLE = "sam.k@gmail.example";

let db: Database;
let env: Env;
let p: Providers;

beforeAll(async () => {
  p = await providers();
});
afterAll(() => p.restore());

beforeEach(() => {
  clearSignInCaches();
  db = new Database(":memory:");
  migrate(db);
  addMailbox(db, ME, { name: "Me" });
  db.run("UPDATE web_signin SET cloudflare_client_id = 'cf-client', admin_cloudflare_id = ?, google_client_id = 'g-client'", [ADMIN_ID]);
  env = {
    DB: d1(db),
    BUCKET: r2(),
    API_TOKEN: OWNER_TOKEN,
    WATCHERS: watchers(),
    WEB_HOST: "mail.example.org",
    GOOGLE_CLIENT_SECRET: p.googleSecret,
    EMAIL: { send: async () => ({ messageId: "x@example.org" }) },
  } as unknown as Env;
});

/** The admin's browser, signed in with Cloudflare. */
const owner = async () => (await createSession(env, "owner", "cloudflare", ADMIN_ID)).split(";")[0];

/** sam, an invited user who signs in to the web client with Google: their id, a machine token and a browser. */
async function sam() {
  const made = await request(env, OWNER_TOKEN, "POST", "/api/users", { name: "sam", mailboxes: [SAM] });
  const { code } = ((await made.json()) as { invite: { code: string } }).invite;
  const { token } = (await (await request(env, "", "POST", "/api/connect", { code })).json()) as { token: string };
  await request(env, OWNER_TOKEN, "PUT", `/api/web/logins/${encodeURIComponent(SAMS_GOOGLE)}`, { user: "sam" });
  const id = (db.query("SELECT id FROM users WHERE name = 'sam'").get() as { id: string }).id;
  return { id, token, cookie: await browser(env, id, SAMS_GOOGLE) };
}

async function initialize(token: string) {
  return mcp(env, token, { jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "t", version: "1" } } });
}

// ---------- discovery ----------

test("a 401 from /mcp points to the metadata, which names the resource, the endpoints, S256 and the one scope", async () => {
  const res = await mcp(env, null, { jsonrpc: "2.0", id: 1, method: "initialize", params: {} });
  expect(res.status).toBe(401);
  const challenge = res.headers.get("www-authenticate")!;
  expect(challenge).toBe(`Bearer resource_metadata="${ORIGIN}/.well-known/oauth-protected-resource", scope="mail"`);

  for (const path of ["/.well-known/oauth-protected-resource", "/.well-known/oauth-protected-resource/mcp"]) {
    const doc = await call(env, "GET", path);
    expect(doc.status).toBe(200);
    expect(doc.headers.get("access-control-allow-origin")).toBe("*");
    expect(await doc.json()).toEqual({
      resource: `${ORIGIN}/mcp`,
      authorization_servers: [ORIGIN],
      scopes_supported: ["mail"],
      bearer_methods_supported: ["header"],
      resource_name: "Cloudmail",
    });
  }
  const as = (await (await call(env, "GET", "/.well-known/oauth-authorization-server")).json()) as Record<string, unknown>;
  expect(as).toMatchObject({
    issuer: ORIGIN,
    authorization_endpoint: `${ORIGIN}/oauth/authorize`,
    token_endpoint: `${ORIGIN}/oauth/token`,
    registration_endpoint: `${ORIGIN}/oauth/register`,
    revocation_endpoint: `${ORIGIN}/oauth/revoke`,
    response_types_supported: ["code"],
    grant_types_supported: ["authorization_code", "refresh_token"],
    code_challenge_methods_supported: ["S256"],
    scopes_supported: ["mail"],
  });
  expect((await call(env, "OPTIONS", "/.well-known/oauth-authorization-server")).status).toBe(204);
  expect((await call(env, "POST", "/.well-known/oauth-authorization-server")).status).toBe(405);
  // Only on the web client's host: the API's host has none of it.
  const { handleApi } = await import("../src/api");
  expect((await handleApi(new Request("https://cloudmail.test.workers.dev/.well-known/oauth-authorization-server"), env)).status).toBe(404);
});

// ---------- registration ----------

test("an app registers itself with its redirect URIs; ones that aren't an app's to come back to are refused", async () => {
  const app = await register(env);
  expect(app.status).toBe(201);
  expect(app.body).toMatchObject({ client_name: "Test App", redirect_uris: [REDIRECT], token_endpoint_auth_method: "none", grant_types: ["authorization_code", "refresh_token"] });
  expect(app.body.client_id).toStartWith("mcp_client_");
  expect(app.body.client_secret).toBeUndefined();
  expect(db.query("SELECT name, redirect_uris, secret_hash FROM mcp_clients").all()).toEqual([{ name: "Test App", redirect_uris: JSON.stringify([REDIRECT]), secret_hash: null }]);

  // On this computer, or an app's own scheme (RFC 8252), are fine too.
  for (const uri of ["http://localhost:6274/callback", "http://127.0.0.1:33418/cb", "com.example.app:/oauth", "cursor://anysphere.cursor/callback"]) {
    expect((await register(env, { redirect_uris: [uri] })).status).toBe(201);
  }
  const refused = async (meta: Record<string, unknown>) => {
    const r = await register(env, meta);
    expect(r.status).toBe(400);
    return r.body;
  };
  expect((await refused({ redirect_uris: ["http://app.example.net/cb"] })).error).toBe("invalid_redirect_uri");
  expect((await refused({ redirect_uris: ["javascript:alert(1)"] })).error).toBe("invalid_redirect_uri");
  expect((await refused({ redirect_uris: ["data:text/html,hi"] })).error).toBe("invalid_redirect_uri");
  expect((await refused({ redirect_uris: [`${REDIRECT}#x`] })).error).toBe("invalid_redirect_uri");
  expect((await refused({ redirect_uris: ["/relative"] })).error).toBe("invalid_redirect_uri");
  expect((await refused({ redirect_uris: [] })).error).toBe("invalid_redirect_uri");
  expect((await refused({ grant_types: ["client_credentials"] })).error).toBe("invalid_client_metadata");
  expect((await refused({ token_endpoint_auth_method: "private_key_jwt" })).error).toBe("invalid_client_metadata");
  expect((await refused({ response_types: ["token"] })).error).toBe("invalid_client_metadata");

  // One that asks for a secret gets it once; only its hash is kept.
  const secret = await register(env, { token_endpoint_auth_method: "client_secret_post" });
  expect(secret.body.client_secret).toStartWith("mcp_secret_");
  const row = db.query("SELECT secret_hash FROM mcp_clients WHERE id = ?").get(secret.body.client_id) as { secret_hash: string };
  expect(row.secret_hash).toMatch(/^[0-9a-f]{64}$/);
  expect(JSON.stringify(db.query("SELECT * FROM mcp_clients").all())).not.toContain(secret.body.client_secret);
});

test("apps registered and never let in are forgotten after a month", async () => {
  const old = (await register(env)).body.client_id;
  db.run("UPDATE mcp_clients SET created_at = ? WHERE id = ?", [Date.now() - 31 * 86_400_000, old]);
  await register(env);
  expect(db.query("SELECT id FROM mcp_clients WHERE id = ?").get(old)).toBeNull();
  expect((db.query("SELECT COUNT(*) AS n FROM mcp_clients").get() as { n: number }).n).toBe(1);
});

// ---------- authorization ----------

test("without a session the browser signs in to the web client and comes back to the consent page", async () => {
  const app = (await register(env)).body.client_id;
  const { challenge } = await pkce();
  const path = authorizePath(app, challenge);
  const res = await call(env, "GET", path);
  expect(res.status).toBe(303);
  const login = res.headers.get("location")!;
  expect(login).toBe(`/auth/login?next=${encodeURIComponent(path)}`);

  // The sign-in page's buttons carry it on, and the sign-in ends there.
  const page = await (await call(env, "GET", login)).text();
  expect(page).toContain(`/auth/login?with=google&amp;next=${encodeURIComponent(path)}`);
  const start = await call(env, "GET", `/auth/login?with=cloudflare&next=${encodeURIComponent(path)}`);
  const pending = start.headers.getSetCookie().map((c) => c.split(";")[0]);
  const callback = new URL(p.authorize(start.headers.get("location")!, { sub: ADMIN_ID }));
  const signedIn = await call(env, "GET", `${callback.pathname}${callback.search}`, { headers: { cookie: pending.join("; ") } });
  expect(signedIn.status).toBe(303);
  expect(signedIn.headers.get("location")).toBe(path);
  const session = signedIn.headers.getSetCookie().find((c) => c.startsWith("__Host-cloudmail-session="))!.split(";")[0];
  const consent = await call(env, "GET", path, { headers: { cookie: session } });
  expect(consent.status).toBe(200);

  // A sign-in comes back to nowhere else: any other `next` is the app.
  for (const next of ["https://evil.example/", "//evil.example/", "/api/users", "/oauth/authorize#x"]) {
    const s = await call(env, "GET", `/auth/login?with=cloudflare&next=${encodeURIComponent(next)}`);
    const cb = new URL(p.authorize(s.headers.get("location")!, { sub: ADMIN_ID }));
    const done = await call(env, "GET", `${cb.pathname}${cb.search}`, { headers: { cookie: s.headers.getSetCookie().map((c) => c.split(";")[0]).join("; ") } });
    expect(done.headers.get("location")).toBe("/");
  }
});

test("the consent page names the app, where it goes back, whose mail and the sending limit, and runs nothing", async () => {
  const app = (await register(env)).body.client_id;
  const { challenge } = await pkce();
  const cookie = await owner();
  const { res, html, request: signed } = await consentPage(env, cookie, authorizePath(app, challenge));
  expect(res.status).toBe(200);
  const csp = res.headers.get("content-security-policy")!;
  expect(csp).toMatch(/^default-src 'none'; style-src 'nonce-[\w+/=-]+'; form-action 'self' https:\/\/app\.example\.net; base-uri 'none'; frame-ancestors 'none'$/);
  expect(res.headers.get("x-frame-options")).toBe("DENY");
  expect(res.headers.get("cache-control")).toBe("no-store");
  expect(html).not.toContain("<script");
  expect(html).toContain("<title>Let Test App use your mail? · Cloudmail</title>");
  expect(html).toContain("the mail of <strong>owner</strong>: me@example.org");
  expect(html).toContain("go back to <strong>app.example.net</strong>");
  expect(html).toContain("at most 50 messages an hour and 300 a day");
  expect(html).toContain("It can't delete mail.");
  expect(signed).not.toBe("");

  // An app's name is shown as text, never as markup.
  const sly = (await register(env, { client_name: '<img src=x onerror="alert(1)">' })).body.client_id;
  const shown = (await consentPage(env, cookie, authorizePath(sly, challenge))).html;
  expect(shown).toContain("<strong>&#60;img src=x onerror=&#34;alert(1)&#34;&#62;</strong>");
  expect(shown).not.toContain("<img");
});

test("an unknown app or a redirect URI it didn't register gets no redirect; other mistakes go back to the app", async () => {
  const app = (await register(env)).body.client_id;
  const { challenge } = await pkce();
  const cookie = await owner();
  const page = async (path: string) => {
    const res = await call(env, "GET", path, { headers: { cookie } });
    expect(res.status).toBe(400);
    expect(res.headers.get("location")).toBeNull();
    return res.text();
  };
  expect(await page(authorizePath("mcp_client_nobody", challenge))).toContain("This app isn&#39;t known here");
  expect(await page(authorizePath(app, challenge, { redirect_uri: "https://evil.example/cb" }))).toContain("an address it didn&#39;t register");
  expect(await page(authorizePath(app, challenge, { redirect_uri: `${REDIRECT}/more` }))).toContain("an address it didn&#39;t register");
  expect(await page(authorizePath(app, challenge, { redirect_uri: `${REDIRECT}?x=1` }))).toContain("an address it didn&#39;t register");

  const back = async (extra: Record<string, string | null>) => {
    const res = await call(env, "GET", authorizePath(app, challenge, extra), { headers: { cookie } });
    expect(res.status).toBe(303);
    const to = new URL(res.headers.get("location")!);
    expect(`${to.origin}${to.pathname}`).toBe(REDIRECT);
    expect(to.searchParams.get("state")).toBe("st-1");
    expect(to.searchParams.get("iss")).toBe(ORIGIN);
    expect(to.searchParams.has("code")).toBe(false);
    return to.searchParams.get("error");
  };
  expect(await back({ code_challenge: null })).toBe("invalid_request");
  expect(await back({ code_challenge_method: "plain" })).toBe("invalid_request");
  expect(await back({ code_challenge_method: null })).toBe("invalid_request");
  expect(await back({ code_challenge: "short" })).toBe("invalid_request");
  expect(await back({ response_type: "token" })).toBe("unsupported_response_type");
  expect(await back({ resource: "https://elsewhere.example/mcp" })).toBe("invalid_target");

  // Deny: the app hears so, and gets nothing.
  const { request: signed } = await consentPage(env, cookie, authorizePath(app, challenge));
  const denied = await decide(env, cookie, signed, "deny");
  expect(denied.searchParams.get("error")).toBe("access_denied");
  expect(denied.searchParams.get("state")).toBe("st-1");
  expect(db.query("SELECT COUNT(*) AS n FROM mcp_codes").get()).toEqual({ n: 0 });
});

test("the consent form's answer counts only from that page, for the person who saw it, while it lasts", async () => {
  const app = (await register(env)).body.client_id;
  const { challenge } = await pkce();
  const cookie = await owner();
  const { request: signed } = await consentPage(env, cookie, authorizePath(app, challenge));
  const post = (headers: Record<string, string>, request = signed) =>
    call(env, "POST", "/oauth/authorize", {
      headers: { "content-type": "application/x-www-form-urlencoded", ...headers },
      body: new URLSearchParams({ request, decision: "allow" }).toString(),
    });
  // From another site.
  expect((await post({ cookie, "sec-fetch-site": "cross-site" })).status).toBe(403);
  expect((await post({ cookie, origin: "https://evil.example" })).status).toBe(403);
  // Without a session, or someone else's.
  expect((await post({ "sec-fetch-site": "same-origin" })).status).toBe(401);
  const other = await sam();
  expect((await post({ cookie: other.cookie, "sec-fetch-site": "same-origin" })).status).toBe(400);
  // Changed, or signed by nobody.
  expect((await post({ cookie, "sec-fetch-site": "same-origin" }, `${signed.slice(0, -2)}xx`)).status).toBe(400);
  expect(db.query("SELECT COUNT(*) AS n FROM mcp_codes").get()).toEqual({ n: 0 });
  // As it was given: a code for the app.
  const to = await decide(env, cookie, signed);
  expect(to.searchParams.get("code")).toStartWith("mcp_code_");
});

// ---------- tokens ----------

test("a code is traded once, for its app, its verifier and its redirect URI; a second try revokes what it gave", async () => {
  const app = (await register(env)).body.client_id;
  const { verifier, challenge } = await pkce();
  const cookie = await owner();
  const code = (await decide(env, cookie, (await consentPage(env, cookie, authorizePath(app, challenge))).request)).searchParams.get("code")!;
  const trade = (extra: Record<string, string> = {}) =>
    tokenRequest(env, { grant_type: "authorization_code", code, redirect_uri: REDIRECT, client_id: app, code_verifier: verifier, ...extra });

  // PKCE: the wrong verifier, or none, gets nothing (and the code still works for the app that has the right one).
  expect((await trade({ code_verifier: (await pkce()).verifier })).body).toMatchObject({ error: "invalid_grant" });
  expect((await trade({ code_verifier: "" })).body).toMatchObject({ error: "invalid_request" });
  expect((await trade({ redirect_uri: "https://app.example.net/other" })).body).toMatchObject({ error: "invalid_grant" });
  const other = (await register(env)).body.client_id;
  expect((await trade({ client_id: other })).body).toMatchObject({ error: "invalid_grant" });
  expect((await trade({ client_id: "mcp_client_nobody" })).status).toBe(401);
  expect((await trade({ resource: "https://elsewhere.example/mcp" })).body).toMatchObject({ error: "invalid_target" });

  const got = await trade();
  expect(got.status).toBe(200);
  expect(got.headers.get("cache-control")).toBe("no-store");
  expect(got.body).toMatchObject({ token_type: "Bearer", expires_in: 3600, scope: "mail" });
  expect(got.body.access_token).toStartWith("mcp_at_");
  expect(got.body.refresh_token).toStartWith("mcp_rt_");
  expect((await initialize(got.body.access_token)).status).toBe(200);

  // Again: refused, and the tokens the first trade gave stop working.
  const again = await trade();
  expect(again.status).toBe(400);
  expect(again.body).toMatchObject({ error: "invalid_grant", error_description: "the code was used already, so the tokens it gave are revoked" });
  expect((await initialize(got.body.access_token)).status).toBe(401);
  expect((await tokenRequest(env, { grant_type: "refresh_token", refresh_token: got.body.refresh_token, client_id: app })).body.error).toBe("invalid_grant");
});

test("a code traded twice at once leaves no connection, whichever trade finishes first", async () => {
  const app = (await register(env)).body.client_id;
  const { verifier, challenge } = await pkce();
  const cookie = await owner();
  const code = (await decide(env, cookie, (await consentPage(env, cookie, authorizePath(app, challenge))).request)).searchParams.get("code")!;
  const trade = () => tokenRequest(env, { grant_type: "authorization_code", code, redirect_uri: REDIRECT, client_id: app, code_verifier: verifier });

  // The first trade is held just before it keeps its grant, and the second is made and answered meanwhile.
  const db1 = env.DB as unknown as { batch: (s: { sql: string }[]) => Promise<unknown> };
  const batch = db1.batch;
  let second: ReturnType<typeof trade> | null = null;
  db1.batch = async (stmts) => {
    if (!second && stmts.some((s) => s.sql.includes("INSERT INTO mcp_grants"))) await (second = trade());
    return batch(stmts);
  };
  const answers = [await trade(), await second!];
  expect(answers.map((a) => a.body.error).filter(Boolean)).toEqual(["invalid_grant"]);
  for (const a of answers) if (a.body.access_token) expect((await initialize(a.body.access_token)).status).toBe(401);
  expect(db.query("SELECT COUNT(*) AS n FROM mcp_grants").get()).toEqual({ n: 0 });
  expect(db.query("SELECT COUNT(*) AS n FROM mcp_tokens").get()).toEqual({ n: 0 });
});

test("a code lasts two minutes", async () => {
  const app = (await register(env)).body.client_id;
  const { verifier, challenge } = await pkce();
  const cookie = await owner();
  const code = (await decide(env, cookie, (await consentPage(env, cookie, authorizePath(app, challenge))).request)).searchParams.get("code")!;
  const row = db.query("SELECT expires_at FROM mcp_codes").get() as { expires_at: number };
  expect(row.expires_at - Date.now()).toBeLessThanOrEqual(120_000);
  db.run("UPDATE mcp_codes SET expires_at = ?", [Date.now() - 1]);
  const late = await tokenRequest(env, { grant_type: "authorization_code", code, redirect_uri: REDIRECT, client_id: app, code_verifier: verifier });
  expect(late.body).toMatchObject({ error: "invalid_grant" });
});

test("an access token lasts an hour; a refresh token gives new ones once, and used again ends the connection", async () => {
  const cookie = await owner();
  const { clientId, access, refresh } = await connect(env, cookie);
  const expiry = (db.query("SELECT expires_at FROM mcp_tokens WHERE kind = 'access'").get() as { expires_at: number }).expires_at;
  expect(Math.abs(expiry - Date.now() - 3_600_000)).toBeLessThan(5000);

  // Expired: a 401 that says the token is no good, so the app refreshes.
  db.run("UPDATE mcp_tokens SET expires_at = ? WHERE kind = 'access'", [Date.now() - 1]);
  const stale = await initialize(access);
  expect(stale.status).toBe(401);
  expect(stale.headers.get("www-authenticate")).toContain('error="invalid_token"');

  const renewed = await tokenRequest(env, { grant_type: "refresh_token", refresh_token: refresh, client_id: clientId });
  expect(renewed.status).toBe(200);
  expect(renewed.body.refresh_token).not.toBe(refresh);
  expect((await initialize(renewed.body.access_token)).status).toBe(200);
  // Rotation: the next refresh uses the new one.
  const third = await tokenRequest(env, { grant_type: "refresh_token", refresh_token: renewed.body.refresh_token, client_id: clientId });
  expect(third.status).toBe(200);
  expect((await initialize(third.body.access_token)).status).toBe(200);

  // The first refresh token, used again: whoever has it may not be the app, so the connection ends.
  const reused = await tokenRequest(env, { grant_type: "refresh_token", refresh_token: refresh, client_id: clientId });
  expect(reused.body).toMatchObject({ error: "invalid_grant" });
  expect((await initialize(third.body.access_token)).status).toBe(401);
  expect((await tokenRequest(env, { grant_type: "refresh_token", refresh_token: third.body.refresh_token, client_id: clientId })).body.error).toBe("invalid_grant");
  expect(db.query("SELECT COUNT(*) AS n FROM mcp_grants").get()).toEqual({ n: 0 });

  // Another app's refresh token is not this one's to use.
  const a = await connect(env, cookie);
  const b = await connect(env, cookie);
  expect((await tokenRequest(env, { grant_type: "refresh_token", refresh_token: a.refresh, client_id: b.clientId })).body.error).toBe("invalid_grant");
  expect((await tokenRequest(env, { grant_type: "password", client_id: b.clientId })).body.error).toBe("unsupported_grant_type");
});

test("an app that registered with a secret must give it", async () => {
  const app = (await register(env, { token_endpoint_auth_method: "client_secret_basic" })).body;
  const { verifier, challenge } = await pkce();
  const cookie = await owner();
  const code = (await decide(env, cookie, (await consentPage(env, cookie, authorizePath(app.client_id, challenge))).request)).searchParams.get("code")!;
  const params = { grant_type: "authorization_code", code, redirect_uri: REDIRECT, code_verifier: verifier };
  expect((await tokenRequest(env, { ...params, client_id: app.client_id })).status).toBe(401);
  expect((await tokenRequest(env, { ...params, client_id: app.client_id, client_secret: "mcp_secret_wrong" })).status).toBe(401);
  const basic = `Basic ${btoa(`${app.client_id}:${app.client_secret}`)}`;
  const got = await tokenRequest(env, params, { authorization: basic });
  expect(got.status).toBe(200);
});

test("tokens and codes are kept only as hashes", async () => {
  const { access, refresh } = await connect(env, await owner());
  const rows = JSON.stringify([...db.query("SELECT * FROM mcp_tokens").all(), ...db.query("SELECT * FROM mcp_codes").all()]);
  expect(rows).not.toContain(access);
  expect(rows).not.toContain(refresh);
  expect(rows).not.toContain("mcp_code_");
  for (const r of db.query("SELECT hash FROM mcp_tokens").all() as { hash: string }[]) expect(r.hash).toMatch(/^[0-9a-f]{64}$/);
});

// ---------- revoking ----------

test("the person lists the apps they let in and revokes one; nobody else sees or revokes them", async () => {
  const s = await sam();
  const first = await connect(env, s.cookie);
  await connect(env, await owner());
  const list = async (token: string) => (await (await request(env, token, "GET", "/api/mcp/clients")).json()) as { clients: Record<string, unknown>[]; url: string | null };
  const mine = await list(s.token);
  expect(mine.url).toBe(`${ORIGIN}/mcp`);
  expect(mine.clients).toEqual([
    { id: expect.stringMatching(/^mc_/), name: "Test App", site: "app.example.net", client_id: first.clientId, connected_at: expect.any(Number), used_at: expect.any(Number) },
  ]);
  const id = mine.clients[0].id as string;
  expect((await list(OWNER_TOKEN)).clients.map((c) => c.id)).not.toContain(id);
  // The admin can't end someone else's either: it isn't theirs.
  expect((await request(env, OWNER_TOKEN, "DELETE", `/api/mcp/clients/${id}`)).status).toBe(404);
  expect((await initialize(first.access)).status).toBe(200);

  expect((await request(env, s.token, "DELETE", `/api/mcp/clients/${id}`)).status).toBe(200);
  expect((await initialize(first.access)).status).toBe(401);
  expect((await tokenRequest(env, { grant_type: "refresh_token", refresh_token: first.refresh, client_id: first.clientId })).body.error).toBe("invalid_grant");
  expect((await list(s.token)).clients).toEqual([]);
  expect((await request(env, s.token, "DELETE", `/api/mcp/clients/${id}`)).status).toBe(404);
});

test("an app revokes its own token (RFC 7009), and signing a user out ends every app they let in", async () => {
  const s = await sam();
  const a = await connect(env, s.cookie);
  const revoke = (token: string, clientId: string) =>
    call(env, "POST", "/oauth/revoke", { headers: { "content-type": "application/x-www-form-urlencoded" }, body: new URLSearchParams({ token, client_id: clientId }).toString() });
  // Someone else's token, or none known: the same answer, and nothing changes.
  const other = (await register(env)).body.client_id;
  expect((await revoke(a.access, other)).status).toBe(200);
  expect((await initialize(a.access)).status).toBe(200);
  expect((await revoke("mcp_at_nothing", a.clientId)).status).toBe(200);
  // Its access token: that one alone.
  expect((await revoke(a.access, a.clientId)).status).toBe(200);
  expect((await initialize(a.access)).status).toBe(401);
  const renewed = await tokenRequest(env, { grant_type: "refresh_token", refresh_token: a.refresh, client_id: a.clientId });
  expect(renewed.status).toBe(200);
  // Its refresh token: the whole connection.
  expect((await revoke(renewed.body.refresh_token, a.clientId)).status).toBe(200);
  expect((await initialize(renewed.body.access_token)).status).toBe(401);

  const b = await connect(env, s.cookie);
  expect((await initialize(b.access)).status).toBe(200);
  expect((await request(env, OWNER_TOKEN, "DELETE", "/api/users/sam")).status).toBe(200);
  expect((await initialize(b.access)).status).toBe(401);
  expect(db.query("SELECT COUNT(*) AS n FROM mcp_grants").get()).toEqual({ n: 0 });
  expect((await tokenRequest(env, { grant_type: "refresh_token", refresh_token: b.refresh, client_id: b.clientId })).body.error).toBe("invalid_grant");
});
