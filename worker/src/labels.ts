/**
 * Gmail's stars and labels, for every client: a star on a thread, and a user's own labels (each with a colour), any
 * number of them on a thread. They sit beside HEY's piles and change none of them. Every query is scoped by the
 * caller's user_id, and every change tells the user's watchers.
 */
import { readJson } from "./api";
import type { Caller } from "./users";
import { error, json, newId } from "./util";
import { notifyWatchers } from "./watchers";

export interface Label {
  id: string;
  name: string;
  color: string;
}

/** The colours a new label is given in turn, when none is asked for. */
export const LABEL_COLORS = ["#d93f0b", "#0e8a16", "#1d76db", "#b60205", "#5319e7", "#fbca04", "#006b75", "#e99695"];
const COLOR_RE = /^#[0-9a-f]{6}$/;
const MAX_NAME = 60;
const MAX_LABELS = 500;

/** A label name as kept: one line, trimmed. A message for one that can't be a name. */
function cleanName(input: unknown): string | { error: string } {
  if (typeof input !== "string") return { error: "name must be a string" };
  const name = input.replace(/[\u0000-\u001f\u007f]/g, "").replace(/\s+/g, " ").trim();
  if (!name) return { error: "name must not be empty" };
  if (name.length > MAX_NAME) return { error: `name is too long (at most ${MAX_NAME} characters)` };
  return name;
}

function cleanColor(input: unknown): string | null {
  if (typeof input !== "string") return null;
  const color = input.trim().toLowerCase();
  return COLOR_RE.test(color) ? color : null;
}

/** One of the caller's labels, by ID or by name (whatever its case). */
export async function findLabel(env: Env, userId: string, key: string): Promise<Label | null> {
  return env.DB.prepare("SELECT id, name, color FROM labels WHERE user_id = ?1 AND (id = ?2 OR name = ?2 COLLATE NOCASE) LIMIT 1")
    .bind(userId, key.trim())
    .first<Label>();
}

/** The SQL a thread `t` must meet to carry the label bound at `?` (an ID or a name). */
export const LABELLED = `t.id IN (SELECT tl.thread_id FROM thread_labels tl JOIN labels l ON l.id = tl.label_id
  WHERE l.user_id = t.user_id AND (l.id = ? OR l.name = ? COLLATE NOCASE))`;

/**
 * Fills in each thread's `labels`: one query for the lot, its IDs passed as one JSON array (D1 binds at most 100
 * parameters).
 */
export async function withLabels<T extends { id: string; labels?: Label[] }>(env: Env, userId: string, threads: T[]): Promise<T[]> {
  for (const t of threads) t.labels = [];
  if (!threads.length) return threads;
  const rows = await env.DB.prepare(
    `SELECT tl.thread_id, l.id, l.name, l.color FROM thread_labels tl JOIN labels l ON l.id = tl.label_id
     WHERE l.user_id = ? AND tl.thread_id IN (SELECT value FROM json_each(?)) ORDER BY l.name COLLATE NOCASE`,
  )
    .bind(userId, JSON.stringify(threads.map((t) => t.id)))
    .all<Label & { thread_id: string }>();
  const byThread = new Map(threads.map((t) => [t.id, t]));
  for (const r of rows.results) byThread.get(r.thread_id)?.labels?.push({ id: r.id, name: r.name, color: r.color });
  return threads;
}

export function listLabelsStmt(env: Env, userId: string) {
  return env.DB.prepare(
    `SELECT l.id, l.name, l.color,
       COUNT(t.id) AS threads,
       COALESCE(SUM(t.unread), 0) AS unread
     FROM labels l
     LEFT JOIN thread_labels tl ON tl.label_id = l.id
     LEFT JOIN threads t ON t.id = tl.thread_id AND t.folder != 'blocked'
     WHERE l.user_id = ?
     GROUP BY l.id
     ORDER BY l.name COLLATE NOCASE`,
  ).bind(userId);
}

async function listLabels(env: Env, userId: string) {
  return (await listLabelsStmt(env, userId).all<Label & { threads: number; unread: number }>()).results;
}

/** Whether another of the user's labels has this name. */
async function nameTaken(env: Env, userId: string, name: string, except?: string): Promise<boolean> {
  const row = await env.DB.prepare("SELECT id FROM labels WHERE user_id = ? AND name = ? COLLATE NOCASE AND id != ?")
    .bind(userId, name, except ?? "")
    .first();
  return !!row;
}

export function threadLabelsStmt(env: Env, userId: string, threadId: string) {
  return env.DB.prepare(
    `SELECT l.id, l.name, l.color FROM thread_labels tl JOIN labels l ON l.id = tl.label_id
     WHERE l.user_id = ? AND tl.thread_id = ? ORDER BY l.name COLLATE NOCASE`,
  ).bind(userId, threadId);
}

/** The endpoints of stars and labels, or null for a path that isn't one of them. */
export async function labels(env: Env, u: Caller, req: Request, url: URL): Promise<Response | null> {
  const path = url.pathname;
  const method = req.method;
  let m: RegExpMatchArray | null;

  if (method === "POST" && (m = path.match(/^\/api\/threads\/([\w-]+)\/star$/))) {
    const body = await readJson<{ starred?: unknown }>(req);
    if (typeof body?.starred !== "boolean") return error("starred must be true or false");
    const res = await env.DB.prepare("UPDATE threads SET starred = ? WHERE id = ? AND user_id = ?").bind(body.starred ? 1 : 0, m[1], u.id).run();
    if (!res.meta.changes) return error("not found", 404);
    await notifyWatchers(env, u.id);
    return json({ ok: true, starred: body.starred });
  }

  if (method === "POST" && (m = path.match(/^\/api\/threads\/([\w-]+)\/labels$/))) {
    const threadId = m[1];
    const body = await readJson<{ add?: unknown; remove?: unknown }>(req);
    if (!body) return error("invalid JSON");
    const addRaw = body.add ?? [];
    const removeRaw = body.remove ?? [];
    if (!Array.isArray(addRaw) || addRaw.some((x) => typeof x !== "string")) return error("add must be a list of label IDs or names");
    if (!Array.isArray(removeRaw) || removeRaw.some((x) => typeof x !== "string")) return error("remove must be a list of label IDs or names");
    const [allRes, ownedRes] = await env.DB.batch([
      env.DB.prepare("SELECT id, name, color FROM labels WHERE user_id = ?").bind(u.id),
      env.DB.prepare("SELECT 1 AS hit FROM threads WHERE id = ? AND user_id = ?").bind(threadId, u.id),
    ]);
    const userLabels = allRes.results as Label[];
    const resolve = (key: string) => {
      const k = key.trim();
      const low = k.toLowerCase();
      return userLabels.find((l) => l.id === k || l.name.toLowerCase() === low);
    };
    const lists: Record<"add" | "remove", Label[]> = { add: [], remove: [] };
    for (const [name, given] of [["add", addRaw], ["remove", removeRaw]] as const) {
      for (const key of given as string[]) {
        const label = resolve(key);
        if (!label) return error(`no label ${JSON.stringify(key)}; create it first (POST /api/labels)`, 404);
        lists[name].push(label);
      }
    }
    if (!ownedRes.results.length) return error("not found", 404);
    const stmts = [
      ...lists.add.map((l) => env.DB.prepare("INSERT OR IGNORE INTO thread_labels (thread_id, label_id) VALUES (?, ?)").bind(threadId, l.id)),
      ...lists.remove.map((l) => env.DB.prepare("DELETE FROM thread_labels WHERE thread_id = ? AND label_id = ?").bind(threadId, l.id)),
    ];
    const results = await env.DB.batch([...stmts, threadLabelsStmt(env, u.id, threadId)]);
    if (stmts.length) await notifyWatchers(env, u.id);
    return json({ ok: true, labels: results[results.length - 1].results as Label[] });
  }

  if (path === "/api/labels") {
    if (method === "GET") return json({ labels: await listLabels(env, u.id) });
    if (method !== "POST") return error("method not allowed", 405);
    const body = await readJson<{ name?: unknown; color?: unknown }>(req);
    const name = cleanName(body?.name);
    if (typeof name !== "string") return error(name.error);
    if (body?.color !== undefined && !cleanColor(body.color)) return error("color must be #rrggbb");
    const stats = await env.DB.prepare(
      "SELECT COUNT(*) AS n, EXISTS(SELECT 1 FROM labels WHERE user_id = ?1 AND name = ?2 COLLATE NOCASE) AS taken FROM labels WHERE user_id = ?1",
    )
      .bind(u.id, name)
      .first<{ n: number; taken: number }>();
    if (stats?.taken) return error(`there is already a label named ${name}`, 409);
    const count = stats?.n ?? 0;
    if (count >= MAX_LABELS) return error(`at most ${MAX_LABELS} labels`, 409);
    const label: Label = { id: newId("l"), name, color: cleanColor(body?.color) ?? LABEL_COLORS[count % LABEL_COLORS.length] };
    await env.DB.prepare("INSERT INTO labels (id, user_id, name, color, created_at) VALUES (?, ?, ?, ?, ?)").bind(label.id, u.id, label.name, label.color, Date.now()).run();
    await notifyWatchers(env, u.id);
    return json({ ok: true, label });
  }

  if ((m = path.match(/^\/api\/labels\/([^/]+)$/))) {
    let key: string;
    try {
      key = decodeURIComponent(m[1]);
    } catch {
      return error("not found", 404);
    }
    const label = await findLabel(env, u.id, key);
    if (!label) return error("no such label", 404);
    if (method === "GET") return json({ label });
    if (method === "DELETE") {
      // The threads stay; only the label leaves them.
      await env.DB.batch([
        env.DB.prepare("DELETE FROM thread_labels WHERE label_id = ?").bind(label.id),
        env.DB.prepare("DELETE FROM labels WHERE id = ? AND user_id = ?").bind(label.id, u.id),
      ]);
      await notifyWatchers(env, u.id);
      return json({ ok: true });
    }
    if (method !== "PATCH") return error("method not allowed", 405);
    const body = await readJson<{ name?: unknown; color?: unknown }>(req);
    if (!body) return error("invalid JSON");
    const next = { ...label };
    if (body.name !== undefined) {
      const name = cleanName(body.name);
      if (typeof name !== "string") return error(name.error);
      if (await nameTaken(env, u.id, name, label.id)) return error(`there is already a label named ${name}`, 409);
      next.name = name;
    }
    if (body.color !== undefined) {
      const color = cleanColor(body.color);
      if (!color) return error("color must be #rrggbb");
      next.color = color;
    }
    await env.DB.prepare("UPDATE labels SET name = ?, color = ? WHERE id = ? AND user_id = ?").bind(next.name, next.color, label.id, u.id).run();
    await notifyWatchers(env, u.id);
    return json({ ok: true, label: next });
  }
  return null;
}
