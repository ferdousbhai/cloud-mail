import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleEmail } from "../src/ingest";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const SUPPORT = "support@example.org";

let db: Database;
let env: Env;

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  addMailbox(db, ME, { name: "Me" });
  addMailbox(db, SUPPORT, { name: "Support", screen: false, position: 1 });
  env = {
    DB: d1(db),
    BUCKET: r2(),
    WATCHERS: watchers(),
    API_TOKEN: OWNER_TOKEN,
    EMAIL: { send: async () => ({ messageId: `sent-${crypto.randomUUID()}@example.org` }) },
  } as unknown as Env;
});

async function api<T = Record<string, unknown>>(token: string, method: string, path: string, body?: unknown) {
  const res = await request(env, token, method, path, body);
  return { status: res.status, body: (await res.json()) as T };
}

async function deliver(to: string, from: string, subject: string) {
  const raw = `From: ${from}\r\nTo: ${to}\r\nSubject: ${subject}\r\nMessage-ID: <${crypto.randomUUID()}@x>\r\n\r\nhello\r\n`;
  await handleEmail({ from, to, raw: new Response(raw).body, forward: async () => {} } as unknown as ForwardableEmailMessage, env);
  return (db.query("SELECT id FROM threads WHERE subject = ?").get(subject) as { id: string }).id;
}

type Mailboxes = { mailboxes: { email: string; reply_notes: string }[] };
type Thread = { thread: { id: string }; reply_notes: string };

test("a mailbox's reply notes are set by its user and come with each thread it received", async () => {
  // None at first.
  expect((await api<Mailboxes>(OWNER_TOKEN, "GET", "/api/mailboxes")).body.mailboxes.map((m) => m.reply_notes)).toEqual(["", ""]);

  const notes = "Warm and brief.\r\nSign off: The Support Team\r\nRefunds: within 14 days, no questions.  ";
  const set = await api<{ mailbox: { reply_notes: string; screen: boolean } }>(OWNER_TOKEN, "PUT", `/api/mailboxes/${SUPPORT}`, { reply_notes: notes });
  expect(set.status).toBe(200);
  const kept = "Warm and brief.\nSign off: The Support Team\nRefunds: within 14 days, no questions.";
  // Only the notes change.
  expect(set.body.mailbox).toMatchObject({ reply_notes: kept, screen: false });
  expect((await api<Mailboxes>(OWNER_TOKEN, "GET", "/api/mailboxes")).body.mailboxes.map((m) => m.reply_notes)).toEqual(["", kept]);
  await api(OWNER_TOKEN, "PUT", `/api/mailboxes/${SUPPORT}`, { name: "Help desk" });
  expect((await api<Mailboxes>(OWNER_TOKEN, "GET", "/api/mailboxes")).body.mailboxes[1].reply_notes).toBe(kept);

  // A thread to that mailbox carries them; one to another mailbox carries its own (none).
  const asked = await deliver(SUPPORT, "ann@example.net", "Where is my order?");
  const personal = await deliver(ME, "bo@example.net", "Lunch?");
  expect((await api<Thread>(OWNER_TOKEN, "GET", `/api/threads/${asked}`)).body.reply_notes).toBe(kept);
  expect((await api<Thread>(OWNER_TOKEN, "GET", `/api/threads/${personal}`)).body.reply_notes).toBe("");

  // Detailed playbooks past 10,000 characters are accepted; past 1 MiB (D1 row bound) or not text is refused; "" clears them.
  const playbook = "x".repeat(20_000);
  const okLong = await api<{ mailbox: { reply_notes: string } }>(OWNER_TOKEN, "PUT", `/api/mailboxes/${SUPPORT}`, { reply_notes: playbook });
  expect(okLong.status).toBe(200);
  expect(okLong.body.mailbox.reply_notes).toBe(playbook);
  const long = await api<{ error: string }>(OWNER_TOKEN, "PUT", `/api/mailboxes/${SUPPORT}`, { reply_notes: "x".repeat(1024 * 1024 + 1) });
  expect([long.status, long.body.error]).toEqual([400, "reply_notes is too long (at most 1 MiB)"]);
  expect((await api(OWNER_TOKEN, "PUT", `/api/mailboxes/${SUPPORT}`, { reply_notes: ["x"] })).status).toBe(400);
  await api(OWNER_TOKEN, "PUT", `/api/mailboxes/${SUPPORT}`, { reply_notes: "" });
  expect((await api<Thread>(OWNER_TOKEN, "GET", `/api/threads/${asked}`)).body.reply_notes).toBe("");
});

test("reply notes are their mailbox's user's alone", async () => {
  const created = await api<{ invite: { code: string } }>(OWNER_TOKEN, "POST", "/api/users", { name: "sam", mailboxes: ["sam@example.net"] });
  const sam = (await api<{ token: string }>("", "POST", "/api/connect", { code: created.body.invite.code })).body.token;

  // Sam writes his own; he can't write the admin's.
  expect((await api(sam, "PUT", "/api/mailboxes/sam@example.net", { reply_notes: "Short answers. — Sam" })).status).toBe(200);
  expect((await api(sam, "PUT", `/api/mailboxes/${SUPPORT}`, { reply_notes: "hijacked" })).status).toBe(403);
  expect((await api<Mailboxes>(OWNER_TOKEN, "GET", "/api/mailboxes")).body.mailboxes.map((m) => m.reply_notes)).toEqual(["", ""]);

  const his = await deliver("sam@example.net", "ann@example.net", "Hello Sam");
  expect((await api<Thread>(sam, "GET", `/api/threads/${his}`)).body.reply_notes).toBe("Short answers. — Sam");
  expect((await api(OWNER_TOKEN, "GET", `/api/threads/${his}`)).status).toBe(404);
});
