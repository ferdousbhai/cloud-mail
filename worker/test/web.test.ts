import { Database } from "bun:sqlite";
import { afterAll, beforeAll, beforeEach, expect, test } from "bun:test";
import { clearAccessKeys } from "../src/access";
import { handleEmail } from "../src/ingest";
import worker from "../src/index";
import { type AccessTeam, accessTeam, AUD, TEAM } from "./access";
import { NOTICE } from "../src/watchers";
import type { FakeSocket } from "./runtime";
import { d1, migrate, r2, request, watchers } from "./support";

const HOST = "mail.example.org";
const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const SARA = "sara@saraadolfsen.com";

let team: AccessTeam;
let db: Database;
let env: Env;
let sent: Record<string, unknown>[];
let waits: Promise<unknown>[];
let ns: ReturnType<typeof watchers>;
const ctx = {
  waitUntil: (p: Promise<unknown>) => void waits.push(p),
  passThroughOnException() {},
  get exports() {
    return { Watchers: ns };
  },
} as unknown as ExecutionContext;

beforeAll(async () => {
  team = await accessTeam();
});
afterAll(() => team.restore());

beforeEach(() => {
  clearAccessKeys();
  db = new Database(":memory:");
  migrate(db);
  db.run(`INSERT INTO mailboxes (email, name, screen, position, created_at) VALUES ('${ME}', 'Me', 1, 0, 0)`);
  sent = [];
  waits = [];
  ns = watchers();
  env = {
    DB: d1(db),
    BUCKET: r2(),
    API_TOKEN: OWNER_TOKEN,
    EMAIL: {
      send: async (m: Record<string, unknown>) => {
        sent.push(m);
        return { messageId: `sent-${sent.length}@example.org` };
      },
    },
    WATCHERS: ns,
    WEB_HOST: HOST,
    ACCESS_TEAM_DOMAIN: TEAM,
    ACCESS_AUD: AUD,
  } as unknown as Env;
});

/** A request to the web client's host, signed in as `email` (or with the token given). */
async function web(email: string | null, method: string, path: string, body?: unknown, headers: Record<string, string> = {}) {
  const token = email === null ? null : await team.token({ email });
  const res = await worker.fetch(
    new Request(`https://${HOST}${path}`, {
      method,
      headers: {
        ...(token ? { "cf-access-jwt-assertion": token } : {}),
        ...(method === "GET" ? {} : { "x-cloudmail": "web", "sec-fetch-site": "same-origin", "content-type": "application/json" }),
        ...headers,
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    }),
    env,
    ctx,
  );
  return res;
}

async function webJson<T = Record<string, unknown>>(email: string, method: string, path: string, body?: unknown) {
  const res = await web(email, method, path, body);
  return { status: res.status, body: (await res.json()) as T };
}

/** Delivers a message as Email Routing would. */
async function deliver(to: string, from: string, subject: string, text = "hello", extra: Record<string, string> = {}) {
  const headers = { From: from, To: to, Subject: subject, "Message-ID": `<${crypto.randomUUID()}@x>`, ...extra };
  const raw = `${Object.entries(headers).map(([k, v]) => `${k}: ${v}`).join("\r\n")}\r\n\r\n${text}\r\n`;
  await handleEmail(
    { from: from.match(/<(.+)>/)?.[1] ?? from, to, raw: new Response(raw).body, forward: async () => {} } as unknown as ForwardableEmailMessage,
    env,
  );
}

async function inviteSara() {
  const res = await request(env, OWNER_TOKEN, "POST", "/api/users", { name: "sara", mailboxes: [SARA] });
  expect(res.status).toBe(200);
}

type Threads = { threads: { id: string; subject: string; category: string; unread: boolean; snoozed_until: number | null }[] };

// ---------- Access ----------

test("the page needs a valid Access token, and comes with a nonce'd CSP", async () => {
  const res = await web(ME, "GET", "/");
  expect(res.status).toBe(200);
  const csp = res.headers.get("content-security-policy")!;
  const nonce = csp.match(/'nonce-([^']+)'/)![1];
  const html = await res.text();
  expect(html).toContain(`nonce="${nonce}"`);
  expect(html).not.toContain("{{nonce}}");
  expect(csp).toContain("default-src 'none'");
  expect(csp).toContain("frame-ancestors 'none'");
  expect(csp).not.toContain("unsafe-inline");
  // Another load, another nonce.
  expect((await web(ME, "GET", "/")).headers.get("content-security-policy")).not.toBe(csp);
  // Deep links are the app too; files are served from here.
  expect((await web(ME, "GET", "/feed")).headers.get("content-type")).toContain("text/html");
  expect((await web(ME, "GET", "/app.js")).headers.get("content-type")).toContain("javascript");
  expect((await web(ME, "GET", "/sw.js")).status).toBe(200);
});

test("nothing is served without a token Access signed for this application", async () => {
  const expect403 = async (token: string | null, path = "/") => {
    const res = await worker.fetch(new Request(`https://${HOST}${path}`, { headers: token ? { "cf-access-jwt-assertion": token } : {} }), env, ctx);
    expect(res.status).toBe(403);
  };
  await expect403(null);
  await expect403(null, "/api/threads");
  await expect403(null, "/app.js");
  await expect403("not.a.token");
  await expect403(await team.token({ email: ME }, { key: team.stranger }));
  await expect403(await team.token({ email: ME }, { kid: "unknown" }));
  await expect403(await team.token({ email: ME, aud: ["another-app"] }));
  await expect403(await team.token({ email: ME, iss: "https://evil.cloudflareaccess.com" }));
  await expect403(await team.token({ email: ME, exp: Math.floor(Date.now() / 1000) - 3600 }));
  await expect403(await team.token({ email: ME, nbf: Math.floor(Date.now() / 1000) + 3600 }));
  // A service token names no one; an org token isn't this application's.
  await expect403(await team.token({ email: undefined, common_name: "client.access" }));
  await expect403(await team.token({ email: ME, type: "org" }));
  // A tampered payload breaks the signature.
  const [h, , s] = (await team.token({ email: SARA })).split(".");
  const forged = btoa(JSON.stringify({ aud: [AUD], iss: TEAM, exp: 9e9, email: ME, type: "app" })).replace(/=+$/, "");
  await expect403(`${h}.${forged}.${s}`);
  // A bearer token is no way in on the web client's host.
  const bearer = await worker.fetch(new Request(`https://${HOST}/api/threads`, { headers: { authorization: `Bearer ${OWNER_TOKEN}` } }), env, ctx);
  expect(bearer.status).toBe(403);
  // Without Access settings the web client is off.
  env = { ...env, ACCESS_AUD: "" } as Env;
  expect((await web(ME, "GET", "/")).status).toBe(503);
});

test("the API on the workers.dev host is the bearer-token API it was", async () => {
  expect((await request(env, OWNER_TOKEN, "GET", "/api/me")).status).toBe(200);
  const res = await worker.fetch(new Request("https://cloudmail.test.workers.dev/"), env, ctx);
  expect(res.status).toBe(404);
  // Web off: the host is just another host.
  env = { ...env, WEB_HOST: "" } as Env;
  expect((await worker.fetch(new Request(`https://${HOST}/`), env, ctx)).status).toBe(404);
});

test("a sign-in email opens its own user's mail, and only that", async () => {
  await inviteSara();
  await deliver(ME, "Ann <ann@a.example>", "For me");
  await deliver(SARA, "Bob <bob@b.example>", "For Sara");
  const mine = (await request(env, OWNER_TOKEN, "GET", "/api/threads?folder=screener").then((r) => r.json())) as Threads;
  expect(mine.threads.map((t) => t.subject)).toEqual(["For me"]);

  // A mailbox signs in as its user; any other address only once the admin says whose it is.
  expect((await webJson(ME, "GET", "/api/web/session")).body).toEqual({ user: { name: "owner" }, email: ME });
  expect((await web("sara@gmail.example", "GET", "/")).status).toBe(403);
  expect((await request(env, OWNER_TOKEN, "PUT", "/api/web/logins/Sara%40Gmail.example", { user: "sara" })).status).toBe(200);
  expect((await webJson("sara@gmail.example", "GET", "/api/web/session")).body.user).toEqual({ name: "sara" });
  const logins = (await (await request(env, OWNER_TOKEN, "GET", "/api/web/logins")).json()) as { logins: unknown[] };
  expect(logins.logins).toEqual([
    { email: ME, user: "owner", source: "mailbox" },
    { email: "sara@gmail.example", user: "sara", source: "login" },
    { email: SARA, user: "sara", source: "mailbox" },
  ]);

  const saras = await webJson<Threads>("sara@gmail.example", "GET", "/api/threads?folder=screener");
  expect(saras.body.threads.map((t) => t.subject)).toEqual(["For Sara"]);
  expect((await webJson("sara@gmail.example", "GET", `/api/threads/${mine.threads[0].id}`)).status).toBe(404);
  expect((await webJson("sara@gmail.example", "GET", `/api/threads/${mine.threads[0].id}/state`)).status).toBe(404);
  expect((await webJson("sara@gmail.example", "POST", `/api/threads/${mine.threads[0].id}/later`, { on: true })).status).toBe(404);

  // Revoked is out everywhere, the browser included; purged takes the sign-in address too.
  await request(env, OWNER_TOKEN, "DELETE", "/api/users/sara");
  expect((await web("sara@gmail.example", "GET", "/")).status).toBe(403);
  expect((await web(SARA, "GET", "/")).status).toBe(403);
  await request(env, OWNER_TOKEN, "DELETE", "/api/users/sara?purge=1");
  expect(db.query("SELECT COUNT(*) AS n FROM web_logins").get()).toEqual({ n: 0 });
});

test("in the browser nobody is the admin, and a page elsewhere can't post here", async () => {
  for (const path of ["/api/users", "/api/machines", "/api/web/logins"]) expect((await web(ME, "GET", path)).status).toBe(403);
  expect((await web(ME, "POST", "/api/machines")).status).toBe(403);
  expect((await web(ME, "POST", "/api/connect", { code: "x" })).status).toBe(403);
  // Only the admin, with a bearer token, says who may sign in.
  await inviteSara();
  const res = await request(env, "nope", "PUT", "/api/web/logins/a%40b.example", { user: "sara" });
  expect(res.status).toBe(401);

  await deliver(ME, "Ann <ann@a.example>", "Hello");
  const [t] = (await webJson<Threads>(ME, "GET", "/api/threads?folder=screener")).body.threads;
  // No header of ours, or sent from another site: refused.
  expect((await web(ME, "POST", `/api/threads/${t.id}/read`, { unread: true }, { "x-cloudmail": "" })).status).toBe(403);
  expect((await web(ME, "POST", `/api/threads/${t.id}/read`, { unread: true }, { "sec-fetch-site": "cross-site" })).status).toBe(403);
  expect((await web(ME, "POST", `/api/threads/${t.id}/read`, { unread: true })).status).toBe(200);
});

// ---------- HEY's piles and Gmail's snooze ----------

test("approved senders' mail goes to the Imbox, The Feed or the Paper Trail", async () => {
  for (const [from, subject] of [
    ["Ann <ann@a.example>", "Lunch?"],
    ["News <news@n.example>", "Weekly digest"],
    ["Shop <receipts@s.example>", "Your receipt"],
  ]) {
    await deliver(ME, from, subject);
    const email = from.match(/<(.+)>/)![1];
    expect((await webJson(ME, "POST", `/api/senders/${encodeURIComponent(email)}`, { status: "approved" })).status).toBe(200);
  }
  expect((await webJson(ME, "POST", "/api/senders/news%40n.example/category", { category: "feed" })).body).toEqual({ ok: true, category: "feed" });
  expect((await webJson(ME, "POST", "/api/senders/receipts%40s.example/category", { category: "paper_trail" })).status).toBe(200);
  expect((await webJson(ME, "POST", "/api/senders/receipts%40s.example/category", { category: "spam" })).status).toBe(400);

  const view = async (v: string) => (await webJson<Threads>(ME, "GET", `/api/views/${v}`)).body.threads.map((t) => t.subject);
  expect(await view("imbox")).toEqual(["Lunch?"]);
  expect(await view("feed")).toEqual(["Weekly digest"]);
  expect(await view("paper_trail")).toEqual(["Your receipt"]);
  expect((await webJson(ME, "GET", "/api/views/nope")).status).toBe(404);
  // Mail that comes later follows its sender.
  await deliver(ME, "News <news@n.example>", "Another digest");
  expect(await view("feed")).toEqual(["Another digest", "Weekly digest"]);
  expect((await webJson<{ counts: Record<string, number> }>(ME, "GET", "/api/views")).body.counts).toMatchObject({ imbox_unread: 1, feed_unread: 2, paper_trail_unread: 1 });
  // Back to the Imbox.
  await webJson(ME, "POST", "/api/senders/news%40n.example/category", { category: "imbox" });
  expect(await view("feed")).toEqual([]);
  // The CLI's Inbox still has all of them.
  expect(((await (await request(env, OWNER_TOKEN, "GET", "/api/threads?folder=inbox")).json()) as Threads).threads).toHaveLength(4);
});

test("Reply Later and Set Aside take a thread out of the Imbox into a pile; snooze until a time, or new mail", async () => {
  await deliver(ME, "Ann <ann@a.example>", "Question");
  await webJson(ME, "POST", "/api/senders/ann%40a.example", { status: "approved" });
  const [t] = (await webJson<Threads>(ME, "GET", "/api/views/imbox")).body.threads;
  const view = async (v: string) => (await webJson<Threads>(ME, "GET", `/api/views/${v}`)).body.threads.map((x) => x.id);

  expect((await webJson(ME, "POST", `/api/threads/${t.id}/later`, { on: true })).status).toBe(200);
  expect(await view("imbox")).toEqual([]);
  expect(await view("reply_later")).toEqual([t.id]);
  expect((await webJson(ME, "GET", `/api/threads/${t.id}/state`)).body).toEqual({ reply_later: true, set_aside: false, snoozed_until: null, category: "imbox" });
  await webJson(ME, "POST", `/api/threads/${t.id}/later`, { on: false });
  await webJson(ME, "POST", `/api/threads/${t.id}/aside`, { on: true });
  expect(await view("set_aside")).toEqual([t.id]);
  await webJson(ME, "POST", `/api/threads/${t.id}/aside`, { on: false });
  expect((await webJson(ME, "POST", `/api/threads/${t.id}/aside`, { on: "yes" })).status).toBe(400);

  const until = Date.now() + 3600_000;
  expect((await webJson(ME, "POST", `/api/threads/${t.id}/snooze`, { until: Date.now() - 1 })).status).toBe(400);
  expect((await webJson(ME, "POST", `/api/threads/${t.id}/snooze`, { until })).status).toBe(200);
  expect(await view("imbox")).toEqual([]);
  expect(await view("snoozed")).toEqual([t.id]);
  // Its time comes: back, at the top.
  db.run("UPDATE threads SET snoozed_until = ? WHERE id = ?", [Date.now() - 1000, t.id]);
  const back = (await webJson<{ threads: { id: string; sort_at: number }[] }>(ME, "GET", "/api/views/imbox")).body.threads;
  expect(back.map((x) => x.id)).toEqual([t.id]);
  // Or someone writes in it first.
  await webJson(ME, "POST", `/api/threads/${t.id}/snooze`, { until });
  expect(await view("imbox")).toEqual([]);
  await deliver(ME, "Ann <ann@a.example>", "Re: Question", "one more thing", { "In-Reply-To": "<none@x>" });
  db.run("UPDATE threads SET unread = 1 WHERE id = ?", [t.id]);
  expect(await view("imbox")).toContain(t.id);
  expect(await view("snoozed")).toEqual([]);
});

// ---------- reading ----------

test("a message's body is its own page: no scripts, no handlers, no remote images until asked", async () => {
  const html = `<p onclick="steal()">Hi <a href="javascript:alert(1)">x</a> <a href="https://ok.example/">ok</a></p><script>steal()</script>
    <img src="https://tracker.example/p.gif"><iframe src="https://x.example"></iframe><form action="https://x.example"><input name=a>keep</form>
    <meta http-equiv="refresh" content="0;url=https://x.example">`;
  await deliver(ME, "Ann <ann@a.example>", "HTML", `--b\r\nContent-Type: text/html\r\n\r\n${html}\r\n--b--`, {
    "MIME-Version": "1.0",
    "Content-Type": 'multipart/alternative; boundary="b"',
  });
  const [t] = (await webJson<Threads>(ME, "GET", "/api/threads?folder=screener")).body.threads;
  const { messages } = (await webJson<{ messages: { id: string }[] }>(ME, "GET", `/api/threads/${t.id}`)).body;
  const res = await web(ME, "GET", `/api/messages/${messages[0].id}/body`);
  expect(res.status).toBe(200);
  const csp = res.headers.get("content-security-policy")!;
  expect(csp).toContain("default-src 'none'");
  expect(csp).toContain("img-src data:;");
  expect(csp).toContain("sandbox allow-same-origin allow-popups");
  expect(csp).not.toContain("script-src");
  const page = await res.text();
  for (const gone of ["<script", "onclick", "javascript:", "<iframe", "<form", "<input", "http-equiv"]) expect(page).not.toContain(gone);
  expect(page).toContain("keep");
  expect(page).toContain('href="https://ok.example/" target="_blank" rel="noopener noreferrer"');
  expect((await web(ME, "GET", `/api/messages/${messages[0].id}/body?images=1`)).headers.get("content-security-policy")).toContain("img-src data: https: http:");
  // Not someone else's.
  await inviteSara();
  expect((await web(SARA, "GET", `/api/messages/${messages[0].id}/body`)).status).toBe(404);
});

test("pictures, PDFs and text are shown; anything that could run is only downloaded", async () => {
  const b64 = (s: string) => Buffer.from(s).toString("base64");
  const res = await webJson<{ message: { attachments: { id: string; filename: string }[] } }>(ME, "POST", "/api/send", {
    to: ["ann@a.example"],
    subject: "Files",
    text: "see",
    attachments: [
      { filename: "a.png", mime_type: "image/png", content: b64("png") },
      { filename: "b.svg", mime_type: "image/svg+xml", content: b64("<svg onload=alert(1)>") },
      { filename: "c.html", mime_type: "text/html", content: b64("<script>") },
      { filename: "d.txt", mime_type: "text/plain", content: b64("plain") },
    ],
  });
  expect(res.status).toBe(200);
  const [png, svg, html, txt] = res.body.message.attachments;
  const shown = await web(ME, "GET", `/api/attachments/${png.id}/preview`);
  expect(shown.status).toBe(200);
  expect(shown.headers.get("content-disposition")).toStartWith("inline");
  expect(shown.headers.get("content-security-policy")).toContain("sandbox");
  expect(shown.headers.get("x-content-type-options")).toBe("nosniff");
  expect((await web(ME, "GET", `/api/attachments/${svg.id}/preview`)).status).toBe(415);
  expect((await web(ME, "GET", `/api/attachments/${html.id}/preview`)).status).toBe(415);
  const text = await web(ME, "GET", `/api/attachments/${txt.id}/preview`);
  expect(text.headers.get("content-type")).toBe("text/plain; charset=utf-8");
  expect(await text.text()).toBe("plain");
  await inviteSara();
  expect((await web(SARA, "GET", `/api/attachments/${png.id}/preview`)).status).toBe(404);
});

// ---------- undo send ----------

type Schedule = { state: string; error: string | null; send_at: number | null };

test("a draft given a delay is sent when it comes, once, unless it is taken back", async () => {
  const draft = (await webJson<{ draft: { id: string } }>(ME, "POST", "/api/drafts", { to: ["ann@a.example"], subject: "Hi", text: "hello" })).body.draft;
  // Taken back in time: nothing goes.
  expect((await webJson(ME, "POST", `/api/drafts/${draft.id}/schedule`, { delay: 0.05 })).status).toBe(200);
  expect((await webJson<Schedule>(ME, "GET", `/api/drafts/${draft.id}/schedule`)).body.state).toBe("scheduled");
  expect((await webJson(ME, "DELETE", `/api/drafts/${draft.id}/schedule`)).status).toBe(200);
  await Promise.all(waits);
  expect(sent).toHaveLength(0);
  expect((await webJson<Schedule>(ME, "GET", `/api/drafts/${draft.id}/schedule`)).body.state).toBe("draft");

  // Left alone: sent, and the draft is gone.
  await webJson(ME, "POST", `/api/drafts/${draft.id}/schedule`, { delay: 0 });
  await Promise.all(waits);
  expect(sent).toHaveLength(1);
  expect((await webJson<Schedule>(ME, "GET", `/api/drafts/${draft.id}/schedule`)).body.state).toBe("sent");
  // Too late to take back, and the net under a stopped timer sends nothing twice.
  expect((await webJson(ME, "DELETE", `/api/drafts/${draft.id}/schedule`)).status).toBe(404);
  await webJson(ME, "GET", "/api/views");
  await Promise.all(waits);
  expect(sent).toHaveLength(1);

  expect((await webJson(ME, "POST", `/api/drafts/${draft.id}/schedule`, { delay: 0 })).status).toBe(404);
  const other = (await webJson<{ draft: { id: string } }>(ME, "POST", "/api/drafts", { to: ["ann@a.example"], text: "x" })).body.draft;
  expect((await webJson(ME, "POST", `/api/drafts/${other.id}/schedule`, { delay: 600 })).status).toBe(400);
});

test("a timer the platform stopped is caught up by the next request; a send that fails stays a draft, saying why", async () => {
  const draft = (await webJson<{ draft: { id: string } }>(ME, "POST", "/api/drafts", { to: ["ann@a.example"], text: "late" })).body.draft;
  db.run("UPDATE drafts SET send_at = ? WHERE id = ?", [Date.now() - 60_000, draft.id]);
  await webJson(ME, "GET", "/api/views");
  await Promise.all(waits);
  expect(sent).toHaveLength(1);

  const empty = (await webJson<{ draft: { id: string } }>(ME, "POST", "/api/drafts", { text: "nobody" })).body.draft;
  await webJson(ME, "POST", `/api/drafts/${empty.id}/schedule`, { delay: 0 });
  await Promise.all(waits);
  expect((await webJson<Schedule>(ME, "GET", `/api/drafts/${empty.id}/schedule`)).body).toEqual({ state: "failed", send_at: null, error: "no recipients" });
  expect((await webJson(ME, "GET", `/api/drafts/${empty.id}`)).status).toBe(200);

  // Someone else's draft is nobody's to schedule.
  await inviteSara();
  expect((await webJson(SARA, "POST", `/api/drafts/${draft.id}/schedule`, { delay: 0 })).status).toBe(404);
});

// ---------- stars, labels and forwarding ----------

test("in the browser a thread is starred, labelled and forwarded, the forward sent after the undo window", async () => {
  await deliver(ME, "Ann <ann@a.example>", "Trail map", "Route attached.");
  await webJson(ME, "POST", "/api/senders/ann%40a.example", { status: "approved" });
  const [t] = (await webJson<Threads>(ME, "GET", "/api/views/imbox")).body.threads;

  expect((await webJson(ME, "POST", `/api/threads/${t.id}/star`, { starred: true })).status).toBe(200);
  expect((await webJson(ME, "POST", "/api/labels", { name: "Travel", color: "#1d76db" })).status).toBe(200);
  expect((await webJson(ME, "POST", `/api/threads/${t.id}/labels`, { add: ["Travel"] })).status).toBe(200);
  // The Imbox shows both; the Starred view and the label's are searches.
  const [inImbox] = (await webJson<{ threads: { starred: boolean; labels: { name: string }[] }[] }>(ME, "GET", "/api/views/imbox")).body.threads;
  expect(inImbox.starred).toBe(true);
  expect(inImbox.labels.map((l) => l.name)).toEqual(["Travel"]);
  expect((await webJson<Threads>(ME, "GET", "/api/threads?starred=1")).body.threads.map((x) => x.id)).toEqual([t.id]);
  expect((await webJson<Threads>(ME, "GET", "/api/threads?label=Travel")).body.threads.map((x) => x.id)).toEqual([t.id]);
  // A page elsewhere can't change them.
  expect((await web(ME, "POST", `/api/threads/${t.id}/star`, { starred: false }, { "x-cloudmail": "" })).status).toBe(403);

  const { messages } = (await webJson<{ messages: { id: string }[] }>(ME, "GET", `/api/threads/${t.id}`)).body;
  const made = await webJson<{ draft: { id: string; subject: string; text: string } }>(ME, "POST", "/api/drafts", {
    forward_message_id: messages[0].id,
    time_zone: "Europe/Copenhagen",
  });
  expect(made.body.draft.subject).toBe("Fwd: Trail map");
  expect(made.body.draft.text).toContain("---------- Forwarded message ---------\nFrom: Ann <ann@a.example>");
  await webJson(ME, "PATCH", `/api/drafts/${made.body.draft.id}`, { to: ["bo@b.example"], text: `See below.${made.body.draft.text}` });
  await webJson(ME, "POST", `/api/drafts/${made.body.draft.id}/schedule`, { delay: 0 });
  await Promise.all(waits);
  expect(sent).toHaveLength(1);
  expect(sent[0]).toMatchObject({ subject: "Fwd: Trail map", to: ["bo@b.example"] });
  expect(String(sent[0].text)).toStartWith("See below.\n\n---------- Forwarded message");
});

test("the page sets no style attribute, which its CSP would refuse", async () => {
  const page = await (await web(ME, "GET", "/app.js")).text();
  expect(page).not.toMatch(/\bstyle:\s*[`"']/);
  expect(page).not.toMatch(/setAttribute\(\s*["']style/);
});

// ---------- live ----------

test("the browser hears of new mail on its user's own socket, opened only from its own page", async () => {
  await inviteSara();
  const open = (email: string, origin: string | null) =>
    web(email, "GET", "/api/watch", undefined, { upgrade: "websocket", ...(origin ? { origin } : {}) });
  expect((await open(ME, "https://evil.example")).status).toBe(403);
  expect((await open(ME, null)).status).toBe(403);
  const mine = await open(ME, `https://${HOST}`);
  expect(mine.status).toBe(101);
  const socket = (mine as Response & { webSocket: FakeSocket }).webSocket;
  expect(ns.sockets("owner").map((a) => a.tags)).toEqual([["machine:web"]]);
  expect(ns.sockets("u_none")).toEqual([]);

  await deliver(SARA, "Bob <bob@b.example>", "For Sara");
  expect(socket.received).toEqual([]);
  await deliver(ME, "Ann <ann@a.example>", "For me");
  expect(socket.received).toEqual([NOTICE]);
  // Signing the owner's machines out leaves the browser's socket; a revoked user loses theirs.
  const saraId = (db.query("SELECT id FROM users WHERE name = 'sara'").get() as { id: string }).id;
  const hers = (await open(SARA, `https://${HOST}`)) as Response & { webSocket: FakeSocket };
  expect(ns.sockets(saraId)).toHaveLength(1);
  await request(env, OWNER_TOKEN, "DELETE", "/api/users/sara");
  expect(hers.webSocket.closed).toBe(4001);
});
