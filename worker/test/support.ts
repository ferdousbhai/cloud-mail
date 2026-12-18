import { Database } from "bun:sqlite";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { handleApi } from "../src/api";
import { Watchers } from "../src/watchers";
import type { FakeSocket } from "./runtime";

// workerd has crypto.subtle.timingSafeEqual; Bun doesn't.
const subtle = crypto.subtle as SubtleCrypto & { timingSafeEqual?: (a: Uint8Array, b: Uint8Array) => boolean };
subtle.timingSafeEqual ??= (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);

const MIGRATIONS = join(import.meta.dir, "..", "migrations");

/** An API request to the worker, as `token`, with a JSON body. */
export function request(env: Env, token: string, method: string, path: string, body?: unknown, headers: Record<string, string> = {}) {
  return handleApi(
    new Request(`https://cloudmail.test.workers.dev${path}`, {
      method,
      headers: { authorization: `Bearer ${token}`, "content-type": "application/json", ...headers },
      body: body === undefined ? undefined : JSON.stringify(body),
    }),
    env,
  );
}

/**
 * The worker's migrations in order; only those from `from` and before `until` (file names), when given. Each is
 * recorded in `d1_migrations` as `cf d1 migrations apply` records it, so the worker's own check (src/migrate.ts)
 * finds them applied.
 */
export function migrate(db: Database, { from, until }: { from?: string; until?: string } = {}) {
  db.exec("CREATE TABLE IF NOT EXISTS d1_migrations (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE, applied_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL)");
  for (const f of readdirSync(MIGRATIONS).filter((f) => f.endsWith(".sql")).sort()) {
    if ((from && f < from) || (until && f >= until)) continue;
    db.exec(readFileSync(join(MIGRATIONS, f), "utf8"));
    db.run("INSERT INTO d1_migrations (name) VALUES (?)", [f]);
  }
}

/** A mailbox, as `cloudmail mailbox add` makes it: one user's (the owner's unless said), at a place in their list. */
export function addMailbox(db: Database, email: string, { name = "", screen = true, position = 0, user = "owner" } = {}) {
  db.run("INSERT INTO mailboxes (email, name, screen, position, user_id, created_at) VALUES (?, ?, ?, ?, ?, 0)", [email, name, screen ? 1 : 0, position, user]);
  db.run("INSERT INTO mailbox_members (email, user_id, position, created_at) VALUES (?, ?, ?, 0)", [email, user, position]);
}

/** D1 over an in-memory SQLite with the worker's migrations applied. */
export function d1(db: Database) {
  const exec = (sql: string, args: unknown[]) => {
    const q = db.query(sql);
    if (/^\s*(SELECT|WITH)\b/i.test(sql)) return { results: q.all(...(args as never[])), success: true, meta: { changes: 0 } };
    const r = q.run(...(args as never[]));
    return { results: [], success: true, meta: { changes: r.changes } };
  };
  const statement = (sql: string, args: unknown[] = []) => ({
    sql,
    args,
    bind: (...a: unknown[]) => statement(sql, a),
    first: async (col?: string) => {
      const row = (db.query(sql).get(...(args as never[])) as Record<string, unknown> | null) ?? null;
      return col ? (row?.[col] ?? null) : row;
    },
    all: async () => exec(sql, args),
    run: async () => exec(sql, args),
  });
  return {
    prepare: (sql: string) => statement(sql),
    batch: async (stmts: ReturnType<typeof statement>[]) => db.transaction(() => stmts.map((s) => exec(s.sql, s.args)))(),
  };
}

export function r2() {
  const objects = new Map<string, { bytes: Uint8Array; type?: string }>();
  return {
    objects,
    put: async (key: string, value: ArrayBuffer | Uint8Array | string, opts?: { httpMetadata?: { contentType?: string } }) => {
      const bytes = typeof value === "string" ? new TextEncoder().encode(value) : new Uint8Array(value instanceof Uint8Array ? value : new Uint8Array(value));
      objects.set(key, { bytes: new Uint8Array(bytes), type: opts?.httpMetadata?.contentType });
    },
    get: async (key: string) => {
      const o = objects.get(key);
      if (!o) return null;
      return { body: o.bytes, arrayBuffer: async () => o.bytes.slice().buffer, text: async () => new TextDecoder().decode(o.bytes) };
    },
    delete: async (keys: string | string[]) => {
      for (const k of Array.isArray(keys) ? keys : [keys]) objects.delete(k);
    },
  };
}

/**
 * The WATCHERS namespace: one Watchers object per name, as `getByName` gives, on a state that keeps its accepted
 * sockets (with their tags), Durable Object KV storage, and alarm schedule the way workerd does.
 * `sockets(name)` lists an object's open sockets; `bindEnv(env)` provides bindings (`DB`, `BUCKET`, `EMAIL`, ...)
 * so `alarm()` can send scheduled drafts.
 */
export function watchers(getEnv?: () => Env) {
  let boundEnv: Env | null = null;
  const envProxy = new Proxy({} as Env, {
    get(_target, prop) {
      const e = boundEnv ?? getEnv?.();
      return e ? Reflect.get(e, prop) : undefined;
    },
    ownKeys() {
      const e = boundEnv ?? getEnv?.();
      return e ? Reflect.ownKeys(e) : [];
    },
    getOwnPropertyDescriptor(_target, prop) {
      const e = boundEnv ?? getEnv?.();
      return e ? Reflect.getOwnPropertyDescriptor(e, prop) : undefined;
    },
  });
  type Entry = {
    object: Watchers;
    accepted: { ws: FakeSocket; tags: string[] }[];
    kv: Map<string, unknown>;
    alarm: number | null;
    waits: Promise<unknown>[];
  };
  const objects = new Map<string, Entry>();
  const ns = {
    bindEnv: (env: Env) => {
      boundEnv = env;
    },
    getByName: (name: string) => get(name).object,
    sockets: (name: string) => get(name).accepted.filter((a) => a.ws.closed === null),
    alarmTime: (name: string) => objects.get(name)?.alarm ?? null,
    runAlarm: async (name: string) => {
      const entry = objects.get(name);
      if (!entry || entry.alarm === null) return false;
      entry.alarm = null;
      await entry.object.alarm();
      if (entry.waits.length) {
        const pending = entry.waits.splice(0);
        await Promise.all(pending);
      }
      return true;
    },
    runDueAlarms: async (now = Date.now()) => {
      let ran = 0;
      for (;;) {
        let due: string | null = null;
        for (const [name, entry] of objects) {
          if (entry.alarm !== null && entry.alarm <= now) {
            due = name;
            break;
          }
        }
        if (!due) break;
        if (await ns.runAlarm(due)) ran++;
      }
      return ran;
    },
  };
  const get = (name: string): Entry => {
    let entry = objects.get(name);
    if (!entry) {
      const accepted: { ws: FakeSocket; tags: string[] }[] = [];
      const kv = new Map<string, unknown>();
      const waits: Promise<unknown>[] = [];
      const rec: Entry = { object: null as unknown as Watchers, accepted, kv, alarm: null, waits };
      const state = {
        acceptWebSocket: (ws: FakeSocket, tags: string[] = []) => void accepted.push({ ws, tags }),
        getWebSockets: (tag?: string) => accepted.filter((a) => a.ws.closed === null && (tag === undefined || a.tags.includes(tag))).map((a) => a.ws),
        setWebSocketAutoResponse: () => {},
        waitUntil: (p: Promise<unknown>) => void waits.push(p),
        exports: { Watchers: ns },
        storage: {
          get: async (k: string) => kv.get(k),
          put: async (k: string, v: unknown) => {
            kv.set(k, v);
          },
          delete: async (k: string) => kv.delete(k),
          getAlarm: async () => rec.alarm,
          setAlarm: async (t: number | Date) => {
            rec.alarm = t instanceof Date ? t.getTime() : t;
          },
          deleteAlarm: async () => {
            rec.alarm = null;
          },
        },
      };
      rec.object = new Watchers(state as unknown as DurableObjectState, envProxy);
      entry = rec;
      objects.set(name, entry);
    }
    return entry;
  };
  return ns;
}
