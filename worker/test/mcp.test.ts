import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleApi } from "../src/api";
import { handleEmail } from "../src/ingest";
import { INSTRUCTIONS, TOOLS } from "../src/mcp";
import { createSession } from "../src/signin";
import { browser, call, connect, mcp, ORIGIN, tool } from "./mcpapp";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

// Cloudmail as an MCP server (src/mcp.ts): JSON-RPC over POST on the web client's host, the API's own handlers as tools.

const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const NEWS = "news@example.org";
const ADMIN_ID = "cf-user-admin";
const SAM = "sam@example.net";
const NOTES = "Sign off as Jo. Keep it short.";

let db: Database;
let env: Env;
let sent: Record<string, unknown>[];
let sql: string[];
let delivered = 0;

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  // Straight to the Inbox, and a second address with a Screener.
  addMailbox(db, ME, { name: "Jo", screen: false });
  addMailbox(db, NEWS, { name: "News", screen: true, position: 1 });
  db.run("UPDATE mailboxes SET reply_notes = ? WHERE email = ?", [NOTES, ME]);
  db.run("UPDATE web_signin SET cloudflare_client_id = 'cf-client', admin_cloudflare_id = ?, google_client_id = 'g-client'", [ADMIN_ID]);
  sent = [];
  sql = [];
  const real = d1(db);
  env = {
    // Every statement the Worker prepares, kept, so a test can say what never ran.
    DB: { ...real, prepare: (s: string) => (sql.push(s), real.prepare(s)) },
    BUCKET: r2(),
    API_TOKEN: OWNER_TOKEN,
    WATCHERS: watchers(),
    WEB_HOST: "mail.example.org",
    EMAIL: {
      send: async (m: Record<string, unknown>) => {
        sent.push(m);
        return { messageId: `sent-${sent.length}@example.org` };
      },
    },
  } as unknown as Env;
});

/** A message delivered to `to`; the thread it landed in. */
async function deliver(to: string, subject: string, { from = "Ann Lee <ann@example.net>", body = "hello", extra = "" } = {}): Promise<string> {
  const raw = `From: ${from}\r\nTo: ${to}\r\nCc: Bo <bo@example.net>, ${to}\r\nSubject: ${subject}\r\nDate: Mon, 30 Nov 2026 09:15:00 +0000\r\nMessage-ID: <${crypto.randomUUID()}@x>\r\n${extra}\r\n${body}\r\n`;
  const envelope = from.match(/<(.+)>/)?.[1] ?? from;
  await handleEmail({ from: envelope, to, raw: new Response(raw).body, forward: async () => {} } as unknown as ForwardableEmailMessage, env);
  const { thread_id } = db.query("SELECT thread_id FROM messages ORDER BY rowid DESC LIMIT 1").get() as { thread_id: string };
  db.run("UPDATE threads SET last_at = ? WHERE id = ?", [1_800_000_000_000 + ++delivered * 1000, thread_id]);
  return thread_id;
}

/** sam, invited with their own mailbox: their user id and a machine token. */
async function sam() {
  const made = await request(env, OWNER_TOKEN, "POST", "/api/users", { name: "sam", mailboxes: [SAM] });
  const { code } = ((await made.json()) as { invite: { code: string } }).invite;
  const { token } = (await (await request(env, "", "POST", "/api/connect", { code, machine: "sam's agent" })).json()) as { token: string };
  // Straight to sam's Inbox too.
  db.run("UPDATE mailboxes SET screen = 0 WHERE email = ?", [SAM]);
  return { id: (db.query("SELECT id FROM users WHERE name = 'sam'").get() as { id: string }).id, token };
}

const rpc = (method: string, params?: unknown, id: number | string = 1) => ({ jsonrpc: "2.0", id, method, ...(params === undefined ? {} : { params }) });

// ---------- the protocol ----------

test("JSON-RPC over POST: initialize, notifications, ping, tools/list, and errors as the spec has them", async () => {
  const init = await mcp(env, OWNER_TOKEN, rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "test", version: "1" } }));
  expect(init.status).toBe(200);
  expect(init.headers.get("content-type")).toStartWith("application/json");
  expect(init.headers.get("mcp-session-id")).toBeNull();
  const body = (await init.json()) as { jsonrpc: string; id: number; result: Record<string, unknown> };
  expect(body).toMatchObject({
    jsonrpc: "2.0",
    id: 1,
    result: { protocolVersion: "2025-06-18", capabilities: { tools: { listChanged: false } }, serverInfo: { name: "cloudmail", title: "Cloudmail" } },
  });
  expect(body.result.instructions).toBe(INSTRUCTIONS);
  expect(INSTRUCTIONS).toContain("reply_notes");
  // A version this server doesn't speak: it offers its newest.
  const old = (await (await mcp(env, OWNER_TOKEN, rpc("initialize", { protocolVersion: "1999-01-01" }))).json()) as { result: { protocolVersion: string } };
  expect(old.result.protocolVersion).toBe("2025-11-25");

  // Notifications, and responses to nothing it asked: accepted, with no body.
  for (const m of [{ jsonrpc: "2.0", method: "notifications/initialized" }, { jsonrpc: "2.0", id: 9, result: {} }]) {
    const res = await mcp(env, OWNER_TOKEN, m, { "mcp-protocol-version": "2025-11-25" });
    expect(res.status).toBe(202);
    expect(await res.text()).toBe("");
  }
  expect(await (await mcp(env, OWNER_TOKEN, rpc("ping", undefined, "p-1"))).json()).toEqual({ jsonrpc: "2.0", id: "p-1", result: {} });

  const listed = (await (await mcp(env, OWNER_TOKEN, rpc("tools/list"))).json()) as { result: { tools: Record<string, unknown>[] } };
  expect(listed.result.tools.map((t) => t.name)).toEqual(TOOLS.map((t) => t.name));
  for (const t of listed.result.tools) {
    expect(Object.keys(t).sort()).toEqual(["annotations", "description", "inputSchema", "name", "title"]);
    expect(t.inputSchema).toMatchObject({ type: "object", additionalProperties: false });
  }

  const error = async (body: unknown, status = 200, headers: Record<string, string> = {}) => {
    const res = await mcp(env, OWNER_TOKEN, body, headers);
    expect(res.status).toBe(status);
    return ((await res.json()) as { id: unknown; error: { code: number } }).error.code;
  };
  expect(await error(rpc("resources/list"))).toBe(-32601);
  expect(await error(rpc("tools/call", { name: "delete_thread", arguments: {} }))).toBe(-32602);
  expect(await error(rpc("tools/list", ["not", "an", "object"]))).toBe(-32602);
  expect(await error("{not json", 400)).toBe(-32700);
  expect(await error({ hello: "world" }, 400)).toBe(-32600);
  expect(await error({ jsonrpc: "2.0", id: null, method: "ping" }, 400)).toBe(-32600);
  expect(await error([], 400)).toBe(-32600);
  expect(await error(rpc("ping"), 400, { "mcp-protocol-version": "2024-01-01" })).toBe(-32600);

  // A batch (2025-03-26): an answer for each request, none for its notifications.
  const batch = await mcp(env, OWNER_TOKEN, [rpc("ping", undefined, 1), { jsonrpc: "2.0", method: "notifications/initialized" }, rpc("nope", undefined, 2)]);
  expect(await batch.json()).toEqual([
    { jsonrpc: "2.0", id: 1, result: {} },
    { jsonrpc: "2.0", id: 2, error: { code: -32601, message: "method not found: nope" } },
  ]);

  // No stream to listen to, and no page elsewhere drives it.
  const get = await call(env, "GET", "/mcp", { headers: { authorization: `Bearer ${OWNER_TOKEN}`, accept: "text/event-stream" } });
  expect(get.status).toBe(405);
  expect(get.headers.get("allow")).toBe("POST");
  expect((await mcp(env, OWNER_TOKEN, rpc("ping"), { origin: "https://evil.example" })).status).toBe(403);
  expect((await mcp(env, OWNER_TOKEN, rpc("ping"), { origin: ORIGIN })).status).toBe(200);
});

test("a tool's arguments are checked against its schema, and a mistake is the tool's error, for the agent to fix", async () => {
  const t = await deliver(ME, "Trail map");
  const missing = await tool(env, OWNER_TOKEN, "read_thread", {});
  expect(missing).toMatchObject({ isError: true, text: "thread_id is required" });
  expect((await tool(env, OWNER_TOKEN, "read_thread", { thread_id: t, extra: 1 })).text).toBe("unknown argument extra; this tool takes thread_id");
  expect((await tool(env, OWNER_TOKEN, "list_threads", { folder: "spam" })).text).toStartWith("folder must be one of: inbox, screener");
  expect((await tool(env, OWNER_TOKEN, "list_threads", { limit: 500 })).text).toBe("limit must be from 1 to 200");
  expect((await tool(env, OWNER_TOKEN, "list_threads", { limit: 200 })).isError).toBe(false);
  expect((await tool(env, OWNER_TOKEN, "create_draft", { to: "ann@example.net" })).text).toBe("to must be a list of strings");
  // An ID is an ID: never a path of its own.
  expect((await tool(env, OWNER_TOKEN, "read_thread", { thread_id: "../users" })).text).toBe("../users is not a thread ID");
  // What the API refuses, it says.
  expect(await tool(env, OWNER_TOKEN, "read_thread", { thread_id: "t_nothing" })).toMatchObject({ isError: true, text: "not found" });
});

// ---------- signing in ----------

test("a machine's token, the API_TOKEN or an OAuth access token opens one person's mail; nothing else does", async () => {
  const s = await sam();
  const mine = await deliver(ME, "For the owner");
  const theirs = await deliver(SAM, "For sam");
  const unauthorized = await mcp(env, "cm_not_a_token", rpc("ping"));
  expect(unauthorized.status).toBe(401);
  expect(unauthorized.headers.get("www-authenticate")).toContain('error="invalid_token"');
  expect((await mcp(env, null, rpc("ping"))).status).toBe(401);
  expect((await mcp(env, "mcp_at_forged", rpc("ping"))).status).toBe(401);

  // A machine's token (as `cloudmail connect` gives one): sam's mail.
  expect((await tool(env, s.token, "list_threads", { folder: "inbox" })).data.threads.map((t: { id: string }) => t.id)).toEqual([theirs]);
  // The admin's API_TOKEN: the admin's mail, and no admin powers through MCP.
  expect((await tool(env, OWNER_TOKEN, "list_threads", { folder: "inbox" })).data.threads.map((t: { id: string }) => t.id)).toEqual([mine]);
  // An OAuth access token, from sam's browser saying yes.
  db.run("INSERT INTO web_logins (email, user_id, created_at) VALUES ('sam@gmail.example', ?, 0)", [s.id]);
  const app = await connect(env, await browser(env, s.id, "sam@gmail.example"));
  expect((await tool(env, app.access, "read_thread", { thread_id: theirs })).data.thread.id).toBe(theirs);
  expect(await tool(env, app.access, "read_thread", { thread_id: mine })).toMatchObject({ isError: true, text: "not found" });

  // A browser's session is no way in.
  const cookie = (await createSession(env, "owner", "cloudflare", ADMIN_ID)).split(";")[0];
  expect((await call(env, "POST", "/mcp", { headers: { cookie, "content-type": "application/json" }, body: JSON.stringify(rpc("ping")) })).status).toBe(401);
  // Only on the web client's host.
  expect((await handleApi(new Request("https://cloudmail.test.workers.dev/mcp", { method: "POST", headers: { authorization: `Bearer ${OWNER_TOKEN}` } }), env)).status).toBe(404);
  // Signed out, a machine is out of MCP too.
  await request(env, OWNER_TOKEN, "DELETE", "/api/users/sam");
  expect((await mcp(env, s.token, rpc("ping"))).status).toBe(401);
});

// ---------- the tools ----------

test("threads are listed by folder and label, searched, and read with the mailbox's reply notes", async () => {
  const a = await deliver(ME, "Trail map", { body: "The north trail is open." });
  const b = await deliver(ME, "Receipt 42", { extra: "Reply-To: Billing <billing@example.net>\r\n" });
  const html = await deliver(ME, "Newsletter", { from: "Weekly <weekly@example.net>", extra: "Content-Type: text/html\r\n", body: "<p>Big <b>news</b></p>" });

  const inbox = (await tool(env, OWNER_TOKEN, "list_threads", {})).data;
  expect(inbox.folder).toBe("inbox");
  expect(inbox.threads.map((t: { id: string }) => t.id)).toEqual([html, b, a]);
  expect(inbox.threads[2]).toEqual({
    id: a,
    subject: "Trail map",
    from: "Ann Lee <ann@example.net>",
    date: expect.stringMatching(/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/),
    snippet: "The north trail is open.",
    folder: "inbox",
    mailbox: ME,
    messages: 1,
    unread: true,
  });
  // Pages: next_before when the page is full.
  const first = (await tool(env, OWNER_TOKEN, "list_threads", { folder: "inbox", limit: 2 })).data;
  expect(first.threads).toHaveLength(2);
  const rest = (await tool(env, OWNER_TOKEN, "list_threads", { folder: "inbox", limit: 2, before: first.next_before })).data;
  expect(rest.threads.map((t: { id: string }) => t.id)).toEqual([a]);
  expect(rest.next_before).toBeUndefined();

  // Words and refinements.
  expect((await tool(env, OWNER_TOKEN, "search_mail", { query: "north" })).data.threads.map((t: { id: string }) => t.id)).toEqual([a]);
  expect((await tool(env, OWNER_TOKEN, "search_mail", { from: "weekly", since: "2020-01-01" })).data.threads.map((t: { id: string }) => t.id)).toEqual([html]);
  expect((await tool(env, OWNER_TOKEN, "search_mail", { subject: "receipt", until: "2999-12-31" })).data.threads.map((t: { id: string }) => t.id)).toEqual([b]);
  expect((await tool(env, OWNER_TOKEN, "search_mail", {})).text).toStartWith("give words to look for");
  expect((await tool(env, OWNER_TOKEN, "search_mail", { since: "last week" })).text).toStartWith("since must be a date");

  // Reading: plain text (HTML made text), the reply notes, and still unread.
  const read = (await tool(env, OWNER_TOKEN, "read_thread", { thread_id: html })).data;
  expect(read.reply_notes).toBe(NOTES);
  expect(read.thread).toMatchObject({ id: html, subject: "Newsletter", mailbox: ME, unread: true });
  expect(read.messages[0]).toMatchObject({ from: "Weekly <weekly@example.net>", to: [ME], cc: ["Bo <bo@example.net>", ME], text: "Big news" });
  expect(read.messages[0].html).toBeUndefined();
  expect((await tool(env, OWNER_TOKEN, "list_threads", {})).data.threads[0].unread).toBe(true);

  // Organizing, and the lists that show it.
  expect((await tool(env, OWNER_TOKEN, "mark_read", { thread_id: a })).data).toEqual({ thread_id: a, read: true });
  expect((await tool(env, OWNER_TOKEN, "star_thread", { thread_id: a })).data).toEqual({ thread_id: a, starred: true });
  expect((await tool(env, OWNER_TOKEN, "label_thread", { thread_id: a, add: ["Travel"] })).text).toBe('no label "Travel"; create it first with create_label');
  expect((await tool(env, OWNER_TOKEN, "create_label", { name: "Travel" })).data).toMatchObject({ label: "Travel" });
  expect((await tool(env, OWNER_TOKEN, "label_thread", { thread_id: a, add: ["travel"] })).data).toEqual({ thread_id: a, labels: ["Travel"] });
  expect((await tool(env, OWNER_TOKEN, "list_labels")).data).toEqual({ labels: [{ name: "Travel", threads: 1, unread: 0 }] });
  expect((await tool(env, OWNER_TOKEN, "list_threads", { label: "Travel" })).data).toMatchObject({ label: "Travel", threads: [{ id: a, starred: true, labels: ["Travel"], unread: false }] });
  expect((await tool(env, OWNER_TOKEN, "list_threads", { label: "Nope" })).text).toBe("no such label");
  expect((await tool(env, OWNER_TOKEN, "list_threads", { folder: "starred" })).data.threads.map((t: { id: string }) => t.id)).toEqual([a]);
  expect((await tool(env, OWNER_TOKEN, "set_pile", { thread_id: b, pile: "reply_later" })).data).toEqual({ thread_id: b, pile: "reply_later", on: true });
  expect((await tool(env, OWNER_TOKEN, "list_threads", { folder: "reply_later" })).data.threads.map((t: { id: string }) => t.id)).toEqual([b]);
  expect((await tool(env, OWNER_TOKEN, "move_thread", { thread_id: a, to: "archive" })).data).toEqual({ thread_id: a, folder: "archive" });
  expect((await tool(env, OWNER_TOKEN, "list_threads", { folder: "archive" })).data.threads.map((t: { id: string }) => t.id)).toEqual([a]);
  expect((await tool(env, OWNER_TOKEN, "move_thread", { thread_id: a, to: "inbox" })).data.folder).toBe("inbox");
  expect((await tool(env, OWNER_TOKEN, "mark_read", { thread_id: a, read: false })).data.read).toBe(false);
  expect((await tool(env, OWNER_TOKEN, "label_thread", { thread_id: a, remove: ["Travel"] })).data.labels).toEqual([]);
  expect((await tool(env, OWNER_TOKEN, "list_mailboxes")).data).toEqual({
    mailboxes: [
      { email: ME, name: "Jo", reply_notes: NOTES },
      { email: NEWS, name: "News", reply_notes: "" },
    ],
  });
});

test("the Screener: approve into the inbox or block; a thread there moves only by its sender", async () => {
  const waiting = await deliver(NEWS, "Issue 1", { from: "Paper <paper@example.net>" });
  const pest = await deliver(NEWS, "Buy now", { from: "Pest <pest@example.net>" });
  const screener = (await tool(env, OWNER_TOKEN, "list_threads", { folder: "screener" })).data;
  expect(screener.threads.map((t: { id: string; from: string }) => [t.id, t.from])).toEqual([
    [pest, "Pest <pest@example.net>"],
    [waiting, "Paper <paper@example.net>"],
  ]);
  expect((await tool(env, OWNER_TOKEN, "move_thread", { thread_id: waiting, to: "archive" })).text).toBe(
    "this thread is in screener; approve or block its sender instead (screen_sender)",
  );
  expect((await tool(env, OWNER_TOKEN, "screen_sender", { email: "paper@example.net", decision: "approve" })).data).toEqual({
    email: "paper@example.net",
    decision: "approved",
    moved: 1,
  });
  expect((await tool(env, OWNER_TOKEN, "list_threads", { folder: "inbox" })).data.threads.map((t: { id: string }) => t.id)).toContain(waiting);
  // No place per sender any more: the Feed and the Paper Trail are gone.
  expect((await tool(env, OWNER_TOKEN, "screen_sender", { email: "paper@example.net", decision: "approve", category: "feed" })).text).toStartWith("unknown argument category");
  expect((await tool(env, OWNER_TOKEN, "screen_sender", { email: "Pest@Example.net", decision: "block" })).data).toEqual({ email: "pest@example.net", decision: "blocked", moved: 1 });
  expect((await tool(env, OWNER_TOKEN, "list_threads", { folder: "screener" })).data.threads).toEqual([]);
  // Blocked is kept, not deleted: approving brings it back.
  expect(db.query("SELECT folder FROM threads WHERE id = ?").get(pest)).toEqual({ folder: "blocked" });
  expect((await tool(env, OWNER_TOKEN, "screen_sender", { email: "pest@example.net", decision: "approve" })).data.moved).toBe(1);
  expect(db.query("SELECT folder FROM threads WHERE id = ?").get(pest)).toEqual({ folder: "inbox" });
});

test("drafts: a reply addressed, quoted and threaded from the thread's mailbox; a forward; changed, listed, sent and discarded", async () => {
  const t = await deliver(ME, "Lunch?", { extra: "Reply-To: Ann <ann.lee@example.net>\r\n", body: "Thursday at noon?\n\nAnn" });
  const reply = await tool(env, OWNER_TOKEN, "draft_reply", { thread_id: t, text: "Thursday works.\n\nJo", reply_all: true });
  expect(reply.isError).toBe(false);
  const d = reply.data.draft;
  expect(reply.data.reply_notes).toBe(NOTES);
  expect(d).toMatchObject({ from: ME, to: ["Ann <ann.lee@example.net>"], cc: ["Bo <bo@example.net>"], subject: "Re: Lunch?", thread_id: t });
  expect(d.text).toStartWith("Thursday works.\n\nJo\n\nOn Mon, Nov 30, 2026 at 9:15 AM UTC, Ann Lee wrote:\n> Thursday at noon?\n>\n> Ann\n");
  expect(d.reply_to_message_id).toMatch(/^m_/);
  // A second reply draft for the same thread: change the first instead.
  expect((await tool(env, OWNER_TOKEN, "draft_reply", { thread_id: t, text: "Again" })).text).toBe(
    `this thread has a reply in Drafts already (${d.id}): change it with update_draft, or discard it first`,
  );
  expect((await tool(env, OWNER_TOKEN, "list_threads", {})).data.threads[0].draft).toBe(true);

  const changed = (await tool(env, OWNER_TOKEN, "update_draft", { draft_id: d.id, text: "Thursday works!", cc: [] })).data.draft;
  expect(changed).toMatchObject({ id: d.id, text: "Thursday works!", subject: "Re: Lunch?" });
  expect(changed.cc).toBeUndefined();
  expect((await tool(env, OWNER_TOKEN, "update_draft", { draft_id: d.id })).text).toStartWith("give something to change");
  expect((await tool(env, OWNER_TOKEN, "read_draft", { draft_id: d.id })).data.draft.text).toBe("Thursday works!");

  const fresh = (await tool(env, OWNER_TOKEN, "create_draft", { to: ["Cy <cy@example.net>"], subject: "Hello", text: "Hi Cy", from: NEWS })).data.draft;
  expect(fresh).toMatchObject({ from: NEWS, to: ["Cy <cy@example.net>"], subject: "Hello", text: "Hi Cy" });
  expect((await tool(env, OWNER_TOKEN, "create_draft", { from: "someone@else.example" })).text).toBe("from must be one of your mailboxes");
  const fwd = (await tool(env, OWNER_TOKEN, "draft_forward", { thread_id: t, to: ["dee@example.net"], text: "FYI", time_zone: "Europe/Copenhagen" })).data;
  expect(fwd.forwarded).toEqual({ messages: 1, attachments: 0 });
  expect(fwd.draft).toMatchObject({ to: ["dee@example.net"], subject: "Fwd: Lunch?" });
  expect(fwd.draft.text).toStartWith("FYI\n\n---------- Forwarded message ---------\nFrom: Ann Lee <ann@example.net>\nDate: Mon, Nov 30, 2026 at 10:15 AM\n");
  expect((await tool(env, OWNER_TOKEN, "draft_forward", { to: ["dee@example.net"] })).text).toStartWith("give thread_id");

  const listed = (await tool(env, OWNER_TOKEN, "list_drafts")).data.drafts;
  expect(listed.map((x: { id: string }) => x.id).sort()).toEqual([d.id, fresh.id, fwd.draft.id].sort());
  expect((await tool(env, OWNER_TOKEN, "list_threads", { folder: "drafts" })).data.drafts).toHaveLength(3);
  expect((await tool(env, OWNER_TOKEN, "discard_draft", { draft_id: fwd.draft.id })).data).toEqual({ discarded: fwd.draft.id });
  expect((await tool(env, OWNER_TOKEN, "read_draft", { draft_id: fwd.draft.id })).text).toBe("draft not found");

  // Sent: threaded under the message it answers, and the draft is gone.
  const out = (await tool(env, OWNER_TOKEN, "send_draft", { draft_id: d.id })).data;
  expect(out).toMatchObject({ sent: true, thread_id: t, message_id: expect.stringMatching(/^m_/) });
  expect(sent).toHaveLength(1);
  expect(sent[0]).toMatchObject({ subject: "Re: Lunch?", text: "Thursday works!", from: { email: ME, name: "Jo" } });
  expect((sent[0].headers as Record<string, string>)["In-Reply-To"]).toMatch(/@x>$/);
  expect((await tool(env, OWNER_TOKEN, "list_drafts")).data.drafts.map((x: { id: string }) => x.id)).toEqual([fresh.id]);
  expect((await tool(env, OWNER_TOKEN, "list_threads", { folder: "sent" })).data.threads.map((x: { id: string }) => x.id)).toEqual([t]);

  const direct = (await tool(env, OWNER_TOKEN, "send_message", { to: ["eve@example.net"], subject: "Hi", text: "Hello Eve" })).data;
  expect(direct).toMatchObject({ sent: true, thread_id: expect.stringMatching(/^t_/) });
  expect(sent[1]).toMatchObject({ to: ["eve@example.net"], subject: "Hi", text: "Hello Eve" });
  expect((await tool(env, OWNER_TOKEN, "send_message", { to: ["eve@example.net"], subject: "Hi" })).text).toBe("text is required");
});

test("each person reads, organizes, drafts and sends only within their own mail", async () => {
  const s = await sam();
  const mine = await deliver(ME, "Owner's");
  const theirs = await deliver(SAM, "Sam's");
  const myDraft = (await tool(env, OWNER_TOKEN, "create_draft", { to: ["x@example.net"], subject: "Mine", text: "…" })).data.draft.id;

  for (const [name, args] of [
    ["read_thread", { thread_id: mine }],
    ["mark_read", { thread_id: mine }],
    ["move_thread", { thread_id: mine, to: "archive" }],
    ["star_thread", { thread_id: mine }],
    ["set_pile", { thread_id: mine, pile: "set_aside" }],
    ["draft_reply", { thread_id: mine, text: "hi" }],
    ["draft_forward", { thread_id: mine, to: ["x@example.net"] }],
    ["read_draft", { draft_id: myDraft }],
    ["update_draft", { draft_id: myDraft, text: "taken" }],
    ["discard_draft", { draft_id: myDraft }],
    ["send_draft", { draft_id: myDraft }],
  ] as [string, Record<string, unknown>][]) {
    const r = await tool(env, s.token, name, args);
    expect(r.isError).toBe(true);
    expect(r.text).toMatch(/not found/);
  }
  expect((await tool(env, s.token, "create_draft", { from: ME, to: ["x@example.net"] })).text).toBe("from must be one of your mailboxes");
  expect((await tool(env, s.token, "send_message", { from: ME, to: ["x@example.net"], subject: "s", text: "t" })).text).toBe("from must be one of your mailboxes");
  expect((await tool(env, s.token, "search_mail", { query: "Owner" })).data.threads).toEqual([]);
  expect((await tool(env, s.token, "list_threads", {})).data.threads.map((t: { id: string }) => t.id)).toEqual([theirs]);
  expect((await tool(env, s.token, "list_drafts")).data.drafts).toEqual([]);
  expect((await tool(env, s.token, "list_mailboxes")).data.mailboxes.map((m: { email: string }) => m.email)).toEqual([SAM]);
  // The owner's mail is as it was.
  expect(db.query("SELECT folder, unread, starred, set_aside FROM threads WHERE id = ?").get(mine)).toEqual({ folder: "inbox", unread: 1, starred: 0, set_aside: 0 });
  expect((await tool(env, OWNER_TOKEN, "read_draft", { draft_id: myDraft })).data.draft.text).toBe("…");
  expect(sent).toHaveLength(0);
});

test("a send over the person's limit says so, and nothing goes out; the draft stays", async () => {
  await request(env, OWNER_TOKEN, "PATCH", "/api/settings", { send_per_hour: 1 });
  expect((await tool(env, OWNER_TOKEN, "send_message", { to: ["ann@example.net"], subject: "One", text: "1" })).isError).toBe(false);
  const over = await tool(env, OWNER_TOKEN, "send_message", { to: ["ann@example.net"], subject: "Two", text: "2" });
  expect(over.isError).toBe(true);
  expect(over.text).toMatch(/^sending limit reached: you have sent 1 message in the last hour, and your limit is 1; you can send again in \d+ minutes?\. Nothing was sent: tell the person, and don't try again before then\.$/);
  const d = (await tool(env, OWNER_TOKEN, "create_draft", { to: ["ann@example.net"], subject: "Three", text: "3" })).data.draft.id;
  expect((await tool(env, OWNER_TOKEN, "send_draft", { draft_id: d })).text).toStartWith("sending limit reached");
  expect((await tool(env, OWNER_TOKEN, "read_draft", { draft_id: d })).data.draft.subject).toBe("Three");
  expect(sent).toHaveLength(1);
});

test("nothing deletes mail: every tool, run on a mailbox, leaves its threads, messages and files where they were", async () => {
  const a = await deliver(ME, "Keep me", { extra: 'Content-Type: multipart/mixed; boundary="b"\r\n', body: '--b\r\nContent-Type: text/plain\r\n\r\nSee file\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename="plan.pdf"\r\n\r\n%PDF\r\n--b--' });
  const b = await deliver(NEWS, "Screen me", { from: "New <new@example.net>" });
  const count = () => db.query("SELECT (SELECT COUNT(*) FROM threads) AS threads, (SELECT COUNT(*) FROM messages) AS messages, (SELECT COUNT(*) FROM attachments) AS files").get();
  const before = count();
  expect(before).toEqual({ threads: 2, messages: 2, files: 1 });
  const objects = new Set((env.BUCKET as unknown as ReturnType<typeof r2>).objects.keys());
  sql.length = 0;

  const read = (await tool(env, OWNER_TOKEN, "read_thread", { thread_id: a })).data;
  const message = read.messages[0];
  expect(message.attachments).toEqual([{ id: expect.stringMatching(/^a_/), filename: "plan.pdf", mime_type: "application/pdf", size: expect.any(Number) }]);
  const calls: [string, Record<string, unknown>][] = [
    ["list_threads", {}],
    ["search_mail", { query: "keep" }],
    ["mark_read", { thread_id: a }],
    ["move_thread", { thread_id: a, to: "archive" }],
    ["move_thread", { thread_id: a, to: "inbox" }],
    ["star_thread", { thread_id: a, starred: false }],
    ["set_pile", { thread_id: a, pile: "set_aside", on: false }],
    ["create_label", { name: "Work" }],
    ["label_thread", { thread_id: a, add: ["Work"], remove: ["Work"] }],
    ["list_labels", {}],
    ["screen_sender", { email: "new@example.net", decision: "block" }],
    ["screen_sender", { email: "new@example.net", decision: "approve" }],
    ["list_mailboxes", {}],
    ["draft_reply", { thread_id: a, text: "ok" }],
    ["draft_forward", { message_id: message.id, to: ["x@example.net"] }],
    ["create_draft", { subject: "x" }],
    ["list_drafts", {}],
  ];
  for (const [name, args] of calls) expect((await tool(env, OWNER_TOKEN, name, args)).isError).toBe(false);
  const drafts = (await tool(env, OWNER_TOKEN, "list_drafts")).data.drafts as { id: string }[];
  await tool(env, OWNER_TOKEN, "read_draft", { draft_id: drafts[0].id });
  await tool(env, OWNER_TOKEN, "update_draft", { draft_id: drafts[0].id, text: "y" });
  for (const d of drafts) expect((await tool(env, OWNER_TOKEN, "discard_draft", { draft_id: d.id })).isError).toBe(false);
  // Every tool was run (sending adds mail; it deletes none either, and has its own test).
  expect(new Set([...calls.map(([n]) => n), "read_thread", "read_draft", "update_draft", "discard_draft", "send_draft", "send_message"])).toEqual(new Set(TOOLS.map((t) => t.name)));

  expect(count()).toEqual(before);
  for (const key of objects) expect((env.BUCKET as unknown as ReturnType<typeof r2>).objects.has(key)).toBe(true);
  expect(db.query("SELECT folder FROM threads WHERE id = ?").get(b)).toEqual({ folder: "inbox" });
  // Not one statement that deletes mail ran: only drafts and labels on threads went.
  const deletes = sql.filter((s) => /\bDELETE\s+FROM\b/i.test(s)).map((s) => s.match(/DELETE\s+FROM\s+(\w+)/i)?.[1]);
  expect(new Set(deletes)).toEqual(new Set(["thread_labels", "draft_attachments", "drafts"]));
  // And no tool is one: not a delete in the list, and the one destructive tool discards a draft.
  expect(TOOLS.filter((t) => /delete|trash|purge|remove_thread/i.test(t.name))).toEqual([]);
  expect(TOOLS.filter((t) => t.annotations.destructiveHint).map((t) => t.name)).toEqual(["discard_draft"]);
  expect(TOOLS.filter((t) => t.annotations.readOnlyHint).map((t) => t.name)).toEqual(["list_threads", "search_mail", "read_thread", "list_labels", "list_drafts", "read_draft", "list_mailboxes"]);
});

test("MCP does not truncate long threads or drafts, paginates drafts, checks reply drafts past 200, and applies >20 labels", async () => {
  const longBody = `${"a".repeat(25_000)}TAIL-MARKER`;
  const t = await deliver(ME, "Long message", { body: longBody });
  const read = await tool(env, OWNER_TOKEN, "read_thread", { thread_id: t });
  expect(read.isError).toBe(false);
  expect(read.data.messages[0].text).toContain("TAIL-MARKER");
  expect(read.data.messages[0].text.length).toBeGreaterThan(25_000);

  const made = await tool(env, OWNER_TOKEN, "create_draft", { to: ["ann@example.net"], subject: "Long draft", text: longBody });
  expect(made.isError).toBe(false);
  expect(made.data.draft.text).toBe(longBody);
  const shown = await tool(env, OWNER_TOKEN, "read_draft", { draft_id: made.data.draft.id });
  expect(shown.isError).toBe(false);
  expect(shown.data.draft.text).toBe(longBody);

  // Over 20 labels in a single label_thread call.
  const names: string[] = [];
  for (let i = 1; i <= 25; i++) {
    const name = `Tag ${String(i).padStart(2, "0")}`;
    names.push(name);
    expect((await tool(env, OWNER_TOKEN, "create_label", { name })).isError).toBe(false);
  }
  const applied = await tool(env, OWNER_TOKEN, "label_thread", { thread_id: t, add: names });
  expect(applied.isError).toBe(false);
  expect(applied.data.labels).toHaveLength(25);
  const removed = await tool(env, OWNER_TOKEN, "label_thread", { thread_id: t, remove: names });
  expect(removed.isError).toBe(false);
  expect(removed.data.labels).toEqual([]);

  // Old waiting reply draft behind >200 newer drafts is still detected by draft_reply, and list_threads(folder="drafts") paginates.
  const reply = await tool(env, OWNER_TOKEN, "draft_reply", { thread_id: t, text: "First reply" });
  expect(reply.isError).toBe(false);
  db.run("UPDATE drafts SET updated_at = 500 WHERE id = ?", [reply.data.draft.id]);
  db.run("UPDATE drafts SET updated_at = 600 WHERE id = ?", [made.data.draft.id]);
  const insert = db.prepare(
    `INSERT INTO drafts (id, user_id, from_address, to_json, cc_json, bcc_json, subject, text_body, reply_to_message_id, created_at, updated_at)
     VALUES (?, 'owner', '', '[]', '[]', '[]', ?, 'body', NULL, ?, ?)`,
  );
  for (let i = 1; i <= 205; i++) insert.run(`d_more_${i}`, `Draft ${i}`, 1000 + i * 10, 1000 + i * 10);

  const dup = await tool(env, OWNER_TOKEN, "draft_reply", { thread_id: t, text: "Duplicate" });
  expect(dup.isError).toBe(true);
  expect(dup.text).toContain(reply.data.draft.id);

  // Page through folder="drafts" using next_before.
  const page1 = (await tool(env, OWNER_TOKEN, "list_threads", { folder: "drafts", limit: 2 })).data;
  expect(page1.drafts.map((d: { id: string }) => d.id)).toEqual(["d_more_205", "d_more_204"]);
  expect(page1.next_before).toBe(1000 + 204 * 10);
  const page2 = (await tool(env, OWNER_TOKEN, "list_threads", { folder: "drafts", limit: 2, before: page1.next_before })).data;
  expect(page2.drafts.map((d: { id: string }) => d.id)).toEqual(["d_more_203", "d_more_202"]);
  expect(page2.next_before).toBe(1000 + 202 * 10);
  // Last page has no next_before.
  const tail = (await tool(env, OWNER_TOKEN, "list_threads", { folder: "drafts", limit: 5, before: 700 })).data;
  expect(tail.drafts.map((d: { id: string }) => d.id)).toEqual([made.data.draft.id, reply.data.draft.id]);
  expect(tail.next_before).toBeUndefined();
});
