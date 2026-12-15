import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { forwardDate } from "../src/forward";
import { handleEmail } from "../src/ingest";
import { NOTICE } from "../src/watchers";
import type { FakeSocket } from "./runtime";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

let db: Database;
let env: Env;
let bucket: ReturnType<typeof r2>;
let ns: ReturnType<typeof watchers>;
let sent: Record<string, unknown>[];
let delivered = 0;

const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const SARA = "sara@saraadolfsen.com";

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  // Straight to the Inbox: no Screener in the way.
  addMailbox(db, ME, { name: "Me", screen: false });
  ns = watchers();
  bucket = r2();
  sent = [];
  env = {
    DB: d1(db),
    BUCKET: bucket,
    WATCHERS: ns,
    API_TOKEN: OWNER_TOKEN,
    EMAIL: {
      send: async (m: Record<string, unknown>) => {
        sent.push(m);
        return { messageId: `sent-${sent.length}@example.org` };
      },
    },
  } as unknown as Env;
});

async function api<T = Record<string, unknown>>(method: string, path: string, body?: unknown, token = OWNER_TOKEN) {
  const res = await request(env, token, method, path, body);
  return { status: res.status, body: (await res.json()) as T };
}

/** A mail delivered to `to`; the thread it landed in. */
async function deliver(to: string, subject: string, extra = "", body = "hello", from = "Ann Lee <ann@example.net>"): Promise<string> {
  const raw = `From: ${from}\r\nTo: ${to}\r\nSubject: ${subject}\r\nDate: Mon, 30 Nov 2026 09:15:00 +0000\r\nMessage-ID: <${crypto.randomUUID()}@x>\r\n${extra}\r\n${body}\r\n`;
  await handleEmail({ from: "ann@example.net", to, raw: new Response(raw).body, forward: async () => {} } as unknown as ForwardableEmailMessage, env);
  const { thread_id } = db.query("SELECT thread_id FROM messages ORDER BY rowid DESC LIMIT 1").get() as { thread_id: string };
  // One after another, a millisecond apart or not: the newest first.
  db.run("UPDATE threads SET last_at = ? WHERE id = ?", [1_800_000_000_000 + ++delivered * 1000, thread_id]);
  return thread_id;
}

async function inviteSara(): Promise<string> {
  const created = await api<{ invite: { code: string } }>("POST", "/api/users", { name: "sara", mailboxes: [SARA] });
  return (await api<{ token: string }>("POST", "/api/connect", { code: created.body.invite.code }, "")).body.token;
}

async function watch(token = OWNER_TOKEN): Promise<FakeSocket> {
  const res = await request(env, token, "GET", "/api/watch", undefined, { upgrade: "websocket" });
  return (res as Response & { webSocket: FakeSocket }).webSocket;
}

interface Thread {
  id: string;
  starred: boolean;
  labels: { id: string; name: string; color: string }[];
}

test("a thread is starred and unstarred, found by starred=1, and the watchers hear of it", async () => {
  const a = await deliver(ME, "Trail map");
  const b = await deliver(ME, "Receipt");
  const socket = await watch();

  expect((await api("POST", `/api/threads/${a}/star`, { starred: true })).body).toEqual({ ok: true, starred: true });
  expect(socket.received).toEqual([NOTICE]);
  const listed = await api<{ threads: Thread[] }>("GET", "/api/threads?folder=inbox");
  expect(listed.body.threads.map((t) => [t.id, t.starred])).toEqual([
    [b, false],
    [a, true],
  ]);
  const starred = await api<{ threads: Thread[]; refinements: string[] }>("GET", "/api/threads?starred=1");
  expect(starred.body.threads.map((t) => t.id)).toEqual([a]);
  expect(starred.body.refinements).toEqual(["starred"]);
  expect((await api<{ thread: Thread }>("GET", `/api/threads/${a}`)).body.thread.starred).toBe(true);
  // The web's piles carry it too.
  expect((await api<{ threads: Thread[] }>("GET", "/api/views/inbox")).body.threads.find((t) => t.id === a)?.starred).toBe(true);

  await api("POST", `/api/threads/${a}/star`, { starred: false });
  expect((await api<{ threads: Thread[] }>("GET", "/api/threads?starred=1")).body.threads).toEqual([]);
  expect((await api("POST", `/api/threads/${a}/star`, { starred: "yes" })).status).toBe(400);
  expect((await api("POST", "/api/threads/t_nope/star", { starred: true })).status).toBe(404);
  expect((await api("GET", "/api/threads?starred=2")).status).toBe(400);
});

test("labels are made, coloured, renamed, put on threads, searched by and deleted", async () => {
  const a = await deliver(ME, "Trail map");
  const b = await deliver(ME, "Receipt");
  const socket = await watch();

  const work = await api<{ label: { id: string; name: string; color: string } }>("POST", "/api/labels", { name: "  Work  ", color: "#1D76DB" });
  expect(work.status).toBe(200);
  expect(work.body.label).toMatchObject({ name: "Work", color: "#1d76db" });
  expect(work.body.label.id).toMatch(/^l_/);
  const trips = (await api<{ label: { id: string; color: string } }>("POST", "/api/labels", { name: "Trips" })).body.label;
  expect(trips.color).toMatch(/^#[0-9a-f]{6}$/);
  expect((await api("POST", "/api/labels", { name: "work" })).status).toBe(409);
  expect((await api("POST", "/api/labels", { name: "" })).status).toBe(400);
  expect((await api("POST", "/api/labels", { name: "X", color: "red" })).status).toBe(400);

  // Several on a thread, by ID or by name (any case).
  const put = await api<{ labels: { name: string }[] }>("POST", `/api/threads/${a}/labels`, { add: [work.body.label.id, "trips"] });
  expect(put.body.labels.map((l) => l.name)).toEqual(["Trips", "Work"]);
  await api("POST", `/api/threads/${b}/labels`, { add: ["Work"] });
  expect((await api("POST", `/api/threads/${b}/labels`, { add: ["Nope"] })).status).toBe(404);

  const listed = await api<{ threads: Thread[] }>("GET", "/api/threads?folder=inbox");
  expect(Object.fromEntries(listed.body.threads.map((t) => [t.id, t.labels.map((l) => l.name)]))).toEqual({ [a]: ["Trips", "Work"], [b]: ["Work"] });
  expect((await api<{ threads: Thread[] }>("GET", "/api/threads?label=trips")).body.threads.map((t) => t.id)).toEqual([a]);
  expect((await api<{ threads: Thread[] }>(`GET`, `/api/threads?label=${work.body.label.id}`)).body.threads.map((t) => t.id)).toEqual([b, a]);
  // With words, and with a star.
  await api("POST", `/api/threads/${b}/star`, { starred: true });
  expect((await api<{ threads: Thread[] }>("GET", "/api/threads?label=work&starred=1")).body.threads.map((t) => t.id)).toEqual([b]);
  expect((await api<{ threads: Thread[] }>("GET", "/api/threads?label=work&q=receipt")).body.threads.map((t) => t.id)).toEqual([b]);

  const counts = await api<{ labels: { name: string; threads: number; unread: number }[] }>("GET", "/api/labels");
  expect(counts.body.labels.map((l) => [l.name, l.threads, l.unread])).toEqual([
    ["Trips", 1, 1],
    ["Work", 2, 2],
  ]);

  // Renamed and recoloured; a name taken by another label is refused.
  const renamed = await api<{ label: { name: string; color: string } }>("PATCH", `/api/labels/${work.body.label.id}`, { name: "Jobs", color: "#0e8a16" });
  expect(renamed.body.label).toMatchObject({ name: "Jobs", color: "#0e8a16" });
  expect((await api("PATCH", "/api/labels/Jobs", { name: "TRIPS" })).status).toBe(409);
  expect((await api("PATCH", "/api/labels/Jobs", { name: "jobs" })).status).toBe(200);

  await api("POST", `/api/threads/${a}/labels`, { remove: ["Trips"] });
  expect((await api<{ threads: Thread[] }>("GET", "/api/threads?label=Trips")).body.threads).toEqual([]);

  // Deleting a label leaves its threads where they were.
  expect((await api("DELETE", "/api/labels/jobs")).status).toBe(200);
  expect((await api<{ labels: unknown[] }>("GET", "/api/labels")).body.labels).toHaveLength(1);
  expect((await api<{ threads: Thread[] }>("GET", "/api/threads?folder=inbox")).body.threads.map((t) => t.labels)).toEqual([[], []]);
  expect(db.query("SELECT COUNT(*) AS n FROM thread_labels").get()).toEqual({ n: 0 });
  expect((await api("DELETE", "/api/labels/jobs")).status).toBe(404);

  // Every change was told.
  expect(socket.received.length).toBeGreaterThanOrEqual(8);
  expect(new Set(socket.received)).toEqual(new Set([NOTICE]));
});

test("a deleted thread takes its labels with it", async () => {
  const a = await deliver(ME, "Trail map");
  await api("POST", "/api/labels", { name: "Trips" });
  await api("POST", `/api/threads/${a}/labels`, { add: ["Trips"] });
  await api("DELETE", `/api/threads/${a}`);
  expect(db.query("SELECT COUNT(*) AS n FROM thread_labels").get()).toEqual({ n: 0 });
  expect((await api<{ labels: { threads: number }[] }>("GET", "/api/labels")).body.labels[0].threads).toBe(0);
});

test("stars and labels are each user's own", async () => {
  const sara = await inviteSara();
  const mine = await deliver(ME, "Mine");
  const hers = await deliver(SARA, "Hers");
  const label = (await api<{ label: { id: string } }>("POST", "/api/labels", { name: "Work" })).body.label;

  expect((await api("POST", `/api/threads/${mine}/star`, { starred: true }, sara)).status).toBe(404);
  expect((await api("POST", `/api/threads/${mine}/labels`, { add: [] }, sara)).status).toBe(404);
  // Her own label of the same name is another label; mine she can't see, use, rename or delete.
  expect((await api<{ labels: unknown[] }>("GET", "/api/labels", undefined, sara)).body.labels).toEqual([]);
  expect((await api("POST", `/api/threads/${hers}/labels`, { add: [label.id] }, sara)).status).toBe(404);
  expect((await api("PATCH", `/api/labels/${label.id}`, { name: "Mine" }, sara)).status).toBe(404);
  expect((await api("DELETE", `/api/labels/${label.id}`, undefined, sara)).status).toBe(404);
  expect((await api("POST", "/api/labels", { name: "Work" }, sara)).status).toBe(200);
  await api("POST", `/api/threads/${hers}/labels`, { add: ["Work"] }, sara);
  await api("POST", `/api/threads/${hers}/star`, { starred: true }, sara);
  expect((await api<{ threads: Thread[] }>("GET", "/api/threads?label=Work")).body.threads).toEqual([]);
  expect((await api<{ threads: Thread[] }>("GET", "/api/threads?starred=1")).body.threads).toEqual([]);
  expect((await api<{ threads: Thread[] }>("GET", "/api/threads?label=Work", undefined, sara)).body.threads.map((t) => t.id)).toEqual([hers]);

  // Purging her takes her labels.
  await api("DELETE", "/api/users/sara?purge=1");
  expect(db.query("SELECT COUNT(*) AS n FROM labels").get()).toEqual({ n: 1 });
  expect(db.query("SELECT COUNT(*) AS n FROM thread_labels").get()).toEqual({ n: 0 });
});

interface Draft {
  id: string;
  subject: string;
  text: string;
  to: { email: string }[];
  reply_to_message_id: string | null;
  attachments: { id: string; filename: string; size: number }[];
}

const MULTIPART = (text: string) => [
  'MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary="b"\r\n',
  `--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n${text}\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename="map.pdf"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--`,
];

test("a message is forwarded as a draft that quotes it as Gmail does, with its files, and is sent like any draft", async () => {
  const [headers, body] = MULTIPART("Here is the route.");
  const thread = await deliver(ME, "Trail map", `Cc: Bo <bo@example.net>\r\n${headers}`, body);
  const message = (db.query("SELECT id FROM messages WHERE thread_id = ?").get(thread) as { id: string }).id;

  const made = await api<{ draft: Draft; forwarded: { messages: number; attachments: number } }>("POST", "/api/drafts", {
    forward_message_id: message,
    to: ["Cy <cy@example.com>"],
    text: "See below.",
    time_zone: "America/New_York",
  });
  expect(made.status).toBe(200);
  expect(made.body.forwarded).toEqual({ messages: 1, attachments: 1 });
  const d = made.body.draft;
  expect(d.subject).toBe("Fwd: Trail map");
  expect(d.reply_to_message_id).toBeNull();
  expect(d.text).toBe(
    [
      "See below.",
      "",
      "---------- Forwarded message ---------",
      "From: Ann Lee <ann@example.net>",
      "Date: Mon, Nov 30, 2026 at 4:15 AM",
      "Subject: Trail map",
      "To: <me@example.org>",
      "Cc: Bo <bo@example.net>",
      "",
      "Here is the route.",
      "",
    ].join("\n"),
  );
  expect(d.attachments.map((a) => [a.filename, a.size])).toEqual([["map.pdf", 9]]);

  // Sent by the draft's own path, from my address, with the file.
  const res = await api<{ thread_id: string }>("POST", `/api/drafts/${d.id}/send`);
  expect(res.status).toBe(200);
  expect(sent).toHaveLength(1);
  expect(sent[0]).toMatchObject({ from: { email: ME, name: "Me" }, subject: "Fwd: Trail map" });
  const files = sent[0].attachments as { filename: string; content: Uint8Array }[];
  expect(files.map((f) => [f.filename, new TextDecoder().decode(f.content)])).toEqual([["map.pdf", "%PDF-1.4\n"]]);
  // A forward is a conversation of its own, not a reply in the old one.
  expect(res.body.thread_id).not.toBe(thread);
});

test("a whole thread is forwarded, oldest first; a forward is checked like any draft", async () => {
  const thread = await deliver(ME, "Plans", "", "First.");
  const first = db.query("SELECT message_id FROM messages WHERE thread_id = ?").get(thread) as { message_id: string };
  await deliver(ME, "Re: Plans", `In-Reply-To: ${first.message_id}\r\n`, "Second.");
  expect((db.query("SELECT message_count FROM threads WHERE id = ?").get(thread) as { message_count: number }).message_count).toBe(2);

  const made = await api<{ draft: Draft; forwarded: { messages: number } }>("POST", "/api/drafts", { forward_thread_id: thread });
  expect(made.body.forwarded.messages).toBe(2);
  expect(made.body.draft.subject).toBe("Fwd: Re: Plans");
  // Room above the quote for what is written; without a zone, the time is UTC and says so.
  expect(made.body.draft.text.startsWith("\n\n---------- Forwarded message ---------\n")).toBe(true);
  expect(made.body.draft.text).toContain("Date: Mon, Nov 30, 2026 at 9:15 AM UTC");
  expect(made.body.draft.text.indexOf("First.")).toBeLessThan(made.body.draft.text.indexOf("Second."));
  expect(made.body.draft.text.match(/Forwarded message/g)).toHaveLength(2);

  // A subject given wins; "Fwd:" is not doubled.
  const again = await api<{ draft: Draft }>("POST", "/api/drafts", { forward_thread_id: thread, subject: "Fwd: our plans" });
  expect(again.body.draft.subject).toBe("Fwd: our plans");

  expect((await api("POST", "/api/drafts", { forward_thread_id: thread, forward_message_id: "m_x" })).status).toBe(400);
  expect((await api("POST", "/api/drafts", { forward_thread_id: "t_nope" })).status).toBe(404);
  expect((await api("POST", "/api/drafts", { forward_thread_id: thread, time_zone: "Mars/Olympus" })).status).toBe(400);
  const message = (db.query("SELECT id FROM messages WHERE thread_id = ? LIMIT 1").get(thread) as { id: string }).id;
  expect((await api("POST", "/api/drafts", { forward_thread_id: thread, reply_to_message_id: message })).status).toBe(400);

  // Someone else's mail can't be forwarded.
  const sara = await inviteSara();
  expect((await api("POST", "/api/drafts", { forward_thread_id: thread }, sara)).status).toBe(404);
  expect((await api("POST", "/api/drafts", { forward_message_id: message }, sara)).status).toBe(404);
});

test("labels allow descriptive names over 60 characters and more than 500 labels", async () => {
  const longName = "Clients/Acme Corporation/2026 Infrastructure Migration Project";
  expect(longName.length).toBeGreaterThan(60);
  const made = await api<{ label: { id: string; name: string } }>("POST", "/api/labels", { name: longName });
  expect(made.status).toBe(200);
  expect(made.body.label.name).toBe(longName);
  const renamed = await api<{ label: { name: string } }>("PATCH", `/api/labels/${made.body.label.id}`, { name: `${longName}/Phase 2` });
  expect(renamed.status).toBe(200);
  expect(renamed.body.label.name).toBe(`${longName}/Phase 2`);

  const insert = db.prepare("INSERT INTO labels (id, user_id, name, color, created_at) VALUES (?, 'owner', ?, '#1d76db', 0)");
  for (let i = 0; i < 500; i++) insert.run(`l_bulk_${i}`, `Bulk ${i}`);
  const over = await api<{ label: { id: string; name: string } }>("POST", "/api/labels", { name: "Label 502" });
  expect(over.status).toBe(200);
  expect(over.body.label.name).toBe("Label 502");
});

test("forwarded dates read as Gmail writes them", () => {
  const t = Date.UTC(2026, 10, 30, 21, 5);
  expect(forwardDate(t, "Europe/Copenhagen")).toBe("Mon, Nov 30, 2026 at 10:05 PM");
  expect(forwardDate(t, null)).toBe("Mon, Nov 30, 2026 at 9:05 PM UTC");
});
