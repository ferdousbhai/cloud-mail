import { Database } from "bun:sqlite";
import { afterAll, beforeAll, beforeEach, expect, test } from "bun:test";
import worker from "../src/index";
import { clearSignInCaches, verifyIdToken } from "../src/signin";
import { ENDPOINTS, type Providers, providers } from "./oidc";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

// The web client's own sign-in: the admin with Cloudflare, everyone else with Google (src/signin.ts).

const HOST = "mail.example.org";
const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const SARA = "sara@example.net";
const SARAS_GOOGLE = "sara.k@gmail.example";
const CF_CLIENT = "cf-client-1";
const ADMIN_ID = "cf-user-admin";
const GOOGLE_CLIENT = "g-client-1.apps.example";

let p: Providers;
let db: Database;
let env: Env;
const ctx = { waitUntil() {}, passThroughOnException() {}, exports: { Watchers: watchers() } } as unknown as ExecutionContext;

beforeAll(async () => {
  p = await providers();
});
afterAll(() => p.restore());

beforeEach(() => {
  clearSignInCaches();
  p.calls.length = 0;
  db = new Database(":memory:");
  migrate(db);
  addMailbox(db, ME, { name: "Me" });
  db.run("UPDATE web_signin SET cloudflare_client_id = ?, admin_cloudflare_id = ?, google_client_id = ?", [CF_CLIENT, ADMIN_ID, GOOGLE_CLIENT]);
  env = {
    DB: d1(db),
    BUCKET: r2(),
    API_TOKEN: OWNER_TOKEN,
    WATCHERS: watchers(),
    WEB_HOST: HOST,
    GOOGLE_CLIENT_SECRET: p.googleSecret,
    EMAIL: { send: async () => ({ messageId: "x@example.org" }) },
  } as unknown as Env;
});

/** A request to the web client's host, with these cookies. */
function web(method: string, path: string, cookies: string[] = [], headers: Record<string, string> = {}) {
  return worker.fetch(new Request(`https://${HOST}${path}`, { method, headers: { cookie: cookies.join("; "), ...headers } }), env, ctx);
}

/** The name=value of each cookie a response sets. */
function cookiesOf(res: Response): string[] {
  return res.headers.getSetCookie().map((c) => c.split(";")[0]);
}

/** Signs in as a browser would: the login redirect, the provider (with `claims`), and the callback. */
async function signIn(provider: "cloudflare" | "google", claims: Record<string, unknown>, opts: Parameters<Providers["authorize"]>[2] = {}) {
  const login = await web("GET", `/auth/login?with=${provider}`);
  expect(login.status).toBe(303);
  const pending = cookiesOf(login);
  const callback = new URL(p.authorize(login.headers.get("location")!, claims, opts));
  const res = await web("GET", `${callback.pathname}${callback.search}`, pending);
  return { login, pending, res, session: cookiesOf(res).find((c) => c.startsWith("__Host-cloudmail-session=") && c.length > 26) ?? null };
}

async function invite(name: string, mailbox: string) {
  expect((await request(env, OWNER_TOKEN, "POST", "/api/users", { name, mailboxes: [mailbox] })).status).toBe(200);
}

const allow = (email: string, user: string) => request(env, OWNER_TOKEN, "PUT", `/api/web/logins/${encodeURIComponent(email)}`, { user });

// ---------- id_tokens ----------

test("an id_token passes only with the provider's signature, its issuer, this client, its time and this sign-in's nonce", async () => {
  const check = { jwksUri: ENDPOINTS.cloudflare.jwks, issuers: [ENDPOINTS.cloudflare.issuer], clientId: CF_CLIENT, nonce: "n-1" };
  const good = { aud: CF_CLIENT, nonce: "n-1", sub: ADMIN_ID };
  const claims = await verifyIdToken(await p.token("cloudflare", good), check);
  expect(claims).toMatchObject({ sub: ADMIN_ID, iss: "https://dash.cloudflare.com" });
  // An audience list naming this client is fine when it was given to this client.
  expect(await verifyIdToken(await p.token("cloudflare", { ...good, aud: [CF_CLIENT, "other"], azp: CF_CLIENT }), check)).toMatchObject({ sub: ADMIN_ID });

  const now = Math.floor(Date.now() / 1000);
  const refused = async (claims: Record<string, unknown>, opts = {}) => verifyIdToken(await p.token("cloudflare", { ...good, ...claims }, opts), check);
  expect(await refused({ aud: "another-client" })).toBe("wrong audience");
  expect(await refused({ aud: [CF_CLIENT, "other"], azp: "other" })).toBe("wrong authorized party");
  expect(await refused({ iss: "https://evil.example" })).toBe("wrong issuer");
  expect(await refused({ exp: now - 3600 })).toBe("expired id_token");
  expect(await refused({ iat: now + 3600 })).toBe("id_token issued in the future");
  expect(await refused({ nonce: "n-2" })).toBe("wrong nonce");
  expect(await refused({ nonce: undefined })).toBe("wrong nonce");
  expect(await refused({ sub: undefined })).toBe("no subject");
  expect(await refused({}, { key: p.stranger })).toBe("bad signature");
  expect(await refused({}, { kid: "unknown" })).toBe("unknown signing key");
  expect(await refused({}, { alg: "none" })).toBe("unexpected id_token algorithm");
  // Google's key doesn't sign for Cloudflare.
  expect(await verifyIdToken(await p.token("google", { ...good, iss: ENDPOINTS.cloudflare.issuer }, { kid: "cloudflare-1" }), check)).toBe("bad signature");
  // A changed claim breaks the signature.
  const [h, , s] = (await p.token("cloudflare", { ...good, sub: "someone" })).split(".");
  const forged = btoa(JSON.stringify({ ...good, iss: ENDPOINTS.cloudflare.issuer, iat: now, exp: now + 60 })).replace(/=+$/, "");
  expect(await verifyIdToken(`${h}.${forged}.${s}`, check)).toBe("bad signature");
  expect(await verifyIdToken("not.a.token", check)).toBe("malformed id_token");
});

// ---------- the admin, with Cloudflare ----------

test("the admin signs in with Cloudflare: PKCE, scope openid alone, no secret, and the access token given back", async () => {
  const { login, pending, res, session } = await signIn("cloudflare", { sub: ADMIN_ID });
  const to = new URL(login.headers.get("location")!);
  expect(`${to.origin}${to.pathname}`).toBe(ENDPOINTS.cloudflare.authorize);
  expect(Object.fromEntries(to.searchParams)).toMatchObject({
    response_type: "code",
    client_id: CF_CLIENT,
    redirect_uri: `https://${HOST}/auth/callback`,
    // With a permission: Cloudflare's consent fails on `openid` alone.
    scope: "openid user-details.read",
    code_challenge_method: "S256",
  });
  expect(to.searchParams.get("state")).toBeTruthy();
  expect(to.searchParams.get("nonce")).toBeTruthy();
  // The verifier stays in this browser, in a signed cookie of this host's own.
  const set = login.headers.getSetCookie()[0];
  expect(set).toStartWith("__Host-cloudmail-signin=");
  expect(set).toContain("Path=/; Max-Age=600; HttpOnly; Secure; SameSite=Lax");
  expect(to.toString()).not.toContain(pending[0].split("=")[1]);

  expect(res.status).toBe(303);
  expect(res.headers.get("location")).toBe("/");
  expect(res.headers.getSetCookie().find((c) => c.startsWith("__Host-cloudmail-session="))).toContain("Path=/; Max-Age=86400; HttpOnly; Secure; SameSite=Lax");
  expect(res.headers.getSetCookie().find((c) => c.startsWith("__Host-cloudmail-signin="))).toContain("Max-Age=0");
  const exchange = p.calls.find((c) => c.url === ENDPOINTS.cloudflare.token)!.body;
  expect(exchange.get("code_verifier")).toBeTruthy();
  expect(exchange.has("client_secret")).toBe(false);
  expect(p.calls.some((c) => c.url === ENDPOINTS.cloudflare.revoke && c.body.get("token")?.startsWith("access-"))).toBe(true);

  const page = await web("GET", "/", [session!]);
  expect(page.status).toBe(200);
  expect(await page.text()).toContain("app.js");
  expect(await (await web("GET", "/api/web/session", [session!])).json()).toEqual({ user: { name: "owner" }, signed_in_with: "cloudflare", email: null });
  // Only the admin's own sessions in D1, and those only as a hash.
  const rows = db.query("SELECT id, user_id, provider, identity FROM web_sessions").all() as { id: string }[];
  expect(rows).toEqual([{ id: expect.stringMatching(/^[0-9a-f]{64}$/), user_id: "owner", provider: "cloudflare", identity: ADMIN_ID }]);
  expect(session).not.toContain(rows[0].id);
});

test("a Cloudflare account that isn't the admin's recorded one is told so, in the page and the log, and kept out", async () => {
  const logged: string[] = [];
  const log = console.log;
  console.log = (...a: unknown[]) => void logged.push(a.join(" "));
  try {
    const { res, session } = await signIn("cloudflare", { sub: "cf-user-someone-else" });
    expect(res.status).toBe(403);
    expect(session).toBeNull();
    expect(await res.text()).toContain("That Cloudflare account (user cf-user-someone-else) isn&#39;t this Cloudmail&#39;s admin.");
    expect(logged).toEqual([
      `Cloudflare sign-in refused: the id_token's sub "cf-user-someone-else" is not the admin's recorded Cloudflare user id "${ADMIN_ID}"`,
    ]);
  } finally {
    console.log = log;
  }
  expect(db.query("SELECT COUNT(*) AS n FROM web_sessions").get()).toEqual({ n: 0 });
});

test("a sign-in that comes back changed, late, or to another browser is refused", async () => {
  const login = await web("GET", "/auth/login?with=cloudflare");
  const pending = cookiesOf(login);
  const back = new URL(p.authorize(login.headers.get("location")!, { sub: ADMIN_ID }));
  const callback = (q: URLSearchParams, cookies: string[]) => web("GET", `/auth/callback?${q}`, cookies);
  const other = new URLSearchParams(back.search);
  other.set("state", "forged");
  expect((await callback(other, pending)).status).toBe(400);
  expect((await callback(back.searchParams, [])).status).toBe(400);
  const [name, value] = pending[0].split("=");
  expect((await callback(back.searchParams, [`${name}=${value.slice(0, -2)}xx`])).status).toBe(400);
  // A nonce that isn't this sign-in's: the id_token was meant for another.
  const login2 = await web("GET", "/auth/login?with=cloudflare");
  const replayed = new URL(p.authorize(login2.headers.get("location")!, { sub: ADMIN_ID, nonce: "from-another-sign-in" }));
  const res = await callback(replayed.searchParams, cookiesOf(login2));
  expect(res.status).toBe(403);
  expect(await res.text()).toContain("wrong nonce");
  // The code is worth nothing without this browser's verifier.
  expect(p.calls.filter((c) => c.url === ENDPOINTS.cloudflare.token)).toHaveLength(1);
  expect(db.query("SELECT COUNT(*) AS n FROM web_sessions").get()).toEqual({ n: 0 });
  // The provider said no.
  const login3 = await web("GET", "/auth/login?with=cloudflare");
  const state = new URL(login3.headers.get("location")!).searchParams.get("state");
  expect(await (await web("GET", `/auth/callback?error=access_denied&state=${state}`, cookiesOf(login3))).text()).toContain("Sign-in was cancelled");
});

// ---------- everyone else, with Google ----------

test("with Google, an address the admin gave to a user opens that user's mail, verified by Google and with the secret", async () => {
  await invite("sara", SARA);
  // Not given to anyone: refused, a mailbox's own address included.
  for (const email of [SARAS_GOOGLE, SARA, ME]) {
    const { res, session } = await signIn("google", { email, email_verified: true });
    expect(res.status).toBe(403);
    expect(session).toBeNull();
    expect(await res.text()).toContain(`cloudmail web allow ${email} &#60;user&#62;`);
  }
  expect((await allow(SARAS_GOOGLE, "sara")).status).toBe(200);
  // Unverified: refused.
  const unverified = await signIn("google", { email: SARAS_GOOGLE, email_verified: false });
  expect(unverified.res.status).toBe(403);
  expect(await unverified.res.text()).toContain("Google hasn&#39;t verified");

  const { login, session } = await signIn("google", { email: "Sara.K@Gmail.example", email_verified: true });
  const to = new URL(login.headers.get("location")!);
  expect(Object.fromEntries(to.searchParams)).toMatchObject({ client_id: GOOGLE_CLIENT, scope: "openid email", code_challenge_method: "S256" });
  const exchange = p.calls.filter((c) => c.url === ENDPOINTS.google.token).at(-1)!.body;
  expect(exchange.get("client_secret")).toBe(p.googleSecret);
  expect(await (await web("GET", "/api/web/session", [session!])).json()).toEqual({ user: { name: "sara" }, signed_in_with: "google", email: SARAS_GOOGLE });
  expect(((await (await web("GET", "/api/mailboxes", [session!])).json()) as { mailboxes: { email: string }[] }).mailboxes.map((m) => m.email)).toEqual([SARA]);
});

test("the admin is never a Google sign-in, and only the admin says who signs in or how", async () => {
  expect((await allow("me@gmail.example", "owner")).status).toBe(400);
  expect(await (await request(env, OWNER_TOKEN, "GET", "/api/web/signin")).json()).toEqual({
    cloudflare: { client_id: CF_CLIENT, admin_id: ADMIN_ID },
    google: { client_id: GOOGLE_CLIENT, secret_set: true },
  });
  // Half a Cloudflare sign-in is no sign-in.
  expect((await request(env, OWNER_TOKEN, "PUT", "/api/web/signin", { cloudflare_client_id: "c" })).status).toBe(400);
  expect((await request(env, OWNER_TOKEN, "PUT", "/api/web/signin", { google_client_id: "has space" })).status).toBe(400);
  expect((await request(env, "nope", "GET", "/api/web/signin")).status).toBe(401);
  // In the browser, not even the admin.
  const { session } = await signIn("cloudflare", { sub: ADMIN_ID });
  expect((await web("GET", "/api/web/signin", [session!])).status).toBe(403);
  expect((await web("GET", "/api/web/logins", [session!])).status).toBe(403);
});

// ---------- the page ----------

test("signed out, the page is the sign-in page: a button for each sign-in set up, its own styles, no script", async () => {
  const res = await web("GET", "/");
  expect(res.status).toBe(401);
  const html = await res.text();
  expect(html).toContain('href="/auth/login?with=cloudflare"');
  expect(html).toContain('href="/auth/login?with=google"');
  expect(html).not.toContain("<script");
  const csp = res.headers.get("content-security-policy")!;
  const nonce = csp.match(/'nonce-([^']+)'/)![1];
  expect(html).toContain(`<style nonce="${nonce}">`);
  expect(csp).toBe(`default-src 'none'; style-src 'nonce-${nonce}'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'`);
  // Every path, the files and the API too.
  for (const path of ["/app.js", "/archive", "/sw.js"]) expect((await web("GET", path)).status).toBe(401);
  const api = await web("GET", "/api/threads");
  expect(api.status).toBe(401);
  expect(await api.json()).toEqual({ error: "sign in first" });
  // A bearer token is no way in on the web client's host.
  expect((await web("GET", "/api/threads", [], { authorization: `Bearer ${OWNER_TOKEN}` })).status).toBe(401);

  // Without Google's secret, only Cloudflare; with nothing set up, a word for the admin.
  env = { ...env, GOOGLE_CLIENT_SECRET: undefined } as Env;
  expect(await (await web("GET", "/")).text()).not.toContain("with=google");
  expect((await web("GET", "/auth/login?with=google")).status).toBe(404);
  db.run("UPDATE web_signin SET cloudflare_client_id = '', admin_cloudflare_id = ''");
  expect(await (await web("GET", "/")).text()).toContain("cloudmail web cloudflare --client-id");
});

// ---------- sessions ----------

test("a session cookie changed in any way, or another kind of cookie, lets nobody in", async () => {
  const { session, pending } = await signIn("cloudflare", { sub: ADMIN_ID });
  const [name, value] = [session!.slice(0, session!.indexOf("=")), session!.slice(session!.indexOf("=") + 1)];
  const [sid, mac] = [value.slice(0, value.lastIndexOf(".")), value.slice(value.lastIndexOf(".") + 1)];
  const flip = (s: string) => (s[0] === "A" ? "B" : "A") + s.slice(1);
  for (const forged of [`${flip(sid)}.${mac}`, `${sid}.${flip(mac)}`, sid, `${sid}.`, ""]) {
    expect((await web("GET", "/api/web/session", [`${name}=${forged}`])).status).toBe(401);
  }
  // The sign-in cookie, signed by the same key, is not a session.
  expect((await web("GET", "/api/web/session", [`${name}=${pending[0].split("=")[1]}`])).status).toBe(401);
  // Nor is a session signed by another key: the Worker's own is in D1, never sent anywhere.
  db.run("UPDATE web_signin SET session_key = ?", ["00".repeat(32)]);
  expect((await web("GET", "/api/web/session", [session!])).status).toBe(401);
});

test("signing out ends the session in the Worker, not only in the browser; only this page can do it", async () => {
  const { session } = await signIn("cloudflare", { sub: ADMIN_ID });
  // A form elsewhere can't sign anyone out.
  expect((await web("POST", "/auth/logout", [session!])).status).toBe(403);
  expect((await web("GET", "/auth/logout", [session!])).status).toBe(405);
  const out = await web("POST", "/auth/logout", [session!], { "x-cloudmail": "web" });
  expect(out.status).toBe(200);
  expect(out.headers.get("clear-site-data")).toBe('"cache", "storage"');
  expect(out.headers.get("cache-control")).toBe("no-store");
  expect(out.headers.getSetCookie()[0]).toStartWith("__Host-cloudmail-session=; Path=/; Max-Age=0");
  expect(db.query("SELECT COUNT(*) AS n FROM web_sessions").get()).toEqual({ n: 0 });
  // The cookie kept anyway opens nothing.
  expect((await web("GET", "/api/web/session", [session!])).status).toBe(401);
});

test("a session ends with its day, with `user revoke`, and when what let it in changes", async () => {
  await invite("sara", SARA);
  await allow(SARAS_GOOGLE, "sara");
  const admin = async () => (await signIn("cloudflare", { sub: ADMIN_ID })).session!;
  const sara = async () => (await signIn("google", { email: SARAS_GOOGLE, email_verified: true })).session!;
  const open = async (cookie: string) => (await web("GET", "/api/web/session", [cookie])).status === 200;

  let s = await admin();
  db.run("UPDATE web_sessions SET expires_at = ?", [Date.now() - 1]);
  expect(await open(s)).toBe(false);

  // Another Cloudflare id recorded for the admin, or Cloudflare sign-in turned off.
  s = await admin();
  db.run("UPDATE web_signin SET admin_cloudflare_id = 'cf-user-new'");
  expect(await open(s)).toBe(false);
  db.run("UPDATE web_signin SET admin_cloudflare_id = ?", [ADMIN_ID]);
  expect(await open(s)).toBe(true);

  // The address taken away, or given to someone else; Google sign-in turned off; the user revoked.
  let g = await sara();
  expect((await request(env, OWNER_TOKEN, "DELETE", `/api/web/logins/${encodeURIComponent(SARAS_GOOGLE)}`)).status).toBe(200);
  expect(await open(g)).toBe(false);
  await allow(SARAS_GOOGLE, "sara");
  g = await sara();
  await invite("bob", "bob@example.net");
  await allow(SARAS_GOOGLE, "bob");
  expect(await open(g)).toBe(false);
  await allow(SARAS_GOOGLE, "sara");
  g = await sara();
  expect((await request(env, OWNER_TOKEN, "PUT", "/api/web/signin", { google_client_id: "" })).status).toBe(200);
  expect(await open(g)).toBe(false);
  db.run("UPDATE web_signin SET google_client_id = ?", [GOOGLE_CLIENT]);
  g = await sara();
  expect(await open(s)).toBe(true);
  expect((await request(env, OWNER_TOKEN, "DELETE", "/api/users/sara")).status).toBe(200);
  expect(await open(g)).toBe(false);
  expect(db.query("SELECT user_id FROM web_sessions").all()).toEqual([{ user_id: "owner" }]);
});
