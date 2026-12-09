import { Database } from "bun:sqlite";
import { beforeEach, expect, test } from "bun:test";
import { handleApi } from "../src/api";
import { d1, migrate, r2, request, watchers } from "./support";

const OWNER_TOKEN = "owner-token";
const ME = "me@example.org";
const HOUR = 3_600_000;

let db: Database;
let env: Env;
let sent: Record<string, unknown>[];
let waits: Promise<unknown>[];
const ctx = { waitUntil: (p: Promise<unknown>) => void waits.push(p), passThroughOnException() {} } as unknown as ExecutionContext;

beforeEach(() => {
  db = new Database(":memory:");
  migrate(db);
  db.run(`INSERT INTO mailboxes (email, name, screen, position, created_at) VALUES ('${ME}', 'Me', 1, 0, 0)`);
  sent = [];
  waits = [];
  env = {
    DB: d1(db),
    BUCKET: r2(),
    WATCHERS: watchers(),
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
  return { status: res.status, headers: res.headers, body: (await res.json()) as T };
}

const send = (token = OWNER_TOKEN, to = "ann@example.net") => api<{ error?: string }>(token, "POST", "/api/send", { to: [to], subject: "Hi", text: "Hello" });

/** Makes the user's sent messages `ms` older, as if they had gone out that long before. */
const age = (ms: number) => db.run("UPDATE messages SET date = date - ? WHERE outgoing = 1", [ms]);

type Settings = { settings: { forward_to: string; send_per_hour: number; send_per_day: number } };

test("a user sends at most 50 messages an hour and 300 a day unless the admin says otherwise", async () => {
  expect((await api<Settings>(OWNER_TOKEN, "GET", "/api/settings")).body.settings).toEqual({ forward_to: "", send_per_hour: 50, send_per_day: 300 });
  // Fifty sent in the last hour: the next one waits, and nothing reaches the Email Service.
  const now = Date.now();
  db.run("INSERT INTO threads (id, user_id, subject, folder, last_at) VALUES ('t_1', 'owner', 'Hi', 'archive', ?)", [now]);
  for (let i = 0; i < 50; i++) {
    db.run("INSERT INTO messages (id, user_id, thread_id, outgoing, from_email, subject, date) VALUES (?, 'owner', 't_1', 1, ?, 'Hi', ?)", [`m_${i}`, ME, now - HOUR + 60_000 + i]);
  }
  const over = await send();
  expect(over.status).toBe(429);
  expect(over.body.error).toBe("sending limit reached: you have sent 50 messages in the last hour, and your limit is 50; you can send again in 1 minute");
  expect(Number(over.headers.get("retry-after"))).toBeLessThanOrEqual(60);
  expect(sent).toHaveLength(0);

  // An hour on, they count toward the day only.
  age(HOUR);
  expect((await send()).status).toBe(200);
  // Mail received in that hour never counts.
  db.run("UPDATE messages SET outgoing = 0, date = date + ? WHERE id LIKE 'm\\_%' ESCAPE '\\'", [HOUR]);
  expect((await send()).status).toBe(200);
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
  await Promise.all(waits);
  const state = (await api<{ state: string; error: string }>(OWNER_TOKEN, "GET", `/api/drafts/${draft.id}/schedule`)).body;
  expect(state.state).toBe("failed");
  expect(state.error).toMatch(/^sending limit reached: you have sent 1 message in the last hour, and your limit is 1; you can send again in 60 minutes$/);
  expect((await api(OWNER_TOKEN, "GET", `/api/drafts/${draft.id}`)).status).toBe(200);
  expect(sent).toHaveLength(1);
});
