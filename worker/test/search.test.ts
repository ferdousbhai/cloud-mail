import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleEmail } from "../src/ingest";
import { d1, migrate, r2, request, watchers } from "./support";

let db: Database;
let env: Env;

const TOKEN = "owner-token";
const ME = "me@example.org";

type Found = { threads: { subject: string }[]; refinements?: string[]; error?: string };

async function search(params: Record<string, string>, token = TOKEN) {
  const res = await request(env, token, "GET", `/api/threads?${new URLSearchParams({ folder: "all", ...params })}`);
  const body = (await res.json()) as Found;
  return { status: res.status, body, subjects: (body.threads ?? []).map((t) => t.subject).sort() };
}

async function deliver(headers: Record<string, string>, body: string, type = "text/plain") {
  const raw = `${Object.entries({ To: ME, "Content-Type": type, ...headers }).map(([k, v]) => `${k}: ${v}`).join("\r\n")}\r\n\r\n${body}\r\n`;
  await handleEmail(
    { from: headers.From.match(/<(.+)>/)?.[1] ?? headers.From, to: ME, raw: new Response(raw).body, forward: async () => {} } as unknown as ForwardableEmailMessage,
    env,
  );
}

/** A message with one attached file. */
function withFile(text: string, filename: string, type: string) {
  return [
    "--b",
    "Content-Type: text/plain",
    "",
    text,
    "--b",
    `Content-Type: ${type}; name="${filename}"`,
    `Content-Disposition: attachment; filename="${filename}"`,
    "Content-Transfer-Encoding: base64",
    "",
    "aGVsbG8=",
    "--b--",
  ].join("\r\n");
}

beforeEach(async () => {
  db = new Database(":memory:");
  migrate(db);
  db.run(`INSERT INTO mailboxes (email, name, screen, position, created_at) VALUES ('${ME}', 'Me', 1, 0, 0)`);
  env = {
    DB: d1(db),
    BUCKET: r2(),
    WATCHERS: watchers(),
    API_TOKEN: TOKEN,
    EMAIL: { send: async () => ({ messageId: `sent-${crypto.randomUUID()}@example.org` }) },
  } as unknown as Env;

  await deliver(
    { From: "Jane Doe <jane@example.net>", Subject: "Invoice for March", "Message-ID": "<1@example.net>", Date: "Mon, 10 Mar 2025 10:00:00 +0000", "Content-Type": "multipart/mixed; boundary=b" },
    withFile("Please find the quarterly invoice attached.", "invoice-march.pdf", "application/pdf"),
  );
  await deliver(
    { From: "Jane Doe <jane@example.net>", Subject: "Lake photos", "Message-ID": "<2@example.net>", Date: "Tue, 03 Feb 2026 10:00:00 +0000", "Content-Type": "multipart/mixed; boundary=b" },
    withFile("The lake at dawn, as promised.", "lake.JPG", "application/octet-stream"),
  );
  await deliver(
    { From: "Bob <bob@example.com>", Cc: "Carol Chen <carol@example.net>", Subject: "Lunch on Friday", "Message-ID": "<3@example.com>", Date: "Wed, 04 Feb 2026 10:00:00 +0000" },
    "Shall we invoice the client after lunch? Not the quarterly one.",
  );
  await request(env, TOKEN, "POST", "/api/senders/jane%40example.net", { status: "approved" });
  await request(env, TOKEN, "POST", "/api/send", { to: ["dana@example.com"], subject: "Trip plan", text: "Here is the plan for the lake trip." });
});

test("words alone answer as before, with no refinements named", async () => {
  const r = await search({ q: "invoice" });
  expect(r.subjects).toEqual(["Invoice for March", "Lunch on Friday"]);
  expect(r.body.refinements).toBeUndefined();
});

test("each refinement narrows the search, and is named in the answer", async () => {
  const from = await search({ from: "JANE@example" });
  expect(from.subjects).toEqual(["Invoice for March", "Lake photos"]);
  expect(from.body.refinements).toEqual(["from"]);
  expect((await search({ from: "doe", q: "invoice" })).subjects).toEqual(["Invoice for March"]);

  expect((await search({ to: "carol" })).subjects).toEqual(["Lunch on Friday"]);
  expect((await search({ to: "dana@example.com" })).subjects).toEqual(["Trip plan"]);

  // In the subject only: "invoice" is in the lunch message's body.
  expect((await search({ subject: "invoice" })).subjects).toEqual(["Invoice for March"]);
  expect((await search({ exact: "the quarterly invoice" })).subjects).toEqual(["Invoice for March"]);
  expect((await search({ exact: "invoice quarterly" })).subjects).toEqual([]);
  expect((await search({ any: "dawn lunch" })).subjects).toEqual(["Lake photos", "Lunch on Friday"]);
  expect((await search({ q: "invoice", none: "lunch" })).subjects).toEqual(["Invoice for March"]);
  // Words to leave out are enough to search by.
  expect((await search({ none: "lake invoice" })).subjects).toEqual([]);
  expect((await search({ none: "lake" })).subjects).toEqual(["Invoice for March", "Lunch on Friday"]);

  const y2026 = Date.UTC(2026, 0, 1);
  expect((await search({ from: "jane", date_before: String(y2026) })).subjects).toEqual(["Invoice for March"]);
  expect((await search({ from: "jane", date_since: String(y2026 - 1) })).subjects).toEqual(["Lake photos"]);
  const dated = await search({ date_since: String(y2026 - 1), date_before: String(Date.UTC(2026, 1, 4)) });
  expect(dated.subjects).toEqual(["Lake photos"]);
  expect(dated.body.refinements).toEqual(["date_since", "date_before"]);
});

test("a folder and a kind of attachment", async () => {
  // Bob is not screened in: his mail waits in the Screener, which --in inbox leaves out.
  expect((await search({ in: "inbox" })).subjects).toEqual(["Invoice for March", "Lake photos"]);
  // A thread you started is filed in the Archive, as its listing shows it.
  expect((await search({ in: "archive" })).subjects).toEqual(["Trip plan"]);
  expect((await search({ in: "sent" })).subjects).toEqual(["Trip plan"]);
  expect((await search({ in: "sent", q: "lake" })).subjects).toEqual(["Trip plan"]);

  expect((await search({ attachment: "any" })).subjects).toEqual(["Invoice for March", "Lake photos"]);
  expect((await search({ attachment: "pdfs" })).subjects).toEqual(["Invoice for March"]);
  // By its name, where the type says nothing.
  expect((await search({ attachment: "images" })).subjects).toEqual(["Lake photos"]);
  expect((await search({ attachment: "spreadsheets" })).subjects).toEqual([]);
});

test("a value that isn't one is refused, not ignored", async () => {
  for (const params of [{ in: "trash" }, { attachment: "fonts" }, { date_since: "yesterday" }]) {
    const r = await search(params);
    expect(r.status).toBe(400);
    expect(r.body.error).toBeString();
  }
});

test("a refined search is still only the caller's own mail", async () => {
  const created = (await (await request(env, TOKEN, "POST", "/api/users", { name: "sara", mailboxes: ["sara@example.org"] })).json()) as { invite: { code: string } };
  const connected = (await (await request(env, "", "POST", "/api/connect", { code: created.invite.code })).json()) as { token: string };
  expect((await search({ from: "jane" }, connected.token)).subjects).toEqual([]);
  expect((await search({ none: "nothing" }, connected.token)).subjects).toEqual([]);
});
