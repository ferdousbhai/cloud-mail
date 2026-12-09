import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleEmail, isAutomated } from "../src/ingest";
import { normalizeSubject } from "../src/store";
import { d1, migrate, r2, request, watchers } from "./support";

// Replies whose In-Reply-To and References are gone (some clients and forwarders drop them) join the
// conversation by its subject, the way Gmail threads them, but only a person's, and only a recent one's.

let db: Database;
let env: Env;

const TOKEN = "owner-token";
const ME = "me@example.org";
const SUPPORT = "support@example.org";
const DAY = 24 * 3_600_000;

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  db.run(`INSERT INTO mailboxes (email, name, screen, position, created_at) VALUES ('${ME}', 'Me', 1, 0, 0)`);
  db.run(`INSERT INTO mailboxes (email, name, screen, position, created_at) VALUES ('${SUPPORT}', 'Support', 0, 1, 0)`);
  env = {
    DB: d1(db),
    BUCKET: r2(),
    WATCHERS: watchers(),
    API_TOKEN: TOKEN,
    EMAIL: { send: async () => ({ messageId: `sent-${crypto.randomUUID()}@example.org` }) },
  } as unknown as Env;
});

/** Delivers a message with no In-Reply-To or References unless given; returns the thread it landed in. */
async function deliver(from: string, subject: string, headers: Record<string, string> = {}, to = ME): Promise<string> {
  const id = `<${crypto.randomUUID()}@x>`;
  const all = { From: from, To: to, Subject: subject, "Message-ID": id, ...headers };
  const raw = `${Object.entries(all).map(([k, v]) => `${k}: ${v}`).join("\r\n")}\r\n\r\nhello\r\n`;
  const envelope = from.match(/<(.+)>/)?.[1] ?? from;
  await handleEmail({ from: envelope, to, raw: new Response(raw).body, forward: async () => {} } as unknown as ForwardableEmailMessage, env);
  return (db.query("SELECT thread_id FROM messages WHERE message_id = ?").get(id) as { thread_id: string }).thread_id;
}

const approve = (email: string) => request(env, TOKEN, "POST", `/api/senders/${encodeURIComponent(email)}`, { status: "approved" });
const age = (thread: string, days: number) => db.run("UPDATE threads SET last_at = ? WHERE id = ?", [Date.now() - days * DAY, thread]);
const count = (thread: string) => (db.query("SELECT message_count AS n FROM threads WHERE id = ?").get(thread) as { n: number }).n;

test("subjects lose every Re:, Fwd:, Fw:, AW: and SV:, in any case", () => {
  expect(normalizeSubject("  Re: RE:Fwd: fw : AW: Sv:  Lunch on Friday ")).toBe("Lunch on Friday");
  expect(normalizeSubject("Re: Re: Regarding the lease")).toBe("Regarding the lease");
  expect(normalizeSubject("Re:")).toBe("");
});

test("a reply without headers joins the sender's recent conversation of the same subject", async () => {
  await approve("ann@example.net");
  const first = await deliver("Ann <ann@example.net>", "Lunch on Friday");
  expect(await deliver("Ann <ann@example.net>", "RE:  re: lunch ON friday")).toBe(first);
  expect(await deliver("ann@example.net", "Fwd: Lunch on Friday")).toBe(first);
  expect(count(first)).toBe(3);

  // A conversation you started: the person you wrote to answers without headers.
  const sent = await request(env, TOKEN, "POST", "/api/send", { to: ["Bo <bo@example.net>"], subject: "Keys for the flat", text: "Where?" });
  const ours = ((await sent.json()) as { thread_id: string }).thread_id;
  await approve("bo@example.net");
  expect(await deliver("Bo <bo@example.net>", "Re: Keys for the flat")).toBe(ours);
  // Someone copied on a message in it counts too.
  await deliver("Bo <bo@example.net>", "Re: Keys for the flat", { Cc: "Cy <cy@example.net>" });
  await approve("cy@example.net");
  expect(await deliver("cy@example.net", "Re: Keys for the flat")).toBe(ours);
});

test("not after seven quiet days, not from someone else, not to another mailbox, not on a short subject", async () => {
  await approve("ann@example.net");
  await approve("eve@example.net");
  const first = await deliver("Ann <ann@example.net>", "Lunch on Friday");
  // Someone who isn't in it starts their own, even with the same words.
  expect(await deliver("Eve <eve@example.net>", "Re: Lunch on Friday")).not.toBe(first);
  // Mail to another of your addresses starts its own.
  expect(await deliver("Ann <ann@example.net>", "Re: Lunch on Friday", {}, SUPPORT)).not.toBe(first);
  // Six days quiet still joins; eight days don't.
  age(first, 6);
  expect(await deliver("Ann <ann@example.net>", "Re: Lunch on Friday")).toBe(first);
  age(first, 8);
  const later = await deliver("Ann <ann@example.net>", "Re: Lunch on Friday");
  expect(later).not.toBe(first);
  expect(count(first)).toBe(2);

  // "Hi", "Re:" and no subject say too little.
  const hi = await deliver("Ann <ann@example.net>", "Hi");
  expect(await deliver("Ann <ann@example.net>", "Re: Hi")).not.toBe(hi);
  const none = await deliver("Ann <ann@example.net>", "");
  expect(await deliver("Ann <ann@example.net>", "")).not.toBe(none);
});

test("a list's or a machine's mail never joins by subject: this month's Invoice is not a reply to last month's", async () => {
  await approve("billing@shop.example");
  const list = { "List-Id": "<billing.shop.example>" };
  const march = await deliver("Shop <billing@shop.example>", "Invoice", list);
  expect(await deliver("Shop <billing@shop.example>", "Invoice", list)).not.toBe(march);
  for (const headers of [
    { "List-Unsubscribe": "<mailto:unsub@shop.example>" },
    { "Auto-Submitted": "auto-generated" },
    { Precedence: "bulk" },
    { Precedence: "auto_reply" },
  ]) {
    expect(await deliver("Shop <billing@shop.example>", "Re: Invoice", headers)).not.toBe(march);
  }
  // "Auto-Submitted: no" is a person's mail: it joins the newest of those.
  const person = await deliver("Shop <billing@shop.example>", "Re: Invoice", { "Auto-Submitted": "no" });
  expect(count(person)).toBe(2);
  expect(isAutomated([{ key: "auto-submitted", value: "No" }])).toBe(false);
  expect(isAutomated([{ key: "precedence", value: "first-class" }])).toBe(false);
  expect(isAutomated([{ key: "precedence", value: "list" }])).toBe(true);
});

test("the Screener still decides: a newcomer joins only their own Screener thread, a blocked sender nothing", async () => {
  // Ann is waiting in the Screener: her second message joins her first there.
  const waiting = await deliver("Ann <ann@example.net>", "Quote for the roof");
  expect(await deliver("Ann <ann@example.net>", "Re: Quote for the roof")).toBe(waiting);
  // A conversation in the Inbox she is copied on stays shut to her until she is let in.
  await approve("bo@example.net");
  const inbox = await deliver("Bo <bo@example.net>", "Garden party plans", { Cc: "ann@example.net" });
  expect(await deliver("Ann <ann@example.net>", "Re: Garden party plans")).not.toBe(inbox);
  // A blocked sender joins nothing.
  await request(env, TOKEN, "POST", "/api/senders/ann%40example.net", { status: "blocked" });
  expect(await deliver("Ann <ann@example.net>", "Re: Quote for the roof")).not.toBe(waiting);
  expect(count(inbox)).toBe(1);
});
