import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleApi } from "../src/api";
import { addMailbox, d1, migrate, r2, request, watchers } from "./support";

const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const HOUR = 3_600_000;

let db: Database;
let env: Env;
let ns: ReturnType<typeof watchers>;
let sent: Record<string, unknown>[];
let waits: Promise<unknown>[];
const ctx = { waitUntil: (p: Promise<unknown>) => void waits.push(p), passThroughOnException() {} } as unknown as ExecutionContext;

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  addMailbox(db, ME, { name: "Me" });
  sent = [];
  waits = [];
  ns = watchers();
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
  ns.bindEnv(env);
});

async function api<T = Record<string, unknown>>(token: string, method: string, path: string, body?: unknown) {
  const res = await request(env, token, method, path, body);
  return { status: res.status, headers: res.headers, body: (await res.json()) as T };
}

const send = (token = OWNER_TOKEN, to = "ann@example.net") => api<{ error?: string }>(token, "POST", "/api/send", { to: [to], subject: "Hi", text: "Hello" });

/** Makes the sends counted so far `ms` older, as if they had gone out that long before. */
const age = (ms: number) => db.run("UPDATE sends SET at = at - ?", [ms]);

type Settings = { settings: { forward_to: string; send_per_hour: number; send_per_day: number } };

test("a user sends at most 50 messages an hour and 300 a day unless the admin says otherwise", async () => {
  expect((await api<Settings>(OWNER_TOKEN, "GET", "/api/settings")).body.settings).toEqual({ forward_to: "", send_per_hour: 50, send_per_day: 300 });
  // Fifty sent in the last hour: the next one waits, and nothing reaches the Email Service.
  const now = Date.now();
  for (let i = 0; i < 50; i++) db.run("INSERT INTO sends (id, user_id, at) VALUES (?, 'owner', ?)", [`s_${i}`, now - HOUR + 60_000 + i]);
  const over = await send();
  expect(over.status).toBe(429);
  expect(over.body.error).toBe("sending limit reached: you have sent 50 messages in the last hour, and your limit is 50; you can send again in 1 minute");
  expect(Number(over.headers.get("retry-after"))).toBeLessThanOrEqual(60);
  expect(sent).toHaveLength(0);

  // An hour on, they count toward the day only.
  age(HOUR);
  expect((await send()).status).toBe(200);
  expect((await send()).status).toBe(200);
});

test("what was sent in the last day before the limits counted sends still counts", async () => {
  const old = new Database(":memory:");
  migrate(old, { until: "0016_sends.sql" });
  const now = Date.now();
  old.run("INSERT INTO threads (id, user_id, subject, folder, last_at) VALUES ('t_1', 'owner', 'Hi', 'inbox', ?)", [now]);
  const message = (id: string, outgoing: number, ago: number) =>
    old.run("INSERT INTO messages (id, user_id, thread_id, outgoing, from_email, subject, date) VALUES (?, 'owner', 't_1', ?, ?, 'Hi', ?)", [id, outgoing, ME, now - ago]);
  message("m_sent", 1, HOUR);
  message("m_received", 0, HOUR);
  message("m_sent_long_ago", 1, 2 * 24 * HOUR);
  migrate(old, { from: "0016_sends.sql" });
  expect(old.query("SELECT id, user_id FROM sends").all()).toEqual([{ id: "s_m_sent", user_id: "owner" }]);
});

test("the admin sets anyone's limits, their own too; the count is the user's own", async () => {
  const created = await api<{ invite: { code: string } }>(OWNER_TOKEN, "POST", "/api/users", { name: "sam", mailboxes: ["sam@example.net"] });
  const samToken = (await api<{ token: string }>("", "POST", "/api/connect", { code: created.body.invite.code })).body.token;

  // Only the admin: a user can't lift their own limit.
  const refused = await api(samToken, "PATCH", "/api/settings", { send_per_hour: 1000 });
  expect(refused.status).toBe(403);
  expect((await api<Settings>(samToken, "PATCH", "/api/settings", { forward_to: "sam@elsewhere.example" })).body.settings.send_per_hour).toBe(50);

  for (const bad of [-1, 1.5, "10", 100_001, true]) {
    const res = await api<{ error: string }>(OWNER_TOKEN, "PATCH", "/api/settings?user=sam", { send_per_day: bad });
    expect(res.status).toBe(400);
    expect(res.body.error).toBe("send_per_day must be a whole number from 0 to 100000, or null for the default");
  }
  const set = await api<Settings>(OWNER_TOKEN, "PATCH", "/api/settings?user=sam", { send_per_hour: 2, send_per_day: 3 });
  expect(set.body.settings).toEqual({ forward_to: "sam@elsewhere.example", send_per_hour: 2, send_per_day: 3 });
  expect((await api<Settings>(samToken, "GET", "/api/settings")).body.settings.send_per_hour).toBe(2);

  // Two an hour; the admin's own sending isn't counted for sam.
  expect((await send(samToken)).status).toBe(200);
  expect((await send(OWNER_TOKEN)).status).toBe(200);
  expect((await send(samToken)).status).toBe(200);
  const hour = await send(samToken);
  expect(hour.status).toBe(429);
  expect(hour.body.error).toMatch(/^sending limit reached: you have sent 2 messages in the last hour, and your limit is 2; you can send again in 60 minutes$/);
  // An hour later the day's limit, three, is what holds them.
  age(HOUR);
  expect((await send(samToken)).status).toBe(200);
  const day = await send(samToken);
  expect(day.status).toBe(429);
  expect(day.body.error).toMatch(/^sending limit reached: you have sent 3 messages in the last day, and your limit is 3; you can send again in about 23 hours$/);

  // Zero stops sending altogether; null is the default again.
  await api(OWNER_TOKEN, "PATCH", "/api/settings?user=sam", { send_per_day: 0 });
  expect((await send(samToken)).body.error).toBe("sending limit reached: your limit is 0 messages a day, so nothing can be sent until the admin raises it");
  const reset = await api<Settings>(OWNER_TOKEN, "PATCH", "/api/settings?user=sam", { send_per_hour: null, send_per_day: null });
  expect(reset.body.settings).toEqual({ forward_to: "sam@elsewhere.example", send_per_hour: 50, send_per_day: 300 });
  expect((await send(samToken)).status).toBe(200);

  // The admin lifts their own.
  expect((await api<Settings>(OWNER_TOKEN, "PATCH", "/api/settings", { send_per_hour: 500 })).body.settings.send_per_hour).toBe(500);
});

test("a draft over the limit stays a draft; one sent when its undo window closes says why", async () => {
  await api(OWNER_TOKEN, "PATCH", "/api/settings", { send_per_hour: 1 });
  expect((await send()).status).toBe(200);

  const draft = (await api<{ draft: { id: string } }>(OWNER_TOKEN, "POST", "/api/drafts", { to: ["ann@example.net"], subject: "Later", text: "x" })).body.draft;
  const now = await api<{ error: string }>(OWNER_TOKEN, "POST", `/api/drafts/${draft.id}/send`);
  expect(now.status).toBe(429);
  expect((await api(OWNER_TOKEN, "GET", `/api/drafts/${draft.id}`)).status).toBe(200);

  const scheduled = await handleApi(
    new Request(`https://cloudmail.test.workers.dev/api/drafts/${draft.id}/schedule`, {
      method: "POST",
      headers: { authorization: `Bearer ${OWNER_TOKEN}`, "content-type": "application/json" },
      body: JSON.stringify({ delay: 0 }),
    }),
    env,
    ctx,
  );
  expect(scheduled.status).toBe(200);
  await ns.runDueAlarms(Date.now() + 1000);
  const state = (await api<{ state: string; error: string }>(OWNER_TOKEN, "GET", `/api/drafts/${draft.id}/schedule`)).body;
  expect(state.state).toBe("failed");
  expect(state.error).toMatch(/^sending limit reached: you have sent 1 message in the last hour, and your limit is 1; you can send again in 60 minutes$/);
  expect((await api(OWNER_TOKEN, "GET", `/api/drafts/${draft.id}`)).status).toBe(200);
  expect(sent).toHaveLength(1);
});

test("what a member sends from a shared mailbox counts against their own limit alone", async () => {
  const created = await api<{ invite: { code: string } }>(OWNER_TOKEN, "POST", "/api/users", { name: "sam", mailboxes: ["sam@example.net"] });
  const samToken = (await api<{ token: string }>("", "POST", "/api/connect", { code: created.body.invite.code })).body.token;
  await api(OWNER_TOKEN, "POST", `/api/mailboxes/${encodeURIComponent(ME)}/members`, { user: "sam" });
  await api(OWNER_TOKEN, "PATCH", "/api/settings?user=sam", { send_per_hour: 1 });
  // The owner's message from the shared mailbox is kept in sam's copy too, and takes none of sam's places.
  expect((await api(OWNER_TOKEN, "POST", "/api/send", { from: ME, to: ["ann@example.net"], text: "From us" })).status).toBe(200);
  expect((await send(samToken)).status).toBe(200);
  expect((await send(samToken)).status).toBe(429);
});

test("sends at the same moment take the limit's last places one at a time", async () => {
  await api(OWNER_TOKEN, "PATCH", "/api/settings", { send_per_hour: 2 });
  // The Email Service takes a moment, so all five are on their way before it answers any.
  const quick = env.EMAIL.send;
  (env.EMAIL as { send: unknown }).send = async (m: never) => {
    await Bun.sleep(5);
    return quick(m);
  };
  const all = await Promise.all([1, 2, 3, 4, 5].map(() => send()));
  expect(all.map((r) => r.status).sort()).toEqual([200, 200, 429, 429, 429]);
  expect(sent).toHaveLength(2);
});

test("a send the Email Service may have made counts; one it refused does not", async () => {
  await api(OWNER_TOKEN, "PATCH", "/api/settings", { send_per_hour: 1 });
  const works = env.EMAIL.send;
  let failure: { code: string; message: string } | null = { code: "E_CONTENT_TOO_LARGE", message: "Email content exceeds size limit" };
  (env.EMAIL as { send: unknown }).send = async (m: never) => {
    if (failure) throw failure;
    return works(m);
  };
  // Refused outright, it never went: the hour's one message is still to come.
  expect((await send()).status).toBe(413);
  failure = { code: "E_SENDER_NOT_VERIFIED", message: "Sender address not allowed" };
  expect((await send()).status).toBe(502);
  // No answer to go by: it may have gone, so it takes the place.
  failure = { code: "E_INTERNAL_SERVER_ERROR", message: "upstream timed out" };
  expect((await send()).status).toBe(502);
  failure = null;
  expect((await send()).status).toBe(429);
  expect(sent).toHaveLength(0);
});
