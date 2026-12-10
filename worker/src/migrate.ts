/**
 * The Worker brings its own D1 schema up to date. `cloudmail setup` applies migrations with `cf d1 migrations apply`
 * before it deploys, so there this finds nothing to do; a Worker deployed by the Deploy to Cloudflare button (Workers
 * Builds running `cf deploy`, which creates the database but applies nothing) has only this. It keeps cf's record,
 * the `d1_migrations` table (id, name, applied_at), so the two never apply a file twice. Each file goes in one D1 batch
 * with its row in that table, which D1 runs as a transaction: two isolates racing to apply the same file leave one
 * applied and the other rolled back.
 */
import { MIGRATIONS } from "./migrations";

const TABLE = `CREATE TABLE IF NOT EXISTS d1_migrations(
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  name       TEXT UNIQUE,
  applied_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL
)`;

/**
 * The statements of a migration file: split at semicolons outside quotes and comments. Comments stay with the statement
 * they are in (SQLite keeps a table's as written); one with nothing else is dropped.
 */
export function splitSql(sql: string): string[] {
  const out: string[] = [];
  let cur = "";
  let code = false;
  const end = () => {
    if (code) out.push(cur.trim());
    cur = "";
    code = false;
  };
  for (let i = 0; i < sql.length; i++) {
    const c = sql[i];
    const next = sql[i + 1];
    let j = i;
    if (c === "-" && next === "-") {
      j = sql.indexOf("\n", i);
      if (j < 0) j = sql.length - 1;
    } else if (c === "/" && next === "*") {
      j = sql.indexOf("*/", i + 2);
      j = j < 0 ? sql.length - 1 : j + 1;
    } else if (c === "'" || c === '"' || c === "`") {
      j = i + 1;
      // A doubled quote is the quote itself.
      while (j < sql.length && !(sql[j] === c && sql[j + 1] !== c)) j += sql[j] === c ? 2 : 1;
      code = true;
    } else if (c === ";") {
      end();
      continue;
    } else if (!/\s/.test(c)) {
      code = true;
    }
    cur += sql.slice(i, j + 1);
    i = j;
  }
  end();
  return out;
}

/** File names of the migrations not yet applied, in order. */
export async function pendingMigrations(db: D1Database, all: Record<string, string> = MIGRATIONS): Promise<string[]> {
  let done: Set<string>;
  try {
    done = new Set((await db.prepare("SELECT name FROM d1_migrations").all<{ name: string }>()).results.map((r) => r.name));
  } catch {
    await db.prepare(TABLE).run();
    done = new Set((await db.prepare("SELECT name FROM d1_migrations").all<{ name: string }>()).results.map((r) => r.name));
  }
  return Object.keys(all)
    .map((path) => path.slice(path.lastIndexOf("/") + 1))
    .filter((name) => !done.has(name))
    .sort();
}

/** Applies every pending migration; the names applied. */
export async function applyMigrations(db: D1Database, all: Record<string, string> = MIGRATIONS): Promise<string[]> {
  const byName = new Map(Object.entries(all).map(([path, sql]) => [path.slice(path.lastIndexOf("/") + 1), sql]));
  const applied: string[] = [];
  for (const name of await pendingMigrations(db, all)) {
    const stmts = splitSql(byName.get(name) ?? "").map((s) => db.prepare(s));
    try {
      await db.batch([...stmts, db.prepare("INSERT INTO d1_migrations (name) VALUES (?)").bind(name)]);
      applied.push(name);
    } catch (err) {
      // Another isolate applied it a moment ago: its row is there now, and nothing of this attempt is.
      const row = await db.prepare("SELECT 1 AS hit FROM d1_migrations WHERE name = ?").bind(name).first<{ hit: number }>();
      if (!row) throw err;
    }
  }
  return applied;
}

const checked = new WeakMap<D1Database, Promise<void>>();

/** Brings the schema up to date once per database binding and isolate; a failure is tried again on the next request. */
export function migrated(env: Env): Promise<void> {
  let p = checked.get(env.DB);
  if (!p) {
    p = applyMigrations(env.DB).then(
      (names) => {
        if (names.length) console.log("applied migrations", names.join(", "));
      },
      (err) => {
        checked.delete(env.DB);
        console.error("migrations", err);
      },
    );
    checked.set(env.DB, p);
  }
  return p;
}
