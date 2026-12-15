import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleApi } from "../src/api";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

let db: Database;
let bucket: ReturnType<typeof r2>;
let sent: Record<string, unknown>[];
let env: Env;

const OWNER = "test-token";

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  addMailbox(db, "me@example.org", { name: "Me" });
  addMailbox(db, "work@example.org", { name: "Work", position: 1 });
  bucket = r2();
  sent = [];
  env = {
    DB: d1(db),
    BUCKET: bucket,
    WATCHERS: watchers(),
    API_TOKEN: OWNER,
    EMAIL: {
      send: async (m: Record<string, unknown>) => {
        sent.push(m);
        return { messageId: `sent-${sent.length}@example.org` };
      },
    },
  } as unknown as Env;
});

interface Draft {
  id: string;
  from: string;
  to: { name: string; email: string }[];
  cc: { email: string }[];
  bcc: { email: string }[];
  subject: string;
  text: string;
  reply_to_message_id: string | null;
  thread_id: string | null;
  attachments: { id: string; filename: string; mime_type: string; size: number }[];
  updated_at: number;
}

async function api<T = Record<string, unknown>>(method: string, path: string, body?: unknown, token = OWNER) {
  const res = await request(env, token, method, path, body);
  return { status: res.status, body: (await res.json()) as T };
}

const b64 = (s: string | Uint8Array) => Buffer.from(s).toString("base64");

test("a draft is kept with its files, shown, changed and sent as it then stands", async () => {
  const pdf = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x00, 0xff]);
  const made = await api<{ draft: Draft }>("POST", "/api/drafts", {
    to: ["Ann <ann@example.net>"],
    subject: "Report",
    text: "First go.",
    attachments: [
      { filename: "report.pdf", mime_type: "application/pdf", content: b64(pdf) },
      { filename: "old.txt", mime_type: "text/plain", content: b64("old") },
    ],
  });
  expect(made.status).toBe(200);
  const id = made.body.draft.id;
  expect(id).toMatch(/^d_/);
  expect(made.body.draft.to).toEqual([{ name: "Ann", email: "ann@example.net" }]);
  expect(made.body.draft.attachments.map((a) => [a.filename, a.mime_type, a.size])).toEqual([
    ["report.pdf", "application/pdf", 7],
    ["old.txt", "text/plain", 3],
  ]);
  // Nothing has gone out, and nothing is in Sent.
  expect(sent).toHaveLength(0);
  expect(db.query("SELECT COUNT(*) AS n FROM messages").get()).toEqual({ n: 0 });

  const listed = await api<{ drafts: Draft[] }>("GET", "/api/drafts");
  expect(listed.body.drafts.map((d) => d.id)).toEqual([id]);
  const shown = await api<{ draft: Draft }>("GET", `/api/drafts/${id}`);
  expect(shown.body.draft).toEqual(listed.body.drafts[0]);

  const file = await request(env, OWNER, "GET", `/api/attachments/${shown.body.draft.attachments[0].id}`);
  expect(file.headers.get("content-type")).toBe("application/pdf");
  expect(new Uint8Array(await file.arrayBuffer())).toEqual(pdf);

  // Only what is named changes: the recipients and the first file stay.
  const edited = await api<{ draft: Draft }>("PATCH", `/api/drafts/${id}`, {
    subject: "Report, final",
    text: "Second go.",
    cc: ["bo@example.net"],
    from: "work@example.org",
    keep_attachments: [shown.body.draft.attachments[0].id],
    attachments: [{ filename: "new.txt", mime_type: "text/plain", content: b64("new") }],
  });
  expect(edited.status).toBe(200);
  expect(edited.body.draft.to).toEqual([{ name: "Ann", email: "ann@example.net" }]);
  expect(edited.body.draft.attachments.map((a) => a.filename)).toEqual(["report.pdf", "new.txt"]);
  expect(bucket.objects.size).toBe(2);

  const out = await api<{ ok: boolean; thread_id: string; message: { attachments: { filename: string }[] } }>("POST", `/api/drafts/${id}/send`);
  expect(out.status).toBe(200);
  expect(sent).toHaveLength(1);
  expect(sent[0].from).toEqual({ email: "work@example.org", name: "Work" });
  expect(sent[0].to).toEqual([{ email: "ann@example.net", name: "Ann" }]);
  expect(sent[0].cc).toEqual(["bo@example.net"]);
  expect(sent[0].subject).toBe("Report, final");
  expect(sent[0].text).toBe("Second go.");
  expect((sent[0].attachments as { filename: string; content: Uint8Array }[]).map((a) => [a.filename, [...a.content]])).toEqual([
    ["report.pdf", [...pdf]],
    ["new.txt", [...new TextEncoder().encode("new")]],
  ]);
  expect(out.body.message.attachments.map((a) => a.filename)).toEqual(["report.pdf", "new.txt"]);

  // Sent once: the draft and its files are gone, the message's own copies remain.
  expect((await api("GET", `/api/drafts/${id}`)).status).toBe(404);
  expect((await api("POST", `/api/drafts/${id}/send`)).status).toBe(404);
  expect(sent).toHaveLength(1);
  expect([...bucket.objects.keys()].filter((k) => k.startsWith("draft/"))).toEqual([]);
  expect(db.query("SELECT COUNT(*) AS n FROM draft_attachments").get()).toEqual({ n: 0 });
});

test("a draft needs no recipient until it is sent, and says which draft is missing", async () => {
  const made = await api<{ draft: Draft }>("POST", "/api/drafts", { text: "half a thought" });
  expect(made.status).toBe(200);
  expect(made.body.draft).toMatchObject({ from: "", to: [], subject: "", text: "half a thought", thread_id: null });
  const refused = await api<{ error: string }>("POST", `/api/drafts/${made.body.draft.id}/send`);
  expect(refused).toEqual({ status: 400, body: { error: "no recipients" } });
  expect((await api("GET", `/api/drafts/${made.body.draft.id}`)).status).toBe(200);

  // "draft not found" is how a client tells a missing draft from a worker without drafts.
  for (const [method, path] of [["GET", "/api/drafts/d_nope"], ["PATCH", "/api/drafts/d_nope"], ["DELETE", "/api/drafts/d_nope"], ["POST", "/api/drafts/d_nope/send"]]) {
    expect(await api(method, path, method === "PATCH" ? {} : undefined)).toEqual({ status: 404, body: { error: "draft not found" } });
  }
  // So is an ID that could be none of this worker's: another account's, a mistyped one, an empty one. A plain "not
  // found" would read as a worker from before drafts.
  for (const id of ["other%3Adraft%3A5", "my%20draft", "d_abc.", "", "d_1/send/again"]) {
    for (const method of ["GET", "PATCH", "DELETE"]) {
      expect(await api(method, `/api/drafts/${id}`, method === "PATCH" ? {} : undefined)).toEqual({ status: 404, body: { error: "draft not found" } });
    }
    expect(await api("POST", `/api/drafts/${id}/send`)).toEqual({ status: 404, body: { error: "draft not found" } });
  }
  // A method these paths do not take is not a missing draft either.
  expect(await api("PUT", "/api/drafts", {})).toEqual({ status: 405, body: { error: "method not allowed" } });
  expect(await api("PUT", `/api/drafts/${made.body.draft.id}`, {})).toEqual({ status: 405, body: { error: "method not allowed" } });
  expect(await api("GET", `/api/drafts/${made.body.draft.id}/send`)).toEqual({ status: 405, body: { error: "method not allowed" } });
  expect((await api("DELETE", `/api/drafts/${made.body.draft.id}`)).status).toBe(200);
  expect((await api<{ drafts: Draft[] }>("GET", "/api/drafts")).body.drafts).toEqual([]);
});

test("what could not be sent is refused when it is written", async () => {
  for (const [body, message] of [
    [{ text: "x", from: "someone@else.example" }, "from must be one of your mailboxes"],
    [{ text: "x", to: ["not an address"] }, "to has something that is not an email address"],
    [{ text: 5 }, "text must be a string"],
    [{ text: "x", reply_to_message_id: "m_nope" }, "reply_to_message_id not found"],
    [{ text: "x", attachments: [{ filename: "a.txt", content: "not base64!" }] }, "attachments[0].content is not valid base64"],
  ] as const) {
    const res = await api<{ error: string }>("POST", "/api/drafts", body);
    expect(res.body.error).toBe(message);
    expect(res.status).toBeGreaterThanOrEqual(400);
  }
  const big = await api<{ error: string }>("POST", "/api/drafts", {
    text: "x",
    attachments: [{ filename: "big.bin", content: b64(new Uint8Array(3_900_000)) }],
  });
  expect(big.status).toBe(413);
  expect(bucket.objects.size).toBe(0);

  const made = await api<{ draft: Draft }>("POST", "/api/drafts", { text: "x" });
  const bad = await api<{ error: string }>("PATCH", `/api/drafts/${made.body.draft.id}`, { keep_attachments: ["da_other"] });
  expect(bad).toEqual({ status: 400, body: { error: "keep_attachments: da_other is not a file of this draft" } });
});

test("a reply draft threads when it is sent", async () => {
  const first = await api<{ thread_id: string; message: { id: string } }>("POST", "/api/send", { to: ["ann@example.net"], subject: "Plan", text: "v1" });
  const made = await api<{ draft: Draft }>("POST", "/api/drafts", {
    to: ["ann@example.net"],
    subject: "Re: Plan",
    text: "v2",
    reply_to_message_id: first.body.message.id,
  });
  expect(made.body.draft.thread_id).toBe(first.body.thread_id);
  expect(made.body.draft.reply_to_message_id).toBe(first.body.message.id);
  const out = await api<{ thread_id: string }>("POST", `/api/drafts/${made.body.draft.id}/send`);
  expect(out.body.thread_id).toBe(first.body.thread_id);
  expect((sent[1].headers as Record<string, string>)["In-Reply-To"]).toBe("<sent-1@example.org>");
});

test("a thread with a reply waiting in Drafts says so, wherever it is listed", async () => {
  type Listed = { threads: { id: string; has_draft: boolean }[] };
  const plan = await api<{ thread_id: string; message: { id: string } }>("POST", "/api/send", { to: ["ann@example.net"], subject: "Plan", text: "v1" });
  const other = await api<{ thread_id: string }>("POST", "/api/send", { to: ["bo@example.net"], subject: "Other plan", text: "x" });
  expect((await api("POST", `/api/threads/${plan.body.thread_id}/move`, { folder: "inbox" })).status).toBe(200);
  // A draft that answers nothing marks no thread.
  await api("POST", "/api/drafts", { to: ["bo@example.net"], subject: "Other plan", text: "new" });

  const marks = async () => {
    const lists = await Promise.all(
      ["/api/threads?folder=inbox", "/api/threads?folder=all", "/api/threads?folder=sent", "/api/threads?q=plan", "/api/threads?subject=plan", "/api/views/inbox"].map(
        async (path) => (await api<Listed>("GET", path)).body.threads.filter((t) => t.id === plan.body.thread_id).map((t) => t.has_draft),
      ),
    );
    const read = (await api<{ thread: { has_draft: boolean } }>("GET", `/api/threads/${plan.body.thread_id}`)).body.thread.has_draft;
    const others = (await api<Listed>("GET", "/api/threads?folder=all")).body.threads.filter((t) => t.id === other.body.thread_id).map((t) => t.has_draft);
    return { lists, read, others };
  };
  expect(await marks()).toEqual({ lists: [[false], [false], [false], [false], [false], [false]], read: false, others: [false] });

  const reply = (await api<{ draft: Draft }>("POST", "/api/drafts", { to: ["ann@example.net"], subject: "Re: Plan", text: "v2", reply_to_message_id: plan.body.message.id })).body.draft;
  expect(await marks()).toEqual({ lists: [[true], [true], [true], [true], [true], [true]], read: true, others: [false] });

  // In its undo window it is no longer waiting; taken back, it is again.
  db.run("UPDATE drafts SET send_at = ? WHERE id = ?", [Date.now() + 10_000, reply.id]);
  expect((await marks()).read).toBe(false);
  db.run("UPDATE drafts SET send_at = NULL WHERE id = ?", [reply.id]);
  expect((await marks()).read).toBe(true);

  // Sent, or deleted, it leaves no mark.
  await api("POST", `/api/drafts/${reply.id}/send`);
  expect((await marks()).read).toBe(false);
  const again = (await api<{ draft: Draft }>("POST", "/api/drafts", { text: "v3", reply_to_message_id: plan.body.message.id })).body.draft;
  expect((await marks()).read).toBe(true);
  await api("DELETE", `/api/drafts/${again.id}`);
  expect((await marks()).read).toBe(false);
});

test("a reply draft whose thread was deleted is sent as a new message", async () => {
  const first = await api<{ thread_id: string; message: { id: string } }>("POST", "/api/send", { to: ["ann@example.net"], subject: "Plan", text: "v1" });
  const made = await api<{ draft: Draft }>("POST", "/api/drafts", {
    to: ["ann@example.net"],
    subject: "Re: Plan",
    text: "v2",
    reply_to_message_id: first.body.message.id,
  });
  expect((await api("DELETE", `/api/threads/${first.body.thread_id}`)).status).toBe(200);

  // It answers nothing any more, and says so.
  const shown = await api<{ draft: Draft }>("GET", `/api/drafts/${made.body.draft.id}`);
  expect(shown.body.draft).toMatchObject({ thread_id: null, reply_to_message_id: null, subject: "Re: Plan", text: "v2" });

  const out = await api<{ thread_id: string }>("POST", `/api/drafts/${made.body.draft.id}/send`);
  expect(out.status).toBe(200);
  expect(out.body.thread_id).not.toBe(first.body.thread_id);
  expect(sent).toHaveLength(2);
  expect(sent[1].subject).toBe("Re: Plan");
  expect((sent[1].headers as Record<string, string> | undefined)?.["In-Reply-To"]).toBeUndefined();
  expect((await api("GET", `/api/drafts/${made.body.draft.id}`)).status).toBe(404);
});

test("a draft is its writer's alone, and goes when they are purged", async () => {
  const created = await api<{ invite: { code: string } }>("POST", "/api/users", { name: "sara", mailboxes: ["sara@example.com"] });
  const sara = (await api<{ token: string }>("POST", "/api/connect", { code: created.body.invite.code }, "")).body.token;

  const mine = (await api<{ draft: Draft }>("POST", "/api/drafts", { text: "mine", attachments: [{ filename: "a.txt", content: b64("a") }] })).body.draft;
  const hers = (await api<{ draft: Draft }>("POST", "/api/drafts", { text: "hers", attachments: [{ filename: "b.txt", content: b64("b") }] }, sara)).body.draft;

  expect((await api<{ drafts: Draft[] }>("GET", "/api/drafts", undefined, sara)).body.drafts.map((d) => d.id)).toEqual([hers.id]);
  expect((await api("GET", `/api/drafts/${mine.id}`, undefined, sara)).status).toBe(404);
  expect((await api("PATCH", `/api/drafts/${mine.id}`, { text: "taken" }, sara)).status).toBe(404);
  expect((await api("DELETE", `/api/drafts/${mine.id}`, undefined, sara)).status).toBe(404);
  expect((await api("POST", `/api/drafts/${mine.id}/send`, undefined, sara)).status).toBe(404);
  expect((await request(env, sara, "GET", `/api/attachments/${mine.attachments[0].id}`)).status).toBe(404);
  // Nor can she write one from an address that is not hers.
  expect((await api("POST", "/api/drafts", { text: "x", from: "me@example.org" }, sara)).status).toBe(400);
  expect((await api<{ draft: Draft }>("GET", `/api/drafts/${mine.id}`)).body.draft.text).toBe("mine");
  expect(sent).toHaveLength(0);

  expect((await api("DELETE", "/api/users/sara?purge=1")).status).toBe(200);
  expect(db.query("SELECT COUNT(*) AS n FROM drafts").get()).toEqual({ n: 1 });
  expect(db.query("SELECT COUNT(*) AS n FROM draft_attachments").get()).toEqual({ n: 1 });
  expect([...bucket.objects.keys()]).toEqual([`draft/${mine.attachments[0].id}`]);
});

test("a draft sent twice at once goes once", async () => {
  const draft = (await api<{ draft: Draft }>("POST", "/api/drafts", { to: ["ann@example.net"], subject: "Once", text: "x" })).body.draft;
  // The Email Service takes a moment, so both sends are on their way before it answers either.
  const quick = env.EMAIL.send;
  (env.EMAIL as { send: unknown }).send = async (m: never) => {
    await Bun.sleep(5);
    return quick(m);
  };
  const both = await Promise.all([1, 2].map(() => api<{ error?: string }>("POST", `/api/drafts/${draft.id}/send`)));
  expect(both.map((r) => r.status).sort()).toEqual([200, 409]);
  expect(sent).toHaveLength(1);
  // Gone is sent: a retry finds nothing to send.
  expect((await api("POST", `/api/drafts/${draft.id}/send`)).status).toBe(404);
  expect(sent).toHaveLength(1);
});

test("a draft being sent is not changed, deleted or scheduled until its send ends", async () => {
  const made = await api<{ draft: Draft }>("POST", "/api/drafts", {
    to: ["ann@example.net"],
    subject: "As written",
    text: "First go.",
    attachments: [{ filename: "report.pdf", mime_type: "application/pdf", content: b64("pdf") }],
  });
  const draft = made.body.draft;
  const file = `draft/${draft.attachments[0].id}`;
  // The Email Service answers once the test lets it: the draft is taken and read, and on its way, until then.
  const quick = env.EMAIL.send;
  let answer!: () => void;
  const answered = new Promise<void>((r) => {
    answer = r;
  });
  let going!: () => void;
  const onItsWay = new Promise<void>((r) => {
    going = r;
  });
  (env.EMAIL as { send: unknown }).send = async (m: never) => {
    going();
    await answered;
    return quick(m);
  };
  const sending = api("POST", `/api/drafts/${draft.id}/send`);
  await onItsWay;

  const edit = await api<{ error: string }>("PATCH", `/api/drafts/${draft.id}`, {
    text: "Second go.",
    keep_attachments: [],
    attachments: [{ filename: "other.pdf", mime_type: "application/pdf", content: b64("other") }],
  });
  expect(edit.status).toBe(409);
  expect(edit.body.error).toBe("it is being sent: wait until it has gone or failed");
  const del = await api<{ error: string }>("DELETE", `/api/drafts/${draft.id}`);
  expect(del.status).toBe(409);
  expect(del.body.error).toBe("it is being sent: wait until it has gone or failed");
  const ctx = { waitUntil: () => {}, passThroughOnException() {} } as unknown as ExecutionContext;
  const scheduled = await handleApi(
    new Request(`https://cloudmail.test.workers.dev/api/drafts/${draft.id}/schedule`, {
      method: "POST",
      headers: { authorization: `Bearer ${OWNER}`, "content-type": "application/json" },
      body: JSON.stringify({ delay: 0 }),
    }),
    env,
    ctx,
  );
  expect(scheduled.status).toBe(409);
  // The draft is as it was taken: its words, its file and the file's bytes. The refused edit's new file is gone again.
  expect(db.query("SELECT text_body, send_at FROM drafts WHERE id = ?").get(draft.id)).toEqual({ text_body: "First go.", send_at: -1 });
  expect(db.query("SELECT r2_key FROM draft_attachments").all()).toEqual([{ r2_key: file }]);
  expect([...bucket.objects.keys()]).toEqual([file]);

  answer();
  expect((await sending).status).toBe(200);
  expect(sent).toHaveLength(1);
  expect(sent[0]).toMatchObject({ subject: "As written", text: "First go." });
  // Sent, the draft is gone with its file; what is left is the Sent message's own copy.
  expect(db.query("SELECT COUNT(*) AS n FROM drafts").get()).toEqual({ n: 0 });
  expect(bucket.objects.has(file)).toBe(false);
  expect(bucket.objects.size).toBe(1);
});

test("a draft the Email Service refused is a draft again; one it may have sent is never sent again", async () => {
  const works = env.EMAIL.send;
  let failure: { code: string; message: string } | null = { code: "E_SENDER_NOT_VERIFIED", message: "Sender address not allowed" };
  (env.EMAIL as { send: unknown }).send = async (m: never) => {
    if (failure) throw failure;
    return works(m);
  };
  const draft = (await api<{ draft: Draft }>("POST", "/api/drafts", { to: ["ann@example.net"], subject: "Maybe", text: "x" })).body.draft;
  const schedule = () => api<{ state: string; error: string | null }>("GET", `/api/drafts/${draft.id}/schedule`);

  // Refused outright, it never went: it can be sent again.
  expect((await api("POST", `/api/drafts/${draft.id}/send`)).status).toBe(502);
  expect((await schedule()).body.state).toBe("draft");

  // No answer to go by: it may have gone, so it stays out of reach of a retry, saying why.
  failure = { code: "E_INTERNAL_SERVER_ERROR", message: "Internal service error" };
  expect((await api("POST", `/api/drafts/${draft.id}/send`)).status).toBe(502);
  failure = null;
  const again = await api<{ error: string }>("POST", `/api/drafts/${draft.id}/send`);
  expect(again.status).toBe(409);
  expect(again.body.error).toMatch(/^send failed: E_INTERNAL_SERVER_ERROR Internal service error\. It may have gone anyway, so it is not sent again/);
  expect((await schedule()).body).toMatchObject({ state: "failed", error: again.body.error });
  // Nor by sending it after an undo window.
  const ctx = { waitUntil: () => {}, passThroughOnException() {} } as unknown as ExecutionContext;
  const scheduled = await handleApi(
    new Request(`https://cloudmail.test.workers.dev/api/drafts/${draft.id}/schedule`, {
      method: "POST",
      headers: { authorization: `Bearer ${OWNER}`, "content-type": "application/json" },
      body: JSON.stringify({ delay: 0 }),
    }),
    env,
    ctx,
  );
  expect(scheduled.status).toBe(409);
  expect(((await scheduled.json()) as { error: string }).error).toBe(again.body.error);
  expect(sent).toHaveLength(0);
  // Its writer deletes it once they know.
  expect((await api("DELETE", `/api/drafts/${draft.id}`)).status).toBe(200);
});

test("a draft sent but not removed after is not sent again", async () => {
  const draft = (await api<{ draft: Draft }>("POST", "/api/drafts", { to: ["ann@example.net"], subject: "Kept", text: "x" })).body.draft;
  const batch = env.DB.batch;
  (env.DB as { batch: unknown }).batch = async (stmts: { sql: string }[]) => {
    if (stmts.some((s) => s.sql.startsWith("DELETE FROM drafts"))) throw new Error("D1 is unavailable");
    return batch(stmts as never);
  };
  const res = await api<{ ok: boolean; warning: string }>("POST", `/api/drafts/${draft.id}/send`);
  expect(res.body).toMatchObject({ ok: true, warning: "it was sent, but its draft couldn't be removed: delete the draft, don't send it again" });
  (env.DB as { batch: unknown }).batch = batch;
  const again = await api<{ error: string }>("POST", `/api/drafts/${draft.id}/send`);
  expect(again.status).toBe(409);
  expect(again.body.error).toBe("it was sent, but its draft couldn't be removed: delete the draft, don't send it again");
  expect(sent).toHaveLength(1);
});

test("uploaded draft attachments are removed from R2 if saving to D1 fails", async () => {
  const batch = env.DB.batch;
  (env.DB as { batch: unknown }).batch = async () => {
    throw new Error("D1 write failed");
  };
  await expect(
    api("POST", "/api/drafts", {
      to: ["ann@example.net"],
      text: "hi",
      attachments: [{ filename: "a.txt", mime_type: "text/plain", content: b64("hello") }],
    }),
  ).rejects.toThrow("D1 write failed");
  expect(bucket.objects.size).toBe(0);
  (env.DB as { batch: unknown }).batch = batch;
});

test("GET /api/drafts returns more than 200 drafts whole and supports cursor pagination and thread_id lookup", async () => {
  const first = await api<{ thread_id: string; message: { id: string } }>("POST", "/api/send", { to: ["ann@example.net"], subject: "Old reply", text: "v1" });
  // Oldest draft is a reply to `first`; 205 newer drafts sit above it.
  db.run(
    `INSERT INTO drafts (id, user_id, from_address, to_json, cc_json, bcc_json, subject, text_body, reply_to_message_id, created_at, updated_at)
     VALUES ('d_reply_old', 'owner', '', '[]', '[]', '[]', 'Re: Old reply', 'waiting', ?, 1000, 1000)`,
    [first.body.message.id],
  );
  const insert = db.prepare(
    `INSERT INTO drafts (id, user_id, from_address, to_json, cc_json, bcc_json, subject, text_body, reply_to_message_id, created_at, updated_at)
     VALUES (?, 'owner', '', '[]', '[]', '[]', ?, 'body', NULL, ?, ?)`,
  );
  for (let i = 1; i <= 205; i++) insert.run(`d_n_${i}`, `Draft ${i}`, 1000 + i * 10, 1000 + i * 10);

  // Unbounded default returns all 206 drafts newest first.
  const all = await api<{ drafts: Draft[]; next_before?: number }>("GET", "/api/drafts");
  expect(all.status).toBe(200);
  expect(all.body.drafts).toHaveLength(206);
  expect(all.body.drafts[0].id).toBe("d_n_205");
  expect(all.body.drafts[205].id).toBe("d_reply_old");
  expect(all.body.next_before).toBeUndefined();

  // Cursor pagination walks all 206 drafts without drops or duplicates.
  const seen: string[] = [];
  let before: number | undefined;
  let pages = 0;
  for (;;) {
    const q = before === undefined ? "/api/drafts?limit=50" : `/api/drafts?limit=50&before=${before}`;
    const page = await api<{ drafts: Draft[]; next_before?: number }>("GET", q);
    expect(page.status).toBe(200);
    seen.push(...page.body.drafts.map((d) => d.id));
    pages++;
    if (page.body.next_before === undefined) break;
    before = page.body.next_before;
  }
  expect(pages).toBe(5);
  expect(seen).toEqual(all.body.drafts.map((d) => d.id));

  // Direct thread_id lookup finds the older reply draft regardless of newer drafts.
  const byThread = await api<{ drafts: Draft[] }>("GET", `/api/drafts?thread_id=${first.body.thread_id}`);
  expect(byThread.status).toBe(200);
  expect(byThread.body.drafts.map((d) => d.id)).toEqual(["d_reply_old"]);

  // Invalid before is refused visibly.
  expect((await api("GET", "/api/drafts?before=nope")).status).toBe(400);
});
