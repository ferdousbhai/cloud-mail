import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleEmail } from "../src/ingest";
import { NOTICE } from "../src/watchers";
import type { FakeSocket } from "./runtime";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

// Shared mailboxes: one address, several members, each with their own copy of its mail.

let db: Database;
let env: Env;
let ns: ReturnType<typeof watchers>;
let forwarded: { to: string; envelope: string }[];
let sent: Record<string, unknown>[];
let delivered = 0;

const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const SUPPORT = "support@example.org";
const SARA = "sara@example.net";
const BOB = "bob@example.net";

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  addMailbox(db, ME, { name: "Me" });
  addMailbox(db, SUPPORT, { name: "Example Support", position: 1 });
  ns = watchers();
  forwarded = [];
  sent = [];
  delivered = 0;
  env = {
    DB: d1(db),
    BUCKET: r2(),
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

async function api<T = Record<string, unknown>>(token: string, method: string, path: string, body?: unknown) {
  const res = await request(env, token, method, path, body);
  return { status: res.status, body: (await res.json()) as T };
}

/** Delivers a message as Email Routing would, once per recipient mailbox. */
async function deliver(to: string, headers: Record<string, string>, text = "hello") {
  // Distinct one-second timestamps so messages delivered in the same millisecond keep their arrival order.
  const all = "Date" in headers ? headers : { ...headers, Date: new Date(Date.now() - 60_000 + ++delivered * 1000).toUTCString() };
  const raw = `${Object.entries(all).map(([k, v]) => `${k}: ${v}`).join("\r\n")}\r\n\r\n${text}\r\n`;
  await handleEmail(
    {
      from: headers.From.match(/<(.+)>/)?.[1] ?? headers.From,
      to,
      raw: new Response(raw).body,
      forward: async (dest: string) => void forwarded.push({ to: dest, envelope: to }),
    } as unknown as ForwardableEmailMessage,
    env,
  );
}

/** Invites someone with a mailbox of their own; their token. */
async function invite(name: string, mailbox: string): Promise<string> {
  const created = await api<{ invite: { code: string } }>(OWNER_TOKEN, "POST", "/api/users", { name, mailboxes: [mailbox] });
  expect(created.status).toBe(200);
  return (await api<{ token: string }>("", "POST", "/api/connect", { code: created.body.invite.code })).body.token;
}

const share = (email: string, user: string) => api<{ mailbox: { members: string[] } }>(OWNER_TOKEN, "POST", `/api/mailboxes/${encodeURIComponent(email)}/members`, { user });
const unshare = (email: string, user: string) => api(OWNER_TOKEN, "DELETE", `/api/mailboxes/${encodeURIComponent(email)}/members/${user}`);

type Threads = { threads: { id: string; subject: string; folder: string; unread: boolean; message_count: number }[] };
const threads = async (token: string, query = "folder=all") => (await api<Threads>(token, "GET", `/api/threads?${query}`)).body.threads;

test("the migration makes each mailbox's one user its member", () => {
  const old = new Database(":memory:");
  migrate(old, { until: "0013" });
  old.run("INSERT INTO users (id, name, role, created_at) VALUES ('u_1', 'sara', 'user', 1)");
  old.run("INSERT INTO mailboxes (email, name, screen, position, created_at) VALUES ('a@x.org', 'A', 1, 0, 5)");
  old.run("INSERT INTO mailboxes (email, name, screen, position, user_id, created_at) VALUES ('b@x.org', 'B', 1, 2, 'u_1', 6)");
  migrate(old, { from: "0013" });
  expect(old.query("SELECT email, user_id, position, created_at FROM mailbox_members ORDER BY email").all()).toEqual([
    { email: "a@x.org", user_id: "owner", position: 0, created_at: 5 },
    { email: "b@x.org", user_id: "u_1", position: 2, created_at: 6 },
  ]);
});

test("only the admin shares a mailbox; each member is listed, and the last one stays", async () => {
  const sara = await invite("sara", SARA);
  expect((await api(sara, "POST", `/api/mailboxes/${encodeURIComponent(SUPPORT)}/members`, { user: "sara" })).status).toBe(403);
  expect((await share(SUPPORT, "nobody")).status).toBe(404);
  expect((await share("nope@example.org", "sara")).body).toEqual({ error: "no mailbox nope@example.org" });

  const shared = await share(SUPPORT, "sara");
  expect(shared.status).toBe(200);
  expect(shared.body.mailbox.members).toEqual(["owner", "sara"]);
  // Again changes nothing.
  expect((await share(SUPPORT, "sara")).body.mailbox.members).toEqual(["owner", "sara"]);

  // Each member lists it among their own, after their own; the admin sees every mailbox once, with its members.
  const hers = (await api<{ mailboxes: { email: string; members: string[]; position: number }[] }>(sara, "GET", "/api/mailboxes")).body.mailboxes;
  expect(hers.map(({ email, members, position }) => ({ email, members, position }))).toEqual([
    { email: SARA, members: ["sara"], position: 0 },
    { email: SUPPORT, members: ["owner", "sara"], position: 1 },
  ]);
  const all = (await api<{ mailboxes: { email: string; members: string[]; user: string }[] }>(OWNER_TOKEN, "GET", "/api/mailboxes?all=1")).body.mailboxes;
  expect(all.find((m) => m.email === SUPPORT)).toMatchObject({ user: "owner", members: ["owner", "sara"] });
  expect((await api<{ identities: { email: string }[] }>(sara, "GET", "/api/identities")).body.identities.map((i) => i.email)).toEqual([SARA, SUPPORT]);
  const users = (await api<{ users: { name: string; mailboxes: string[] }[] }>(OWNER_TOKEN, "GET", "/api/users")).body.users;
  expect(users.map(({ name, mailboxes }) => ({ name, mailboxes }))).toEqual([
    { name: "owner", mailboxes: [ME, SUPPORT] },
    { name: "sara", mailboxes: [SARA, SUPPORT] },
  ]);

  expect((await api(sara, "DELETE", `/api/mailboxes/${encodeURIComponent(SUPPORT)}/members/owner`)).status).toBe(403);
  expect((await unshare(SUPPORT, "owner")).status).toBe(200);
  const last = await unshare(SUPPORT, "sara");
  expect(last.status).toBe(409);
  expect(last.body.error).toContain("last member");
  expect((await unshare(SUPPORT, "owner")).status).toBe(404);
  expect(db.query("SELECT user_id FROM mailbox_members WHERE email = ?").all(SUPPORT)).toEqual([{ user_id: (db.query("SELECT id FROM users WHERE name = 'sara'").get() as { id: string }).id }]);
});

test("mail to a shared mailbox is each member's own: Screener, read state, labels and stars apart", async () => {
  const sara = await invite("sara", SARA);
  const bob = await invite("bob", BOB);
  await share(SUPPORT, "sara");
  await deliver(SUPPORT, { From: "Ann <ann@example.com>", To: SUPPORT, Subject: "Help", "Message-ID": "<help@example.com>" }, "my order");

  const mine = await threads(OWNER_TOKEN, "folder=screener");
  const saras = await threads(sara, "folder=screener");
  expect(mine.map((t) => t.subject)).toEqual(["Help"]);
  expect(saras.map((t) => t.subject)).toEqual(["Help"]);
  expect(mine[0].id).not.toBe(saras[0].id);
  // Its own raw mail and rows for each.
  expect(db.query("SELECT COUNT(DISTINCT raw_key) AS n FROM messages WHERE message_id = '<help@example.com>'").get()).toEqual({ n: 2 });

  // Someone who isn't a member sees none of it, here or anywhere.
  expect(await threads(bob)).toEqual([]);
  expect((await api(bob, "GET", `/api/threads/${saras[0].id}`)).status).toBe(404);
  expect((await api(bob, "GET", `/api/threads/${mine[0].id}`)).status).toBe(404);
  expect((await api<Threads>(bob, "GET", "/api/threads?q=order")).body.threads).toEqual([]);
  expect((await api<{ mailboxes: { email: string }[] }>(bob, "GET", "/api/mailboxes")).body.mailboxes.map((m) => m.email)).toEqual([BOB]);
  expect((await api(bob, "POST", "/api/send", { from: SUPPORT, to: "ann@example.com", text: "hi" })).status).toBe(400);
  expect((await api(sara, "GET", `/api/threads/${mine[0].id}`)).status).toBe(404);

  // Sara lets Ann in, stars and labels her copy and reads it; the owner's copy waits in the Screener, unread.
  await api(sara, "POST", "/api/senders/ann%40example.com", { status: "approved" });
  await api(sara, "POST", `/api/threads/${saras[0].id}/read`, { unread: false });
  await api(sara, "POST", `/api/threads/${saras[0].id}/star`, { starred: true });
  await api(sara, "POST", "/api/labels", { name: "Orders" });
  await api(sara, "POST", `/api/threads/${saras[0].id}/labels`, { add: ["Orders"] });
  expect((await threads(sara, "folder=inbox"))[0]).toMatchObject({ id: saras[0].id, unread: false });
  expect(await threads(OWNER_TOKEN, "folder=screener")).toEqual([expect.objectContaining({ id: mine[0].id, unread: true })]);
  const ownerThread = (await api<{ thread: { starred: boolean; labels: unknown[] } }>(OWNER_TOKEN, "GET", `/api/threads/${mine[0].id}`)).body.thread;
  expect(ownerThread).toMatchObject({ starred: false, labels: [] });
});

test("every member's watchers hear of mail to a shared mailbox, and each member's copy-to address gets it", async () => {
  const sara = await invite("sara", SARA);
  await share(SUPPORT, "sara");
  await api(sara, "PATCH", "/api/settings", { forward_to: "sara@old.example" });
  await api(OWNER_TOKEN, "PATCH", "/api/settings", { forward_to: "me@old.example" });
  const open = async (token: string) =>
    ((await request(env, token, "GET", "/api/watch", undefined, { upgrade: "websocket" })) as Response & { webSocket: FakeSocket }).webSocket;
  const mine = await open(OWNER_TOKEN);
  const hers = await open(sara);
  await deliver(SUPPORT, { From: "ann@example.com", To: SUPPORT, Subject: "s" });
  expect(mine.received).toEqual([NOTICE]);
  expect(hers.received).toEqual([NOTICE]);
  expect(forwarded.sort((a, b) => a.to.localeCompare(b.to))).toEqual([
    { to: "me@old.example", envelope: SUPPORT },
    { to: "sara@old.example", envelope: SUPPORT },
  ]);
});

test("any member sends from a shared mailbox, and the others keep the answer in their own copy of the thread", async () => {
  const sara = await invite("sara", SARA);
  await share(SUPPORT, "sara");
  await api(OWNER_TOKEN, "PUT", `/api/mailboxes/${encodeURIComponent(SUPPORT)}`, { screen: false });
  await deliver(SUPPORT, { From: "Ann <ann@example.com>", To: SUPPORT, Subject: "Order 7", "Message-ID": "<o7@example.com>" });
  const [mine] = await threads(OWNER_TOKEN, "folder=inbox");
  const [hers] = await threads(sara, "folder=inbox");

  // Sara answers; the owner sees it in their own thread, still unread for them.
  const { body: detail } = await api<{ messages: { id: string }[] }>(sara, "GET", `/api/threads/${hers.id}`);
  const reply = await api<{ thread_id: string }>(sara, "POST", "/api/send", {
    from: SUPPORT,
    to: "ann@example.com",
    subject: "Re: Order 7",
    text: "On its way.",
    reply_to_message_id: detail.messages[0].id,
  });
  expect(reply.status).toBe(200);
  expect(reply.body.thread_id).toBe(hers.id);
  expect(sent[0].from).toEqual({ email: SUPPORT, name: "Example Support" });
  const ownerSide = await api<{ thread: { message_count: number; unread: boolean }; messages: { outgoing: boolean; text: string; from: { email: string } }[] }>(
    OWNER_TOKEN,
    "GET",
    `/api/threads/${mine.id}`,
  );
  expect(ownerSide.body.thread).toMatchObject({ message_count: 2, unread: true });
  expect(ownerSide.body.messages.at(-1)).toMatchObject({ outgoing: true, text: "On its way.", from: { email: SUPPORT } });

  // A new conversation from it goes in every member's Sent, and the answer to it threads for each of them.
  await api(OWNER_TOKEN, "POST", "/api/send", { from: SUPPORT, to: "Dan <dan@example.com>", subject: "Your refund", text: "Sent today." });
  for (const token of [OWNER_TOKEN, sara]) {
    expect((await threads(token, "folder=sent")).map((t) => t.subject)).toContain("Your refund");
  }
  const outgoing = db.query("SELECT message_id FROM messages WHERE subject = 'Your refund' LIMIT 1").get() as { message_id: string };
  await deliver(SUPPORT, { From: "dan@example.com", To: SUPPORT, Subject: "Re: Your refund", "Message-ID": "<d@example.com>", "In-Reply-To": outgoing.message_id });
  for (const token of [OWNER_TOKEN, sara]) {
    const refund = (await threads(token)).find((t) => t.subject === "Your refund");
    expect(refund).toMatchObject({ message_count: 2, folder: "inbox" });
  }
  // Writing to Dan screened him in for the owner, who wrote; Sara's Screener is hers alone to decide.
  const senders = async (token: string, status: string) =>
    (await api<{ senders: { email: string }[] }>(token, "GET", `/api/senders?status=${status}`)).body.senders.map((s) => s.email);
  expect(await senders(OWNER_TOKEN, "approved")).toContain("dan@example.com");
  expect(await senders(sara, "approved")).not.toContain("dan@example.com");
  // So one member's mail lets no one past another's Screener: not someone waiting there, nor someone she blocked.
  await deliver(SARA, { From: "Gil <gil@example.com>", To: SARA, Subject: "Hello Sara", "Message-ID": "<g1@example.com>" });
  await api(sara, "POST", "/api/senders/eve%40example.com", { status: "blocked" });
  await api(OWNER_TOKEN, "POST", "/api/send", { from: SUPPORT, to: ["gil@example.com", "eve@example.com"], text: "Hello" });
  expect(await senders(sara, "pending")).toEqual(["gil@example.com"]);
  expect(await senders(sara, "blocked")).toEqual(["eve@example.com"]);
  await deliver(SARA, { From: "Gil <gil@example.com>", To: SARA, Subject: "Hello again", "Message-ID": "<g2@example.com>" });
  expect((await threads(sara, "folder=screener")).map((t) => t.subject)).toEqual(["Hello again", "Hello Sara"]);

  // Sent from a mailbox that isn't shared, it stays the sender's.
  await api(OWNER_TOKEN, "POST", "/api/send", { from: ME, to: "fay@example.com", subject: "Private", text: "Just us." });
  expect((await threads(sara, "folder=sent")).map((t) => t.subject)).not.toContain("Private");
});

test("same-org reply to a shared mailbox send bypasses only the sender's Screener", async () => {
  const sara = await invite("sara", SARA);
  await share(SUPPORT, "sara");
  // SUPPORT is screened by default; owner emails contact@acme.co, Sara has not approved contact@acme.co.
  const sent = (
    await api<{ thread_id: string; message: { message_id: string } }>(OWNER_TOKEN, "POST", "/api/send", {
      from: SUPPORT,
      to: "contact@acme.co",
      subject: "Partnership",
      text: "Hello",
    })
  ).body;
  await deliver(SUPPORT, {
    From: "Alex <alex@acme.co>",
    To: SUPPORT,
    Subject: "Automatic reply: Partnership",
    "Message-ID": "<ooo@acme.co>",
    "In-Reply-To": sent.message.message_id,
    "Authentication-Results": "mx.cloudflare.net; dkim=pass header.d=acme.co; dmarc=none",
  });
  // Owner gets Alex's reply in the sent thread in Inbox; Sara's Screener still holds it.
  expect((await threads(OWNER_TOKEN, "folder=inbox")).find((t) => t.id === sent.thread_id)).toMatchObject({
    message_count: 2,
    folder: "inbox",
  });
  expect((await threads(OWNER_TOKEN, "folder=screener")).map((t) => t.subject)).toEqual([]);
  expect((await threads(sara, "folder=screener")).map((t) => t.subject)).toEqual(["Automatic reply: Partnership"]);
  expect((await threads(sara, "folder=inbox")).map((t) => t.subject)).toEqual([]);
});

test("a reply that lost its headers joins each member's own thread by its subject", async () => {
  const sara = await invite("sara", SARA);
  await share(SUPPORT, "sara");
  await api(OWNER_TOKEN, "PUT", `/api/mailboxes/${encodeURIComponent(SUPPORT)}`, { screen: false });
  await deliver(SUPPORT, { From: "Ann <ann@example.com>", To: SUPPORT, Subject: "Broken heater", "Message-ID": "<h1@example.com>" });
  await deliver(SUPPORT, { From: "Ann <ann@example.com>", To: SUPPORT, Subject: "RE: Broken heater", "Message-ID": "<h2@example.com>" }, "still cold");
  for (const token of [OWNER_TOKEN, sara]) {
    expect((await threads(token)).map((t) => [t.subject, t.message_count])).toEqual([["Broken heater", 2]]);
  }
});

test("a shared mailbox's reply notes are every member's, and only the admin changes them", async () => {
  const sara = await invite("sara", SARA);
  await share(SUPPORT, "sara");
  const path = `/api/mailboxes/${encodeURIComponent(SUPPORT)}`;
  expect((await api(sara, "PUT", path, { reply_notes: "Be curt." })).status).toBe(403);
  expect((await api(OWNER_TOKEN, "PUT", path, { reply_notes: "Warm and brief." })).status).toBe(200);
  await deliver(SUPPORT, { From: "ann@example.com", To: SUPPORT, Subject: "Hello there" });
  const [hers] = await threads(sara, "folder=screener");
  expect((await api<{ reply_notes: string }>(sara, "GET", `/api/threads/${hers.id}`)).body.reply_notes).toBe("Warm and brief.");
  // Taken off it, she no longer reads them, though the thread stays hers.
  await unshare(SUPPORT, "sara");
  expect((await api<{ reply_notes: string }>(sara, "GET", `/api/threads/${hers.id}`)).body.reply_notes).toBe("");
});

test("taken off a shared mailbox, a member keeps what they had and gets nothing new", async () => {
  const sara = await invite("sara", SARA);
  await share(SUPPORT, "sara");
  await deliver(SUPPORT, { From: "ann@example.com", To: SUPPORT, Subject: "Before" });
  await unshare(SUPPORT, "sara");
  await deliver(SUPPORT, { From: "ann@example.com", To: SUPPORT, Subject: "After" });
  expect((await threads(sara, "folder=screener")).map((t) => t.subject)).toEqual(["Before"]);
  expect((await threads(OWNER_TOKEN, "folder=screener")).map((t) => t.subject).sort()).toEqual(["After", "Before"]);
  expect((await api(sara, "POST", "/api/send", { from: SUPPORT, to: "ann@example.com", text: "hi" })).status).toBe(400);
});

test("a shared mailbox is not given away, and only the admin names it or changes its screening", async () => {
  const sara = await invite("sara", SARA);
  await invite("bob", BOB);
  await share(SUPPORT, "sara");
  expect((await api(OWNER_TOKEN, "PUT", `/api/mailboxes/${encodeURIComponent(SUPPORT)}`, { user: "bob" })).status).toBe(409);
  expect((await api(OWNER_TOKEN, "POST", "/api/users", { name: "bob", mailboxes: [SUPPORT] })).status).toBe(409);
  expect((await api(sara, "PUT", `/api/mailboxes/${encodeURIComponent(SUPPORT)}`, { screen: false })).status).toBe(403);
  expect((await api(sara, "PUT", `/api/mailboxes/${encodeURIComponent(SUPPORT)}`, { name: "Help" })).status).toBe(403);
  // Each member orders their own list.
  expect((await api(sara, "PUT", `/api/mailboxes/${encodeURIComponent(SUPPORT)}`, { position: -1 })).status).toBe(200);
  expect((await api<{ identities: { email: string }[] }>(sara, "GET", "/api/identities")).body.identities[0].email).toBe(SUPPORT);
  expect((await api<{ identities: { email: string }[] }>(OWNER_TOKEN, "GET", "/api/identities")).body.identities[0].email).toBe(ME);
  // Giving a mailbox with one member still moves it, as before.
  expect((await api<{ mailbox: { members: string[] } }>(OWNER_TOKEN, "PUT", `/api/mailboxes/${encodeURIComponent(ME)}`, { user: "bob" })).body.mailbox.members).toEqual(["bob"]);
});

test("purging a member keeps a mailbox others share, and removing it removes it for everyone", async () => {
  const sara = await invite("sara", SARA);
  await share(SUPPORT, "sara");
  await api(OWNER_TOKEN, "DELETE", "/api/users/sara?purge=1");
  expect((await api(sara, "GET", "/api/me")).status).toBe(401);
  expect(db.query("SELECT email FROM mailboxes ORDER BY email").all()).toEqual([{ email: ME }, { email: SUPPORT }]);
  expect(db.query("SELECT email, user_id FROM mailbox_members ORDER BY email").all()).toEqual([
    { email: ME, user_id: "owner" },
    { email: SUPPORT, user_id: "owner" },
  ]);
  await invite("bob", BOB);
  await share(SUPPORT, "bob");
  expect((await api(OWNER_TOKEN, "DELETE", `/api/mailboxes/${encodeURIComponent(SUPPORT)}`)).status).toBe(200);
  expect(db.query("SELECT COUNT(*) AS n FROM mailbox_members WHERE email = ?").get(SUPPORT)).toEqual({ n: 0 });
});
