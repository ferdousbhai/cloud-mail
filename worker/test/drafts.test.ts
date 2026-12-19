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

/** A draft as a list gives it. */
interface Listed extends Omit<Draft, "text" | "attachments"> {
  snippet: string;
  attachment_count: number;
}
interface Page {
  drafts: Listed[];
  next_cursor?: string;
  next_before?: number;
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

  // Listed by its first words and how many files it has; shown whole.
  const shown = await api<{ draft: Draft }>("GET", `/api/drafts/${id}`);
  expect(shown.body.draft).toEqual(made.body.draft);
  const { text, attachments, ...head } = shown.body.draft;
  expect(text).toBe("First go.");
  expect((await api<Page>("GET", "/api/drafts")).body).toEqual({ drafts: [{ ...head, snippet: "First go.", attachment_count: attachments.length }] });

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

const insertDraft = (id: string, at: number, d: { user?: string; text?: string; subject?: string; to?: string; replyTo?: string } = {}) =>
  db.run(
    `INSERT INTO drafts (id, user_id, from_address, to_json, cc_json, bcc_json, subject, text_body, reply_to_message_id, created_at, updated_at)
     VALUES (?, ?, '', ?, '[]', '[]', ?, ?, ?, ?, ?)`,
    [id, d.user ?? "owner", d.to ?? "[]", d.subject ?? `Draft ${id}`, d.text ?? "body", d.replyTo ?? null, at, at],
  );

/** Every page of the list, each asked for with the cursor of the one before. */
async function pages(query: string, token = OWNER): Promise<string[][]> {
  const out: string[][] = [];
  let cursor = "";
  do {
    const page = await api<Page>("GET", `/api/drafts?${query}${cursor && `&cursor=${cursor}`}`, undefined, token);
    expect(page.status).toBe(200);
    out.push(page.body.drafts.map((d) => d.id));
    cursor = page.body.next_cursor ?? "";
  } while (cursor && out.length < 1000);
  return out;
}

test("a list of drafts is a page of them, 50 unless asked for and never more than 200", async () => {
  for (let i = 1; i <= 205; i++) insertDraft(`d_n_${i}`, 1000 + i);
  for (const [query, size] of [["", 50], ["?limit=7", 7], ["?limit=200", 200], ["?limit=100000", 200], ["?limit=-3", 1], ["?limit=0", 50], ["?limit=all", 50], ["?limit=", 50]] as const) {
    const page = await api<Page>("GET", `/api/drafts${query}`);
    expect(page.status).toBe(200);
    expect(page.body.drafts).toHaveLength(size);
    expect(page.body.drafts[0].id).toBe("d_n_205");
    expect(page.body.next_cursor).toBe(`${1206 - size}.d_n_${206 - size}`);
  }
  expect((await pages("")).map((p) => p.length)).toEqual([50, 50, 50, 50, 5]);
  // A last page that is full says it is the last.
  expect((await pages("limit=41")).map((p) => p.length)).toEqual([41, 41, 41, 41, 41]);
  expect((await pages("limit=205")).map((p) => p.length)).toEqual([200, 5]);
});

test("a list reads and gives the start of a draft, however large it is; the draft itself is whole", async () => {
  const text = `First words.\n${"x".repeat(1024 * 1024 - 100)}`;
  const people = Array.from({ length: 5000 }, (_, i) => ({ name: `Person ${i} ${"n".repeat(300)}`, email: `p${i}@example.net` }));
  const PAGE = 20;
  for (let i = 0; i < PAGE; i++) {
    insertDraft(`d_big_${i}`, 1000 + i, { text, subject: "s".repeat(5000), to: JSON.stringify(people) });
    for (let f = 0; f < 32; f++) {
      db.run("INSERT INTO draft_attachments (id, draft_id, filename, mime_type, size, r2_key) VALUES (?, ?, ?, 'text/plain', 1, 'k')", [`da_${i}_${f}`, `d_big_${i}`, `file-${f}.txt`]);
    }
  }
  // What D1 hands the Worker is as small as what the Worker answers: no whole text, and no row for a file.
  let read = 0;
  const prepare = env.DB.prepare.bind(env.DB);
  const counted = (st: D1PreparedStatement): D1PreparedStatement =>
    new Proxy(st, {
      get: (target, name) => {
        if (name === "bind") return (...a: unknown[]) => counted(target.bind(...a));
        if (name === "all") {
          return async () => {
            const res = await target.all();
            read += JSON.stringify(res.results).length;
            return res;
          };
        }
        return Reflect.get(target, name);
      },
    });
  (env.DB as { prepare: unknown }).prepare = (sql: string) => counted(prepare(sql));
  const list = await api<Page>("GET", "/api/drafts");
  (env.DB as { prepare: unknown }).prepare = prepare;
  expect(read).toBeGreaterThan(0);
  expect(read).toBeLessThan(PAGE * 24_000);
  expect(JSON.stringify(list.body).length).toBeLessThan(PAGE * 20_000);

  const row = list.body.drafts[0];
  expect(Object.keys(row).sort()).toEqual(
    ["attachment_count", "bcc", "cc", "from", "id", "reply_to_message_id", "snippet", "subject", "thread_id", "to", "updated_at"],
  );
  expect(row).toMatchObject({ id: `d_big_${PAGE - 1}`, attachment_count: 32, subject: "s".repeat(500) });
  expect(row.snippet).toStartWith("First words. xxx");
  expect(row.snippet).toHaveLength(200);
  expect(row.to).toHaveLength(50);
  expect(row.to[49].email).toBe("p49@example.net");

  const whole = (await api<{ draft: Draft }>("GET", `/api/drafts/${row.id}`)).body.draft;
  expect(whole.text).toBe(text);
  expect(whole.subject).toHaveLength(5000);
  expect(whole.to).toEqual(people);
  expect(whole.attachments).toHaveLength(32);
});

test("drafts saved in the same millisecond are each listed once, at any page size", async () => {
  // Their IDs in no order, as they are made.
  const same = Array.from({ length: 121 }, (_, i) => `d_${((i * 7919) % 100_003).toString(16).padStart(5, "0")}`);
  insertDraft("d_newest", 3000);
  for (const id of same) insertDraft(id, 2000);
  insertDraft("d_oldest", 1000);
  const order = ["d_newest", ...[...same].sort().reverse(), "d_oldest"];
  expect(new Set(order).size).toBe(123);
  for (const limit of [1, 2, 3, 7, 41, 50, 122, 123, 200]) expect((await pages(`limit=${limit}`)).flat()).toEqual(order);

  // Changed while the list is paged through, a draft goes to its top and nothing after the cursor moves.
  const first = (await api<Page>("GET", "/api/drafts?limit=10")).body;
  await api("PATCH", `/api/drafts/${order[4]}`, { text: "again" });
  const rest = (await api<Page>("GET", `/api/drafts?limit=200&cursor=${first.next_cursor}`)).body;
  expect(rest.drafts.map((d) => d.id)).toEqual(order.slice(10));
  // Nor does the list lose its place when the draft the cursor names is gone.
  await api("DELETE", `/api/drafts/${order[9]}`);
  expect((await api<Page>("GET", `/api/drafts?limit=200&cursor=${first.next_cursor}`)).body.drafts.map((d) => d.id)).toEqual(order.slice(10));

  // A client from before `next_cursor` pages by time, as it did.
  expect(first.next_before).toBe(2000);
  expect((await api<Page>("GET", "/api/drafts?limit=10&before=2000")).body).toMatchObject({ drafts: [{ id: "d_oldest" }] });
  expect((await api<Page>("GET", "/api/drafts?limit=10&before=2000")).body.next_before).toBeUndefined();
});

test("a thread's draft is found behind any number of newer ones, and a cursor or time that isn't one is refused", async () => {
  const first = await api<{ thread_id: string; message: { id: string } }>("POST", "/api/send", { to: ["ann@example.net"], subject: "Old reply", text: "v1" });
  insertDraft("d_reply_old", 1000, { replyTo: first.body.message.id });
  for (let i = 1; i <= 205; i++) insertDraft(`d_n_${i}`, 1000 + i);
  const byThread = await api<Page>("GET", `/api/drafts?thread_id=${first.body.thread_id}`);
  expect(byThread.body.drafts).toMatchObject([{ id: "d_reply_old", thread_id: first.body.thread_id, reply_to_message_id: first.body.message.id }]);

  for (const cursor of ["nope", "1000", "1000.", ".d_n_1", "1000.d n", "1000.d_n_1' OR 1=1", "-1.d_n_1"]) {
    expect(await api("GET", `/api/drafts?cursor=${encodeURIComponent(cursor)}`)).toEqual({ status: 400, body: { error: "cursor must be the next_cursor of the page before" } });
  }
  expect((await api("GET", "/api/drafts?before=nope")).status).toBe(400);
});

test("the pages of one user's drafts hold none of another's, whosever cursor is given", async () => {
  const created = await api<{ user: { id?: string }; invite: { code: string } }>("POST", "/api/users", { name: "sara", mailboxes: ["sara@example.com"] });
  const sara = (await api<{ token: string }>("POST", "/api/connect", { code: created.body.invite.code }, "")).body.token;
  const saraId = (db.query("SELECT id FROM users WHERE name = 'sara'").get() as { id: string }).id;
  // All in one millisecond, the IDs of the two in turn.
  for (let i = 10; i < 40; i++) insertDraft(`d_${i}`, 2000, { user: i % 2 ? "owner" : saraId, text: i % 2 ? "mine" : "hers" });
  const ids = (odd: number) => Array.from({ length: 30 }, (_, i) => 39 - i).filter((i) => i % 2 === odd).map((i) => `d_${i}`);
  expect((await pages("limit=4")).flat()).toEqual(ids(1));
  expect((await pages("limit=4", sara)).flat()).toEqual(ids(0));

  const mine = (await api<Page>("GET", "/api/drafts?limit=4")).body;
  const hers = (await api<Page>("GET", `/api/drafts?limit=200&cursor=${mine.next_cursor}`, undefined, sara)).body;
  expect(hers.drafts.map((d) => d.id)).toEqual(ids(0).filter((id) => id < "d_33"));
  expect(hers.drafts.every((d) => d.snippet === "hers")).toBe(true);
  for (const id of ids(1)) expect(await api("GET", `/api/drafts/${id}`, undefined, sara)).toEqual({ status: 404, body: { error: "draft not found" } });
  expect((await api<{ draft: Draft }>("GET", "/api/drafts/d_39")).body.draft.text).toBe("mine");
});
