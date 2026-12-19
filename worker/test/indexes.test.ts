import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { THREAD_BASE_COLUMNS, withHasDraft } from "../src/api";
import { listDraftsStmt } from "../src/drafts";
import { handleEmail } from "../src/ingest";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

let db: Database;
let env: Env;

const TOKEN = "owner-token";
const ME = "me@example.org";

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  addMailbox(db, ME, { name: "Me" });
  env = {
    DB: d1(db),
    BUCKET: r2(),
    WATCHERS: watchers(),
    API_TOKEN: TOKEN,
    EMAIL: { send: async () => ({ messageId: `sent-${crypto.randomUUID()}@example.org` }) },
  } as unknown as Env;
});

function plan(sql: string, ...args: unknown[]): string {
  return db
    .query<{ detail: string }, unknown[]>(`EXPLAIN QUERY PLAN ${sql}`)
    .all(...args)
    .map((r) => r.detail)
    .join("\n");
}

test("0018_indexes.sql creates user_id-leading composite and partial indexes used by hot queries", () => {
  const indexes = new Set(
    db
      .query<{ name: string }, []>("SELECT name FROM sqlite_master WHERE type = 'index'")
      .all()
      .map((r) => r.name),
  );
  for (const name of [
    "drafts_reply_to",
    "drafts_send_at",
    "threads_user_last",
    "threads_unread",
    "threads_reply_later",
    "threads_set_aside",
    "threads_snoozed",
    "senders_status_decided",
  ]) {
    expect(indexes.has(name)).toBe(true);
  }

  expect(plan("SELECT id FROM threads WHERE user_id = ? AND folder != 'blocked' ORDER BY last_at DESC LIMIT 50", "owner")).toContain(
    "threads_user_last",
  );
  expect(plan("SELECT COUNT(*) FROM threads WHERE user_id = ? AND folder = 'inbox' AND unread = 1", "owner")).toContain("threads_unread");
  expect(plan("SELECT COUNT(*) FROM threads WHERE user_id = ? AND folder != 'blocked' AND reply_later = 1", "owner")).toContain(
    "threads_reply_later",
  );
  expect(plan("SELECT COUNT(*) FROM threads WHERE user_id = ? AND folder != 'blocked' AND set_aside = 1", "owner")).toContain(
    "threads_set_aside",
  );
  expect(
    plan("SELECT COUNT(*) FROM threads WHERE user_id = ? AND folder != 'blocked' AND snoozed_until IS NOT NULL AND snoozed_until > ? AND unread = 0", "owner", 1000),
  ).toContain("threads_snoozed");
  expect(plan("SELECT id FROM drafts WHERE user_id = ? AND send_at > 0 AND send_at <= ?", "owner", 1000)).toContain("drafts_send_at");
  expect(plan("SELECT email FROM senders WHERE user_id = ? AND status = ? ORDER BY decided_at DESC", "owner", "approved")).toContain(
    "senders_status_decided",
  );

  // A page of drafts, the first or a later one, is read in the index's order: only drafts saved in one millisecond are sorted.
  for (const after of [undefined, { updatedAt: 1000, id: "d_1" }]) {
    const { sql, args } = listDraftsStmt(env, "owner", { limit: 50, after }) as unknown as { sql: string; args: unknown[] };
    const page = plan(sql, ...args);
    expect(page).toContain(after ? "drafts_user (user_id=? AND updated_at<?)" : "drafts_user (user_id=?)");
    expect(page).not.toContain("B-TREE FOR ORDER BY");
  }

  // Hoisting has_draft outside LIMIT evaluates the correlated subquery only on the bounded page.
  const hoisted = plan(
    withHasDraft(`SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND folder = 'inbox' ORDER BY last_at DESC, rowid DESC LIMIT ?`),
    "owner",
    50,
  );
  expect(hoisted).toContain("page");
  expect(hoisted).toContain("CORRELATED SCALAR SUBQUERY");
  expect(hoisted).toContain("drafts_reply_to");
});

test("in-memory responses from POST/PATCH /api/drafts and POST /api/send match stored records", async () => {
  const raw = `From: Ann <ann@example.com>\r\nTo: ${ME}\r\nSubject: Hello\r\nMessage-ID: <m1@example.com>\r\n\r\nHi there\r\n`;
  await handleEmail({ from: "ann@example.com", to: ME, raw: new Response(raw).body, forward: async () => {} } as unknown as ForwardableEmailMessage, env);
  const { threads } = (await (await request(env, TOKEN, "GET", "/api/threads?folder=all")).json()) as { threads: { id: string }[] };
  const threadId = threads[0].id;
  const { messages } = (await (await request(env, TOKEN, "GET", `/api/threads/${threadId}`)).json()) as { messages: { id: string }[] };
  const msgId = messages[0].id;

  // POST /api/drafts matches subsequent GET /api/drafts/:id.
  const created = (await (
    await request(env, TOKEN, "POST", "/api/drafts", {
      from: ME,
      to: ["ann@example.com"],
      subject: "Re: Hello",
      text: "Working on it",
      reply_to_message_id: msgId,
      attachments: [{ filename: "a.txt", mime_type: "text/plain", content: btoa("alpha") }],
    })
  ).json()) as { draft: { id: string; thread_id: string | null; attachments: { id: string }[] } };
  expect(created.draft.thread_id).toBe(threadId);
  const fetchedDraft = (await (await request(env, TOKEN, "GET", `/api/drafts/${created.draft.id}`)).json()) as { draft: unknown };
  expect(created.draft).toEqual(fetchedDraft.draft);

  // PATCH /api/drafts/:id matches subsequent GET /api/drafts/:id (kept + added attachments).
  const patched = (await (
    await request(env, TOKEN, "PATCH", `/api/drafts/${created.draft.id}`, {
      text: "Updated reply",
      keep_attachments: [created.draft.attachments[0].id],
      attachments: [{ filename: "b.txt", mime_type: "text/plain", content: btoa("beta") }],
    })
  ).json()) as { draft: unknown };
  const fetchedPatched = (await (await request(env, TOKEN, "GET", `/api/drafts/${created.draft.id}`)).json()) as { draft: unknown };
  expect(patched.draft).toEqual(fetchedPatched.draft);

  // POST /api/send reply matches stored message, marks thread read, and approves recipients in batch.
  const sent = (await (
    await request(env, TOKEN, "POST", "/api/send", {
      from: ME,
      to: ["ann@example.com", "bob@example.com"],
      cc: ["carol@example.com"],
      subject: "Re: Hello",
      text: "Done!",
      reply_to_message_id: msgId,
      attachments: [{ filename: "c.txt", mime_type: "text/plain", content: btoa("gamma") }],
    })
  ).json()) as { thread_id: string; message: { id: string } };
  const threadAfter = (await (await request(env, TOKEN, "GET", `/api/threads/${sent.thread_id}`)).json()) as {
    thread: { unread: boolean };
    messages: { id: string }[];
  };
  expect(threadAfter.thread.unread).toBe(false);
  expect(sent.message).toEqual(threadAfter.messages.find((m) => m.id === sent.message.id));

  const approved = db
    .query<{ email: string }, []>("SELECT email FROM senders WHERE user_id = 'owner' AND status = 'approved' ORDER BY email")
    .all()
    .map((r) => r.email);
  expect(approved).toEqual(["ann@example.com", "bob@example.com", "carol@example.com"]);
});
