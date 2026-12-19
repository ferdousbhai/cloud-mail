import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleEmail, isAutomated } from "../src/ingest";
import { normalizeSubject } from "../src/store";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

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
  addMailbox(db, ME, { name: "Me" });
  addMailbox(db, SUPPORT, { name: "Support", screen: false, position: 1 });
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
  const id = headers["Message-ID"] ?? `<${crypto.randomUUID()}@x>`;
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

test("verified same-org replies to a sent Message-ID join that thread in Inbox", async () => {
  const sendRes = await request(env, TOKEN, "POST", "/api/send", {
    to: ["contact@acme.co"],
    cc: ["team@partner.co.uk"],
    subject: "Partnership proposal",
    text: "Interested?",
  });
  const sent = (await sendRes.json()) as { thread_id: string; message: { message_id: string } };
  const threadRow = (id: string) =>
    db.query("SELECT folder, unread, message_count FROM threads WHERE id = ?").get(id) as {
      folder: string;
      unread: number;
      message_count: number;
    };
  expect(threadRow(sent.thread_id)).toEqual({ folder: "archive", unread: 0, message_count: 1 });

  // Colleague OOO auto-reply from a different address on the same org domain, DKIM-verified.
  const oooId = "<ooo@acme.co>";
  const oooThread = await deliver("Alex Chen <alex.chen@acme.co>", "Automatic reply: Partnership proposal", {
    "Message-ID": oooId,
    "In-Reply-To": sent.message.message_id,
    References: sent.message.message_id,
    "Auto-Submitted": "auto-generated",
    "Authentication-Results": "mx.cloudflare.net; dkim=pass header.d=acme.co; dmarc=none",
  });
  expect(oooThread).toBe(sent.thread_id);
  expect(threadRow(sent.thread_id)).toEqual({ folder: "inbox", unread: 1, message_count: 2 });

  // Follow-up from a subdomain or another colleague referencing the sent Message-ID joins too, even after archiving.
  await request(env, TOKEN, "POST", `/api/threads/${sent.thread_id}/move`, { folder: "archive" });
  expect(
    await deliver("Morgan <morgan@mail.acme.co>", "Re: Partnership proposal", {
      "In-Reply-To": oooId,
      References: `${sent.message.message_id} ${oooId}`,
      "Authentication-Results": "mx.cloudflare.net; dkim=pass header.d=mail.acme.co; dmarc=none",
    }),
  ).toBe(sent.thread_id);
  expect(threadRow(sent.thread_id)).toEqual({ folder: "inbox", unread: 1, message_count: 3 });

  // Same-org reply matching a Cc recipient works too.
  expect(
    await deliver("Sam <sam@partner.co.uk>", "Re: Partnership proposal", {
      "In-Reply-To": sent.message.message_id,
      "Authentication-Results": "mx.cloudflare.net; dmarc=pass header.from=partner.co.uk",
    }),
  ).toBe(sent.thread_id);
  expect(count(sent.thread_id)).toBe(4);

  // None of those replying addresses were auto-approved or left pending, so unrelated new mail still hits the Screener.
  const senderRow = (email: string) => db.query("SELECT status FROM senders WHERE user_id = 'owner' AND email = ?").get(email);
  expect(senderRow("alex.chen@acme.co")).toBeNull();
  const unrelated = await deliver("Alex Chen <alex.chen@acme.co>", "Completely new pitch", {
    "Authentication-Results": "mx.cloudflare.net; dkim=pass header.d=acme.co; dmarc=none",
  });
  expect(unrelated).not.toBe(sent.thread_id);
  expect(threadRow(unrelated).folder).toBe("screener");

  // Even when a sender already has an unrelated pending Screener thread, a verified reply to a sent message still joins Inbox.
  expect(
    await deliver("Alex Chen <alex.chen@acme.co>", "Re: Partnership proposal", {
      "In-Reply-To": sent.message.message_id,
      "Authentication-Results": "mx.cloudflare.net; dkim=pass header.d=acme.co; dmarc=none",
    }),
  ).toBe(sent.thread_id);
  expect(threadRow(unrelated).folder).toBe("screener");
});

test("same-org reply bypass stays closed to unverified, blocked, other-org, unreferenced, or incoming-only mail", async () => {
  const sendRes = await request(env, TOKEN, "POST", "/api/send", {
    to: ["contact@acme.co", "team@target.github.io"],
    cc: [ME],
    subject: "Partnership proposal",
    text: "Interested?",
  });
  const sent = (await sendRes.json()) as { thread_id: string; message: { message_id: string } };
  const folderOf = (id: string) => (db.query("SELECT folder FROM threads WHERE id = ?").get(id) as { folder: string }).folder;

  // Unverified (DMARC fail or no aligned DKIM/SPF) stays in Screener.
  const dmarcFail = await deliver("alex@acme.co", "Re: Partnership proposal", {
    "In-Reply-To": sent.message.message_id,
    "Authentication-Results": "mx.cloudflare.net; dmarc=fail header.from=acme.co",
  });
  expect(dmarcFail).not.toBe(sent.thread_id);
  expect(folderOf(dmarcFail)).toBe("screener");

  const unaligned = await deliver("alex@acme.co", "Re: Partnership proposal", {
    "In-Reply-To": sent.message.message_id,
    "Authentication-Results": "mx.cloudflare.net; dkim=pass header.d=attacker.com; dmarc=none",
  });
  expect(unaligned).not.toBe(sent.thread_id);
  expect(folderOf(unaligned)).toBe("screener");

  // Explicitly blocked same-org sender stays Blocked.
  await request(env, TOKEN, "POST", "/api/senders/blocked%40acme.co", { status: "blocked" });
  const blocked = await deliver("blocked@acme.co", "Re: Partnership proposal", {
    "In-Reply-To": sent.message.message_id,
    "Authentication-Results": "mx.cloudflare.net; dmarc=pass header.from=acme.co",
  });
  expect(blocked).not.toBe(sent.thread_id);
  expect(folderOf(blocked)).toBe("blocked");

  // Different org domain or separate site on a shared private-suffix host stays in Screener.
  const otherOrg = await deliver("stranger@other.co", "Re: Partnership proposal", {
    "In-Reply-To": sent.message.message_id,
    "Authentication-Results": "mx.cloudflare.net; dmarc=pass header.from=other.co",
  });
  expect(otherOrg).not.toBe(sent.thread_id);
  expect(folderOf(otherOrg)).toBe("screener");

  const otherSite = await deliver("evil@attacker.github.io", "Re: Partnership proposal", {
    "In-Reply-To": sent.message.message_id,
    "Authentication-Results": "mx.cloudflare.net; dmarc=pass header.from=attacker.github.io",
  });
  expect(otherSite).not.toBe(sent.thread_id);
  expect(folderOf(otherSite)).toBe("screener");

  // Own mailbox CC'd on the sent message does not let unknown senders on your own domain bypass the Screener.
  const ownDomainStranger = await deliver("stranger@example.org", "Re: Partnership proposal", {
    "In-Reply-To": sent.message.message_id,
    "Authentication-Results": "mx.cloudflare.net; dmarc=pass header.from=example.org",
  });
  expect(ownDomainStranger).not.toBe(sent.thread_id);
  expect(folderOf(ownDomainStranger)).toBe("screener");

  // Same-org reply without In-Reply-To/References (subject-only) stays in Screener.
  const noHeaders = await deliver("colleague@acme.co", "Re: Partnership proposal", {
    "Authentication-Results": "mx.cloudflare.net; dmarc=pass header.from=acme.co",
  });
  expect(noHeaders).not.toBe(sent.thread_id);
  expect(folderOf(noHeaders)).toBe("screener");

  // Blocking the original recipient revokes same-org reply bypass on that sent message.
  await request(env, TOKEN, "POST", "/api/senders/contact%40acme.co", { status: "blocked" });
  const afterBlock = await deliver("morgan@acme.co", "Re: Partnership proposal", {
    "In-Reply-To": sent.message.message_id,
    "Authentication-Results": "mx.cloudflare.net; dmarc=pass header.from=acme.co",
  });
  expect(afterBlock).not.toBe(sent.thread_id);
  expect(folderOf(afterBlock)).toBe("screener");

  // Quoting an incoming message's Message-ID (not one you sent) stays in Screener even for same-org verified mail.
  await approve("alice@widgets.co");
  const incomingId = "<in-1@widgets.co>";
  const incomingThread = await deliver("alice@widgets.co", "Quarterly update", {
    "Message-ID": incomingId,
    "Authentication-Results": "mx.cloudflare.net; dmarc=pass header.from=widgets.co",
  });
  const colleagueOnIncoming = await deliver("bob@widgets.co", "Re: Quarterly update", {
    "In-Reply-To": incomingId,
    "Authentication-Results": "mx.cloudflare.net; dmarc=pass header.from=widgets.co",
  });
  expect(colleagueOnIncoming).not.toBe(incomingThread);
  expect(folderOf(colleagueOnIncoming)).toBe("screener");
});
