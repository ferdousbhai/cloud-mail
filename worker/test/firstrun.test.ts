import { Database } from "bun:sqlite";
import { afterEach, beforeEach, expect, test } from "bun:test";
import { createRequire } from "node:module";
import { join } from "node:path";
import { handleFirstRun, mxElsewhere, OAUTH, setupPolicy } from "../src/firstrun";
import { applyMigrations, pendingMigrations, splitSql } from "../src/migrate";
import { MIGRATIONS } from "../src/migrations";
import { isWebRequest } from "../src/web";
import { d1, migrate, r2 } from "./support";

const ORIGIN = "https://cloudmail.alex.workers.dev";
const ACCOUNT = "acc1";
const ZONE = "zone1";

let db: Database;
let env: Env;
/** Every request the Worker made outside itself: method, URL and body. */
let calls: { method: string; url: string; body: string }[];
/** How the stand-in Cloudflare answers; tests change it. */
let cf: {
  subdomain: string;
  zoneStatus: string;
  routing: boolean;
  rules: unknown[];
  accountPages?: { id: string; name: string }[][];
  rulePages?: unknown[][];
  sendingFails: boolean;
  /** The signed-in person's Cloudflare user id; empty: the API won't say. */
  userId: string;
  mx: string[];
};

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  env = { DB: d1(db), BUCKET: r2(), API_TOKEN: "" } as unknown as Env;
  calls = [];
  cf = { subdomain: "alex", zoneStatus: "active", routing: false, rules: [], sendingFails: false, userId: "cf-user-alex", mx: [] };
  OAUTH.clientId = "client-123";
});
afterEach(() => {
  OAUTH.clientId = "";
});

const ok = (result: unknown, result_info?: Record<string, unknown>) =>
  Response.json({ success: true, errors: [], result, ...(result_info ? { result_info } : {}) });
const no = (message: string, status = 400) => Response.json({ success: false, errors: [{ code: 1, message }], result: null }, { status });

/** Cloudflare as setup sees it: the OAuth endpoints, DNS over HTTPS and the API. */
const fakeFetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
  const url = String(input);
  const method = init?.method ?? "GET";
  const body = init?.body ? String(init.body) : "";
  calls.push({ method, url, body });
  if (url === OAUTH.token) {
    const p = new URLSearchParams(body);
    return p.get("code") === "good-code" && p.get("code_verifier") ? Response.json({ access_token: "oauth-token" }) : Response.json({ error: "invalid_grant" }, { status: 400 });
  }
  if (url === OAUTH.revoke) return new Response(null, { status: 200 });
  if (url.startsWith("https://cloudflare-dns.com/")) return Response.json({ Answer: cf.mx.map((h) => ({ type: 15, data: `10 ${h}.` })) });
  const path = url.replace("https://api.cloudflare.com/client/v4", "");
  const parsedUrl = new URL(url);
  const page = Number(parsedUrl.searchParams.get("page") ?? "1");
  const route = `${method} ${path.split("?")[0]}`;
  switch (route) {
    case "GET /accounts":
      if (cf.accountPages) {
        const items = cf.accountPages[page - 1] ?? [];
        return ok(items, { page, per_page: 50, count: items.length, total_pages: cf.accountPages.length });
      }
      return ok([{ id: "other", name: "Someone else" }, { id: ACCOUNT, name: "Alex's account" }]);
    case "GET /accounts/other/workers/subdomain":
      return ok({ subdomain: "someone" });
    case `GET /accounts/${ACCOUNT}/workers/subdomain`:
      return ok({ subdomain: cf.subdomain });
    case "GET /zones":
      return ok(path.includes("name=example.com") ? [{ id: ZONE, status: cf.zoneStatus, name_servers: ["a.ns.cloudflare.com"] }] : []);
    case `GET /zones/${ZONE}/email/routing`:
      return ok({ enabled: cf.routing });
    case `POST /zones/${ZONE}/email/routing/dns`:
      return ok({ enabled: true });
    case `GET /zones/${ZONE}/email/routing/rules`:
      if (cf.rulePages) {
        const items = cf.rulePages[page - 1] ?? [];
        return ok(items, { page, per_page: 50, count: items.length, total_pages: cf.rulePages.length });
      }
      return ok(cf.rules);
    case `POST /zones/${ZONE}/email/routing/rules`:
      return ok({ id: "rule1" });
    case `GET /zones/${ZONE}/email/sending/subdomains`:
      return ok([]);
    case `POST /zones/${ZONE}/email/sending/subdomains`:
      return cf.sendingFails ? no("Email Sending requires a paid plan") : ok({ name: "example.com", enabled: true });
    case "GET /user":
      return cf.userId ? ok({ id: cf.userId, email: "alex@example.com" }) : no("Unauthorized to access requested resource", 403);
    case `PUT /accounts/${ACCOUNT}/workers/domains`:
      return ok({ id: "dom1" });
    case `PUT /accounts/${ACCOUNT}/workers/scripts/cloudmail/secrets`:
      return ok({ name: JSON.parse(body).name });
  }
  return no(`unexpected ${route}`, 404);
}) as typeof fetch;

function req(path: string, init: RequestInit = {}, origin = ORIGIN) {
  return handleFirstRun(new Request(`${origin}${path}`, init), env, undefined, fakeFetch);
}

/** Fills in the form and follows it to Cloudflare's sign-in: the redirect and the cookie. */
async function start(form: Record<string, string> = { address: "alex@example.com", client: "alex-client-1" }) {
  const res = (await req("/setup", { method: "POST", body: new URLSearchParams(form) }))!;
  return { res, cookie: (res.headers.get("set-cookie") ?? "").split(";")[0] };
}

const apiCalls = (prefix: string) => calls.filter((c) => `${c.method} ${c.url}`.includes(prefix));

test("setup answers only on the workers.dev address, and only until the Worker has an admin", async () => {
  expect((await req("/setup"))!.status).toBe(200);
  expect((await req("/"))!.headers.get("location")).toBe("/setup");
  expect(await req("/setup", {}, "https://mail.example.com")).toBeNull();
  expect(await req("/api/threads")).toBeNull();
  env = { ...env, API_TOKEN: "set" } as Env;
  expect(await req("/setup")).toBeNull();
  expect(await req("/")).toBeNull();
});

test("the setup page runs no script and posts only here and to Cloudflare's sign-in", async () => {
  const res = (await req("/setup"))!;
  const html = await res.text();
  const csp = res.headers.get("content-security-policy") ?? "";
  expect(html).not.toContain("<script");
  expect(csp).not.toContain("script-src");
  expect(csp).toContain("default-src 'none'");
  expect(csp).toContain("form-action 'self' https://dash.cloudflare.com");
  expect(setupPolicy("n")).toContain("style-src 'nonce-n'");
  expect(res.headers.get("cache-control")).toBe("no-store");
});

test("the form wants the address, and the ID of the OAuth client the page says how to make", async () => {
  const blank = await (await req("/setup"))!.text();
  expect(blank).toContain("Manage Account → OAuth clients → Create client");
  expect(blank).toContain("Token endpoint authentication: None (PKCE)");
  expect(blank).toContain("Redirect URL: https://mail.&#60;your domain&#62;/auth/callback");
  expect(await (await start({ address: "nope", client: "c" })).res.text()).toContain("Enter the address you want mail at");
  const noClient = await (await start({ address: "a@example.com", client: " " })).res.text();
  expect(noClient).toContain("Enter the client ID of the OAuth client you made");
  // With the address known, the exact redirect URL.
  expect(noClient).toContain("Redirect URL: https://mail.example.com/auth/callback");
  OAUTH.clientId = "";
  expect(await (await start()).res.text()).toContain("sign in to Cloudflare yet");
});

test("mail that goes elsewhere today is asked about before anything moves", async () => {
  cf.mx = ["aspmx.l.google.com"];
  const asked = await start();
  expect(asked.res.status).toBe(200);
  expect(await asked.res.text()).toContain("gets its mail at aspmx.l.google.com today");
  expect(asked.cookie).toBe("");
  const moved = await start({ address: "alex@example.com", client: "alex-client-1", move: "yes" });
  expect(moved.res.status).toBe(303);
  cf.mx = ["route1.mx.cloudflare.net"];
  expect(await mxElsewhere("example.com", fakeFetch)).toBeNull();
});

test("sign-in goes to Cloudflare with PKCE, the state naming this Worker, and the verifier kept in this browser", async () => {
  const { res, cookie } = await start();
  expect(res.status).toBe(303);
  const to = new URL(res.headers.get("location")!);
  expect(`${to.origin}${to.pathname}`).toBe(OAUTH.authorize);
  const q = to.searchParams;
  expect(q.get("client_id")).toBe("client-123");
  expect(q.get("redirect_uri")).toBe(OAUTH.redirectUri);
  expect(q.get("response_type")).toBe("code");
  expect(q.get("response_mode")).toBe("fragment");
  expect(q.get("code_challenge_method")).toBe("S256");
  expect(q.get("scope")).toBe(OAUTH.scopes.join(" "));
  expect(q.get("scope")).not.toContain("offline");
  // Who the person is (the web client's admin), and nothing of Cloudflare Access.
  expect(OAUTH.scopes).toContain("user-details.read");
  // Deploying the Worker, by Cloudflare's name for it: workers-scripts.write is refused, and the whole sign-in with it.
  expect(OAUTH.scopes).toContain("workers-scripts.edit");
  expect(OAUTH.scopes.filter((s) => s.startsWith("access-"))).toEqual([]);
  const state = q.get("state")!;
  expect(atob(state.split(".")[1].replace(/-/g, "+").replace(/_/g, "/"))).toBe(ORIGIN);
  expect(res.headers.get("set-cookie")).toContain("HttpOnly; Secure; SameSite=Lax");
  // The challenge is the verifier's hash; the verifier is only in the cookie.
  const pending = JSON.parse(atob(cookie.split("=")[1].replace(/-/g, "+").replace(/_/g, "/")));
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(pending.verifier)));
  expect(q.get("code_challenge")).toBe(btoa(String.fromCharCode(...hash)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, ""));
  expect(to.toString()).not.toContain(pending.verifier);
});

/** Comes back from Cloudflare as the relay page sends the browser. */
async function back(cookie: string, state: string, code = "good-code") {
  return (await req(`/setup/callback?code=${code}&state=${encodeURIComponent(state)}`, { headers: { cookie } }))!;
}

test("a full setup: mail routed, sending on, mail.<domain> signing in its admin, the admin key set last, the token revoked", async () => {
  const { res, cookie } = await start();
  const state = new URL(res.headers.get("location")!).searchParams.get("state")!;
  const done = await back(cookie, state);
  const html = await done.text();
  expect(done.status).toBe(200);
  expect(html).toContain("Cloudmail is ready");
  expect(html).toContain("https://mail.example.com/");

  // Only the account this Worker answers at is touched.
  expect(calls.some((c) => c.url.includes("/accounts/other/") && c.method !== "GET")).toBe(false);
  expect(JSON.parse(apiCalls(`POST https://api.cloudflare.com/client/v4/zones/${ZONE}/email/routing/rules`)[0].body)).toEqual({
    matchers: [{ type: "literal", field: "to", value: "alex@example.com" }],
    actions: [{ type: "worker", value: ["cloudmail"] }],
    enabled: true,
  });
  expect(apiCalls("POST https://api.cloudflare.com/client/v4/zones/zone1/email/routing/dns")).toHaveLength(1);
  // Nothing of Cloudflare Access.
  expect(calls.filter((c) => c.url.includes("/access/"))).toEqual([]);
  expect(JSON.parse(apiCalls("/workers/domains")[0].body)).toEqual({ hostname: "mail.example.com", service: "cloudmail", zone_id: ZONE, environment: "production" });

  const secrets = apiCalls("/workers/scripts/cloudmail/secrets").map((c) => JSON.parse(c.body));
  expect(secrets.map((s) => s.name)).toEqual(["WEB_ACCESS", "API_TOKEN"]);
  expect(JSON.parse(secrets[0].text)).toEqual({ host: "mail.example.com" });
  expect(secrets[1].text).toMatch(/^[0-9a-f]{64}$/);
  expect(html).toContain(secrets[1].text);

  // The Worker's own: the mailbox is the admin's, who signs in with their own Cloudflare account through their client.
  expect(db.query("SELECT email, user_id, screen FROM mailboxes").all()).toEqual([{ email: "alex@example.com", user_id: "owner", screen: 1 }]);
  expect(db.query("SELECT cloudflare_client_id, admin_cloudflare_id, google_client_id FROM web_signin").get()).toEqual({
    cloudflare_client_id: "alex-client-1",
    admin_cloudflare_id: "cf-user-alex",
    google_client_id: "",
  });
  expect(db.query("SELECT COUNT(*) AS n FROM web_logins").get()).toEqual({ n: 0 });
  expect(html).toContain("signing in with your Cloudflare account");

  // The token is used with Cloudflare's API alone, then revoked; the verifier went to the token endpoint.
  const exchange = new URLSearchParams(apiCalls(OAUTH.token)[0].body);
  expect(exchange.get("code_verifier")).toBeTruthy();
  expect(exchange.get("redirect_uri")).toBe(OAUTH.redirectUri);
  expect(new URLSearchParams(apiCalls(OAUTH.revoke)[0].body).get("token")).toBe("oauth-token");
  expect(done.headers.get("set-cookie")).toContain("Max-Age=0");

  // With the secret in place, the web client answers at its host.
  const withWeb = { ...env, WEB_ACCESS: secrets[0].text } as Env;
  expect(isWebRequest(new Request("https://mail.example.com/"), withWeb)).toBe(true);
  expect(isWebRequest(new Request(`${ORIGIN}/`), withWeb)).toBe(false);
});

test("another account's sign-in changes nothing here", async () => {
  cf.subdomain = "not-alex";
  const { res, cookie } = await start();
  const html = await (await back(cookie, new URL(res.headers.get("location")!).searchParams.get("state")!)).text();
  expect(html).toContain("Almost there");
  expect(html).toContain("None of the Cloudflare accounts you signed in to runs cloudmail.alex.workers.dev");
  expect(calls.filter((c) => c.url.startsWith("https://api.cloudflare.com") && c.method !== "GET")).toEqual([]);
  expect(db.query("SELECT COUNT(*) AS n FROM mailboxes").get()).toEqual({ n: 0 });
  expect(apiCalls(OAUTH.revoke)).toHaveLength(1);
});

test("a step the person must do stops setup before the Worker gets an admin, and running it again finishes", async () => {
  cf.userId = "";
  let { res, cookie } = await start();
  let html = await (await back(cookie, new URL(res.headers.get("location")!).searchParams.get("state")!)).text();
  expect(html).toContain("your Cloudflare user");
  expect(apiCalls("/secrets")).toEqual([]);
  expect(db.query("SELECT admin_cloudflare_id FROM web_signin").get()).toEqual({ admin_cloudflare_id: "" });

  cf.userId = "cf-user-alex";
  cf.routing = true;
  cf.rules = [{ id: "rule1", matchers: [{ type: "literal", field: "to", value: "alex@example.com" }], actions: [{ type: "worker", value: ["cloudmail"] }] }];
  calls = [];
  ({ res, cookie } = await start());
  html = await (await back(cookie, new URL(res.headers.get("location")!).searchParams.get("state")!)).text();
  expect(html).toContain("Cloudmail is ready");
  expect(apiCalls("POST https://api.cloudflare.com/client/v4/zones/zone1/email/routing")).toEqual([]);
});

test("sending refused leaves mail coming in, and says so", async () => {
  cf.sendingFails = true;
  const { res, cookie } = await start();
  const html = await (await back(cookie, new URL(res.headers.get("location")!).searchParams.get("state")!)).text();
  expect(html).toContain("Cloudmail is ready");
  expect(html).toContain("Email Sending requires a paid plan");
});

test("setup paginates accounts and email routing rules past page 1", async () => {
  cf.routing = true;
  cf.accountPages = [
    [{ id: "other", name: "Someone else" }],
    [{ id: ACCOUNT, name: "Alex's account" }],
  ];
  cf.rulePages = [
    [{ id: "rule-other", matchers: [{ type: "literal", field: "to", value: "other@example.com" }], actions: [{ type: "worker", value: ["other"] }] }],
    [{ id: "rule-alex", matchers: [{ type: "literal", field: "to", value: "alex@example.com" }], actions: [{ type: "worker", value: ["cloudmail"] }] }],
  ];
  const { res, cookie } = await start();
  const state = new URL(res.headers.get("location")!).searchParams.get("state")!;
  const done = await back(cookie, state);
  expect(done.status).toBe(200);
  expect(await done.text()).toContain("Cloudmail is ready");
  expect(apiCalls("GET https://api.cloudflare.com/client/v4/accounts?")).toHaveLength(2);
  expect(apiCalls(`GET https://api.cloudflare.com/client/v4/zones/${ZONE}/email/routing/rules?`)).toHaveLength(2);
  expect(apiCalls(`POST https://api.cloudflare.com/client/v4/zones/${ZONE}/email/routing/rules`)).toEqual([]);
});

test("a domain still waiting for its nameservers, or a rule sending the address elsewhere, stops setup", async () => {
  cf.zoneStatus = "pending";
  let { res, cookie } = await start();
  expect(await (await back(cookie, new URL(res.headers.get("location")!).searchParams.get("state")!)).text()).toContain("waiting for its nameservers (a.ns.cloudflare.com)");
  cf.zoneStatus = "active";
  cf.rules = [{ id: "r", matchers: [{ field: "to", value: "alex@example.com" }], actions: [{ type: "forward", value: ["old@example.net"] }] }];
  ({ res, cookie } = await start());
  expect(await (await back(cookie, new URL(res.headers.get("location")!).searchParams.get("state")!)).text()).toContain("A rule already sends alex@example.com to forward old@example.net");
  expect(apiCalls("/secrets")).toEqual([]);
});

test("a callback without this browser's sign-in, or with another state, is refused before anything is asked of Cloudflare", async () => {
  const { res, cookie } = await start();
  const state = new URL(res.headers.get("location")!).searchParams.get("state")!;
  calls = [];
  expect((await back("", state)).status).toBe(400);
  expect((await back(cookie, `${state}x`)).status).toBe(400);
  expect(await (await back(cookie, state, "bad-code")).text()).toContain("accept that sign-in");
  expect(calls.filter((c) => c.url.startsWith("https://api.cloudflare.com"))).toEqual([]);
});

test("the Worker applies its migrations itself, keeping cf's record, and applies none twice", async () => {
  const fresh = new Database(":memory:");
  const env1 = d1(fresh) as unknown as D1Database;
  const applied = await applyMigrations(env1);
  expect(applied).toEqual(Object.keys(MIGRATIONS).map((p) => p.split("/").pop()).sort());
  expect(await pendingMigrations(env1)).toEqual([]);
  expect(await applyMigrations(env1)).toEqual([]);
  // The same schema as the files applied one after another.
  const schema = (d: Database) => d.query("SELECT type, name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' AND name != 'd1_migrations' ORDER BY name").all();
  expect(schema(fresh)).toEqual(schema(db));
  // An install from `cloudmail setup` (support.ts records them as cf does) has nothing pending.
  expect(await pendingMigrations(d1(db) as unknown as D1Database)).toEqual([]);
});

test("statements split at semicolons outside strings and comments", () => {
  expect(splitSql("-- a; comment\nCREATE TABLE t (x TEXT DEFAULT 'a;b');\n/* c; */ INSERT INTO t VALUES ('it''s;');\n-- the end;\n")).toEqual([
    "-- a; comment\nCREATE TABLE t (x TEXT DEFAULT 'a;b')",
    "/* c; */ INSERT INTO t VALUES ('it''s;')",
  ]);
});

const { cloudmailRelay } = createRequire(import.meta.url)(join(import.meta.dir, "..", "..", "site", "cloudmail-oauth.js")) as {
  cloudmailRelay: (hash: string, search: string) => string | null;
};

test("the relay page hands the code on to the Worker in the state, and to nothing else", () => {
  const enc = (s: string) => btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  const state = `nonce.${enc(ORIGIN)}`;
  expect(cloudmailRelay(`#code=abc&state=${state}`, "")).toBe(`${ORIGIN}/setup/callback?code=abc&state=${encodeURIComponent(state)}`);
  expect(cloudmailRelay("", `?code=abc&state=${state}`)).toBe(`${ORIGIN}/setup/callback?code=abc&state=${encodeURIComponent(state)}`);
  expect(cloudmailRelay(`#error=access_denied&state=${state}`, "")).toBe(`${ORIGIN}/setup/callback?state=${encodeURIComponent(state)}&error=access_denied`);
  for (const origin of ["https://evil.example.com", "http://cloudmail.alex.workers.dev", "https://a.b.c.workers.dev", "https://workers.dev"]) {
    expect(cloudmailRelay(`#code=abc&state=n.${enc(origin)}`, "")).toBeNull();
  }
  expect(cloudmailRelay("#code=abc&state=nodot", "")).toBeNull();
  expect(cloudmailRelay("", "")).toBeNull();
});
