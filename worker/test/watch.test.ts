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
