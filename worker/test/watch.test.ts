import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleApi } from "../src/api";
import { handleEmail } from "../src/ingest";
import { NOTICE } from "../src/watchers";
import type { FakeSocket } from "./runtime";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

let db: Database;
let env: Env;
let ns: ReturnType<typeof watchers>;

const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const SARA = "sara@saraadolfsen.com";

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  addMailbox(db, ME, { name: "Me" });
  ns = watchers();
  env = {
    DB: d1(db),
    BUCKET: r2(),
    WATCHERS: ns,
    API_TOKEN: OWNER_TOKEN,
    EMAIL: { send: async () => ({ messageId: `sent-${crypto.randomUUID()}@example.org` }) },
  } as unknown as Env;
});

async function api<T = Record<string, unknown>>(token: string, method: string, path: string, body?: unknown) {
  const res = await request(env, token, method, path, body);
  return { status: res.status, body: (await res.json()) as T };
}

/** Opens `GET /api/watch` as `token`: the socket on success, the status otherwise. */
async function watch(token: string, headers: Record<string, string> = { upgrade: "websocket" }): Promise<FakeSocket | number> {
  const res = await request(env, token, "GET", "/api/watch?machine=forged", undefined, headers);
  return res.status === 101 ? ((res as Response & { webSocket: FakeSocket }).webSocket as FakeSocket) : res.status;
}

async function deliver(to: string, from: string, subject: string) {
  const raw = `From: ${from}\r\nTo: ${to}\r\nSubject: ${subject}\r\nMessage-ID: <${crypto.randomUUID()}@x>\r\n\r\nhello\r\n`;
  await handleEmail({ from, to, raw: new Response(raw).body, forward: async () => {} } as unknown as ForwardableEmailMessage, env);
}

async function inviteSara(): Promise<string> {
  const created = await api<{ invite: { code: string } }>(OWNER_TOKEN, "POST", "/api/users", { name: "sara", mailboxes: [SARA] });
  return (await api<{ token: string }>("", "POST", "/api/connect", { code: created.body.invite.code })).body.token;
}

test("a stored mail tells its user's watchers at once, and nobody else's", async () => {
  const sara = await inviteSara();
  const mine = (await watch(OWNER_TOKEN)) as FakeSocket;
  const hers = (await watch(sara)) as FakeSocket;
  expect(typeof mine).toBe("object");
  expect(typeof hers).toBe("object");

  await deliver(SARA, "friend@example.net", "For Sara");
  expect(hers.received).toEqual([NOTICE]);
  expect(mine.received).toEqual([]);

  await deliver(ME, "friend@example.net", "For me");
  expect(mine.received).toEqual([NOTICE]);
  expect(hers.received).toEqual([NOTICE]);
  // The notice carries nothing of the mail; the watcher reads it with its own token.
  expect(NOTICE).toBe(JSON.stringify({ event: "changed" }));
});

test("sending tells your own watchers, as your reply moves the thread", async () => {
  await api(OWNER_TOKEN, "PUT", `/api/mailboxes/${encodeURIComponent(ME)}`, { name: "Me" });
  const mine = (await watch(OWNER_TOKEN)) as FakeSocket;
  const sent = await api(OWNER_TOKEN, "POST", "/api/send", { from: ME, to: ["a@example.net"], subject: "Hi", text: "Hello" });
  expect(sent.status).toBe(200);
  expect(mine.received).toEqual([NOTICE]);
});

test("archiving, marking read, screening, and deleting notify connected watchers", async () => {
  await deliver(ME, "friend@example.net", "Hello");
  const list = await api<{ threads: { id: string }[] }>(OWNER_TOKEN, "GET", "/api/threads?folder=all");
  const id = list.body.threads[0].id;
  const mine = (await watch(OWNER_TOKEN)) as FakeSocket;

  expect((await api(OWNER_TOKEN, "POST", "/api/senders/friend%40example.net", { status: "approved" })).status).toBe(200);
  expect((await api(OWNER_TOKEN, "POST", `/api/threads/${id}/read`, { unread: false })).status).toBe(200);
  expect((await api(OWNER_TOKEN, "POST", `/api/threads/${id}/move`, { folder: "archive" })).status).toBe(200);
  expect((await api(OWNER_TOKEN, "DELETE", `/api/threads/${id}`)).status).toBe(200);
  expect(mine.received).toEqual([NOTICE, NOTICE, NOTICE, NOTICE]);
});

test("the socket is refused without a valid token, and without an upgrade", async () => {
  expect(await watch("")).toBe(401);
  expect(await watch("cm_nope")).toBe(401);
  expect(await watch(OWNER_TOKEN, {})).toBe(426);
  expect(ns.sockets("owner")).toHaveLength(0);
});

test("signing a machine or a user out closes the sockets their tokens opened", async () => {
  const sara = await inviteSara();
  const code = (await api<{ invite: { code: string } }>(sara, "POST", "/api/machines")).body.invite.code;
  const laptop = (await api<{ token: string }>("", "POST", "/api/connect", { code, machine: "laptop" })).body.token;
  const first = (await watch(sara)) as FakeSocket;
  const second = (await watch(laptop)) as FakeSocket;
  // The machine is the token's, never what the request says.
  expect(ns.sockets(db.query<{ id: string }, []>("SELECT id FROM users WHERE name = 'sara'").get()!.id).map((s) => s.tags)).not.toContainEqual([
    "machine:forged",
  ]);

  const machines = (await api<{ machines: { id: string; current: boolean }[] }>(laptop, "GET", "/api/machines")).body.machines;
  const laptopId = machines.find((k) => k.current)!.id;
  expect((await api(sara, "DELETE", `/api/machines/${laptopId}`)).status).toBe(200);
  expect(second.closed).toBe(4001);
  expect(first.closed).toBeNull();

  expect((await api(OWNER_TOKEN, "DELETE", "/api/users/sara")).status).toBe(200);
  expect(first.closed).toBe(4001);
});

test("mutations hand watcher notifications to ctx.waitUntil instead of blocking the response", async () => {
  await deliver(ME, "friend@example.net", "Hello");
  const list = await api<{ threads: { id: string }[] }>(OWNER_TOKEN, "GET", "/api/threads?folder=all");
  const id = list.body.threads[0].id;

  const pending: Promise<unknown>[] = [];
  const ctx = { waitUntil: (p: Promise<unknown>) => void pending.push(p) } as unknown as ExecutionContext;
  let releaseNotify!: () => void;
  let notifyStarted = false;
  const blockedWatchers = {
    getByName: () => ({
      notify: async () => {
        notifyStarted = true;
        await new Promise<void>((r) => {
          releaseNotify = r;
        });
      },
    }),
  };
  const slowEnv = { ...env, WATCHERS: blockedWatchers } as unknown as Env;

  // Response resolves immediately even while Watchers.notify() is still pending.
  const res = await handleApi(
    new Request(`https://cloudmail.test.workers.dev/api/threads/${id}/read`, {
      method: "POST",
      headers: { authorization: `Bearer ${OWNER_TOKEN}`, "content-type": "application/json" },
      body: JSON.stringify({ unread: false }),
    }),
    slowEnv,
    ctx,
  );
  expect(res.status).toBe(200);
  expect(notifyStarted).toBe(true);
  expect(pending).toHaveLength(1);
  releaseNotify();
  await Promise.all(pending);
});

test("GET /api/boot collapses startup data into one user-scoped private no-store response", async () => {
  const sara = await inviteSara();
  await deliver(ME, "Ann <ann@example.net>", "Owner unread");
  await deliver(ME, "New <new@example.net>", "Owner screener");
  await deliver(SARA, "Bob <bob@example.net>", "Sara screener");
  expect((await api(OWNER_TOKEN, "POST", "/api/senders/ann%40example.net", { status: "approved" })).status).toBe(200);
  await deliver(ME, "Ann <ann@example.net>", "Owner read");
  const ownerInbox = (await api<{ threads: { id: string; subject: string }[] }>(OWNER_TOKEN, "GET", "/api/threads?folder=inbox")).body.threads;
  const readThread = ownerInbox.find((t) => t.subject === "Owner read")!;
  await api(OWNER_TOKEN, "POST", `/api/threads/${readThread.id}/read`, { unread: false });
  await api(OWNER_TOKEN, "POST", "/api/labels", { name: "Work", color: "#1d76db" });
  const unreadThread = ownerInbox.find((t) => t.subject === "Owner unread")!;
  await api(OWNER_TOKEN, "POST", `/api/threads/${unreadThread.id}/labels`, { add: ["Work"] });

  // Unauthenticated callers are rejected.
  expect((await request(env, "", "GET", "/api/boot")).status).toBe(401);
  expect((await request(env, OWNER_TOKEN, "GET", "/api/boot?folder=bogus")).status).toBe(400);

  const ownerRes = await request(env, OWNER_TOKEN, "GET", "/api/boot?folder=inbox&limit=50");
  expect(ownerRes.status).toBe(200);
  expect(ownerRes.headers.get("cache-control")).toBe("private, no-store");
  const ownerBoot = (await ownerRes.json()) as {
    user: { name: string; role: string };
    identities: { email: string }[];
    default_identity: { email: string } | null;
    counts: { screener: number; inbox: number; inbox_unread: number };
    labels: { name: string }[];
    screener: { email: string }[];
    threads: { id: string; subject: string; unread: boolean; labels: { name: string }[] }[];
  };
  expect(ownerBoot.user).toEqual({ name: "owner", role: "admin" });
  expect(ownerBoot.identities.map((i) => i.email)).toEqual([ME]);
  expect(ownerBoot.default_identity?.email).toBe(ME);
  expect(ownerBoot.counts).toEqual({ screener: 1, inbox: 2, inbox_unread: 1 });
  expect(ownerBoot.labels.map((l) => l.name)).toEqual(["Work"]);
  expect(ownerBoot.screener.map((s) => s.email)).toEqual(["new@example.net"]);
  expect(ownerBoot.threads).toHaveLength(2);
  expect(ownerBoot.threads.find((t) => t.id === unreadThread.id)?.labels.map((l) => l.name)).toEqual(["Work"]);

  // unread=1 filters the returned threads while preserving counts and screener (used by `cloudmail bar`).
  const unreadOnly = (await api<{ threads: { subject: string }[]; screener: { email: string }[] }>(
    OWNER_TOKEN,
    "GET",
    "/api/boot?folder=inbox&unread=1&limit=100",
  )).body;
  expect(unreadOnly.threads.map((t) => t.subject)).toEqual(["Owner unread"]);
  expect(unreadOnly.screener.map((s) => s.email)).toEqual(["new@example.net"]);

  // Strict user_id isolation: Sara sees only her own mailbox, counts, labels, screener, and threads.
  const saraBoot = (await api<typeof ownerBoot>(sara, "GET", "/api/boot?folder=inbox")).body;
  expect(saraBoot.user).toEqual({ name: "sara", role: "user" });
  expect(saraBoot.identities.map((i) => i.email)).toEqual([SARA]);
  expect(saraBoot.counts).toEqual({ screener: 1, inbox: 0, inbox_unread: 0 });
  expect(saraBoot.labels).toEqual([]);
  expect(saraBoot.screener.map((s) => s.email)).toEqual(["bob@example.net"]);
  expect(saraBoot.threads).toEqual([]);
});
