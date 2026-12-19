/**
 * What the web client added to the API, for every client: its Inbox with HEY's piles (Reply Later, Set Aside) beside
 * it, and Gmail's snooze and undo send; a message's body as a page of its own, safe to frame; and an
 * attachment shown rather than downloaded. The admin's list of who may sign in to the web client is here too.
 * Every query is scoped by the caller's user_id.
 */
import { type DraftListRow, draftPage, listDraftsStmt, sendTaken } from "./drafts";
import {
  loadMessages,
  MAX_PAGE_LIMIT,
  mayHaveSent,
  readJson,
  screenerStmt,
  THREAD_BASE_COLUMNS,
  type ThreadRow,
  threadSummary,
  withHasDraft,
} from "./api";
import { type Label, LABELLED, listLabelsStmt, withLabels } from "./labels";
import { CLIENT_ID_RE, signInConfig } from "./signin";
import { findUser, type Caller, OWNER } from "./users";
import { error, json, normalizeEmail, textToHtml } from "./util";
import { scheduleDraftSend, scheduleSyncSendAlarm } from "./watchers";

const VIEWS = ["inbox", "reply_later", "set_aside", "snoozed"] as const;
type View = (typeof VIEWS)[number];

/** The longest an undo-send window may be. */
export const MAX_SEND_DELAY_S = 30;

interface PileRow extends ThreadRow {
  reply_later: number;
  set_aside: number;
  snoozed_until: number | null;
  sort_at: number;
}

function pileSummary(t: PileRow) {
  return {
    ...threadSummary(t),
    reply_later: !!t.reply_later,
    set_aside: !!t.set_aside,
    snoozed_until: t.snoozed_until,
    // When the thread last came to the top: its last message, or the end of its snooze.
    sort_at: t.sort_at,
  };
}

/**
 * A thread is snoozed until its time comes or someone writes in it (which marks it unread: snoozing marks it read).
 * `?now` is bound twice, `?n` where each `snoozed` sits.
 */
const SNOOZED = "(t.snoozed_until IS NOT NULL AND t.snoozed_until > ?1 AND t.unread = 0)";

function viewWhere(view: View): string {
  switch (view) {
    case "inbox":
      return `t.folder = 'inbox' AND t.reply_later = 0 AND t.set_aside = 0 AND NOT ${SNOOZED}`;
    case "reply_later":
      return "t.folder != 'blocked' AND t.reply_later = 1";
    case "set_aside":
      return "t.folder != 'blocked' AND t.set_aside = 1";
    case "snoozed":
      return `t.folder != 'blocked' AND ${SNOOZED}`;
  }
}

// A function, not a constant: api.ts imports this module, so its constants are not there yet when this one loads.
// `has_draft` is hoisted outside the `LIMIT ?4` subquery so it runs only on the returned page instead of every matching thread.
const pileSelect = () => `SELECT ${THREAD_BASE_COLUMNS}, t.reply_later, t.set_aside, t.snoozed_until,
  MAX(t.last_at, CASE WHEN t.snoozed_until IS NOT NULL AND t.snoozed_until <= ?1 THEN t.snoozed_until ELSE 0 END) AS sort_at
  FROM threads t`;

function pileListStmt(env: Env, userId: string, view: View, now: number, before: number, limit: number) {
  const order = view === "snoozed" ? "snoozed_until ASC" : "sort_at DESC";
  return env.DB.prepare(
    withHasDraft(`SELECT * FROM (${pileSelect()} WHERE t.user_id = ?2 AND ${viewWhere(view)}) WHERE sort_at < ?3 ORDER BY ${order} LIMIT ?4`),
  ).bind(now, userId, before, limit);
}

async function listView(env: Env, u: Caller, view: View, url: URL): Promise<Response> {
  const limit = Math.max(1, Math.min(Math.trunc(Number(url.searchParams.get("limit"))) || 50, MAX_PAGE_LIMIT));
  const before = Number(url.searchParams.get("before")) || Number.MAX_SAFE_INTEGER;
  const rows = await pileListStmt(env, u.id, view, Date.now(), before, limit).all<PileRow>();
  return json({ view, threads: await withLabels(env, u.id, rows.results.map(pileSummary)) });
}

function viewCountsStmt(env: Env, userId: string, now: number) {
  return env.DB.prepare(
    `SELECT
       (SELECT COUNT(*) FROM threads t WHERE t.user_id = ?2 AND t.folder = 'inbox' AND t.unread = 1 AND t.reply_later = 0 AND t.set_aside = 0 AND NOT ${SNOOZED}) AS inbox_unread,
       (SELECT COUNT(*) FROM threads t WHERE t.user_id = ?2 AND t.folder != 'blocked' AND t.reply_later = 1) AS reply_later,
       (SELECT COUNT(*) FROM threads t WHERE t.user_id = ?2 AND t.folder != 'blocked' AND t.set_aside = 1) AS set_aside,
       (SELECT COUNT(*) FROM threads t WHERE t.user_id = ?2 AND t.folder != 'blocked' AND ${SNOOZED}) AS snoozed,
       (SELECT COUNT(*) FROM senders s WHERE s.user_id = ?2 AND s.status != 'blocked'
          AND EXISTS (SELECT 1 FROM threads t2 WHERE t2.user_id = ?2 AND t2.sender_email = s.email AND t2.folder = 'screener')) AS screener,
       (SELECT COUNT(*) FROM drafts WHERE user_id = ?2) AS drafts,
       (SELECT 1 FROM drafts WHERE user_id = ?2 AND send_at > 0 AND send_at <= ?1 - 5000 LIMIT 1) AS has_overdue_send`,
  ).bind(now, userId);
}

/** Strips the internal overdue-send sentinel from `viewCountsStmt` and drains any legacy overdue drafts when set. */
function unpackCounts(
  env: Env,
  u: Caller,
  row: Record<string, number | null> | null | undefined,
  ctx?: ExecutionContext,
): Record<string, number> {
  const { has_overdue_send, ...counts } = row ?? {};
  if (has_overdue_send) {
    const p = sendOverdue(env, u, ctx).catch((err) => console.error("overdue sends", err));
    if (ctx) ctx.waitUntil(p);
  }
  return counts as Record<string, number>;
}

async function viewCounts(env: Env, u: Caller, ctx?: ExecutionContext): Promise<Response> {
  const row = await viewCountsStmt(env, u.id, Date.now()).first<Record<string, number | null>>();
  return json({ counts: unpackCounts(env, u, row, ctx) });
}

/**
 * Initial data for the web client in one request and one D1 batch: user name, sending identities,
 * sidebar counts, labels, and the initial view's list. Scoped strictly to `u.id`.
 */
export async function webBoot(env: Env, u: Caller, url: URL, ctx?: ExecutionContext): Promise<Response> {
  const view = url.searchParams.get("view") ?? "inbox";
  const label = url.searchParams.get("label") ?? "";
  const limit = Math.max(1, Math.min(Math.trunc(Number(url.searchParams.get("limit"))) || 50, MAX_PAGE_LIMIT));
  const now = Date.now();

  const stmts: D1PreparedStatement[] = [
    env.DB.prepare(
      `SELECT m.email, m.name FROM mailbox_members mm JOIN mailboxes m ON m.email = mm.email
       WHERE mm.user_id = ? ORDER BY mm.position, mm.created_at, mm.rowid`,
    ).bind(u.id),
    viewCountsStmt(env, u.id, now),
    listLabelsStmt(env, u.id),
  ];

  const isPile = (VIEWS as readonly string[]).includes(view);
  if (isPile) {
    stmts.push(pileListStmt(env, u.id, view as View, now, Number.MAX_SAFE_INTEGER, limit));
  } else if (view === "screener") {
    stmts.push(screenerStmt(env, u.id));
  } else if (view === "drafts") {
    stmts.push(listDraftsStmt(env, u.id, { limit }));
  } else if (view === "sent") {
    stmts.push(
      env.DB.prepare(
        withHasDraft(
          `SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND last_sent_at IS NOT NULL ORDER BY last_sent_at DESC, rowid DESC LIMIT ?`,
        ),
      ).bind(u.id, limit),
    );
  } else if (view === "archive") {
    stmts.push(
      env.DB.prepare(
        withHasDraft(`SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND folder = 'archive' ORDER BY last_at DESC, rowid DESC LIMIT ?`),
      ).bind(u.id, limit),
    );
  } else if (view === "starred") {
    stmts.push(
      env.DB.prepare(
        withHasDraft(
          `SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND folder != 'blocked' AND starred = 1 ORDER BY last_at DESC, rowid DESC LIMIT ?`,
        ),
      ).bind(u.id, limit),
    );
  } else if (view === "label" && label) {
    stmts.push(
      env.DB.prepare(
        withHasDraft(
          `SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND folder != 'blocked' AND ${LABELLED} ORDER BY last_at DESC, rowid DESC LIMIT ?`,
        ),
      ).bind(u.id, label, label, limit),
    );
  }

  const res = await env.DB.batch(stmts);
  const identities = res[0].results as { name: string; email: string }[];
  const counts = unpackCounts(env, u, res[1].results[0] as Record<string, number | null> | undefined, ctx);
  const userLabels = res[2].results as (Label & { threads: number; unread: number })[];

  const out: Record<string, unknown> = {
    user: { name: u.name },
    identities,
    counts,
    labels: userLabels,
    view,
  };

  if (isPile) {
    const threads = (res[3].results as PileRow[]).map(pileSummary);
    out.threads = userLabels.length && threads.length ? await withLabels(env, u.id, threads) : threads;
  } else if (view === "screener") {
    out.senders = (res[3].results as Record<string, unknown>[]).map((r) => ({ ...r, name: r.name ?? "" }));
  } else if (view === "drafts") {
    Object.assign(out, draftPage(res[3].results as DraftListRow[], limit));
  } else if (res[3]) {
    const rows = res[3].results as ThreadRow[];
    const mapped = view === "sent" ? rows.map((t) => ({ ...threadSummary(t), last_at: t.last_sent_at as number })) : rows.map(threadSummary);
    out.threads = userLabels.length && mapped.length ? await withLabels(env, u.id, mapped) : mapped;
  }

  return json(out);
}

/** A thread's flag, set or cleared; a 404 when the thread isn't the caller's. */
async function setFlag(env: Env, u: Caller, id: string, sql: string, binds: unknown[]): Promise<Response> {
  const res = await env.DB.prepare(`UPDATE threads SET ${sql} WHERE id = ? AND user_id = ?`).bind(...binds, id, u.id).run();
  return res.meta.changes ? json({ ok: true }) : error("not found", 404);
}

// ---------- a message's body, framed ----------

/** Elements that carry or load something other than mail to read: gone, with what they hold. */
const DROPPED = "script, noscript, iframe, frame, frameset, object, embed, applet, meta, base, link, input, button, select, textarea, portal, template";
const URL_ATTRS = new Set(["href", "src", "action", "formaction", "xlink:href", "background", "poster", "srcset"]);

/** Mail HTML with scripts, frames, forms and handlers taken out. The page's CSP forbids them all anyway. */
export async function sanitizeHtml(html: string): Promise<string> {
  const rewriter = new HTMLRewriter()
    .on(DROPPED, { element: (e) => void e.remove() })
    .on("form", { element: (e) => void e.removeAndKeepContent() })
    .on("*", {
      element(e) {
        const drop: string[] = [];
        for (const [name, value] of e.attributes) {
          const n = name.toLowerCase();
          if (n.startsWith("on")) drop.push(name);
          else if (URL_ATTRS.has(n) && /^\s*(javascript|vbscript|data:(?!image\/(png|jpe?g|gif|webp|avif|bmp)))/i.test(value)) drop.push(name);
        }
        for (const name of drop) e.removeAttribute(name);
      },
    })
    .on("a", {
      element(e) {
        e.setAttribute("target", "_blank");
        e.setAttribute("rel", "noopener noreferrer");
      },
    });
  return rewriter.transform(new Response(html, { headers: { "content-type": "text/html; charset=utf-8" } })).text();
}

const MAIL_STYLE = `html{background:#fff;color:#1f2328;color-scheme:light}body{margin:0;padding:16px 18px;font:15px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;overflow-wrap:anywhere}img{max-width:100%;height:auto}pre{white-space:pre-wrap}blockquote{margin:0 0 0 .6em;padding-left:.8em;border-left:3px solid #d0d7de;color:#57606a}a{color:#0969da}`;

/**
 * The body page's rules: nothing runs, nothing is sent anywhere, and images come from the message itself unless the
 * reader asked for remote ones. The frame may be read by the page that frames it (to fit its height), never script it.
 */
export function bodyPolicy(remote: boolean): string {
  return [
    "default-src 'none'",
    `img-src data:${remote ? " https: http:" : ""}`,
    "style-src 'unsafe-inline'",
    "font-src data:",
    "base-uri 'none'",
    "form-action 'none'",
    "frame-ancestors 'self'",
    "sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox",
  ].join("; ");
}

async function messageBody(env: Env, u: Caller, id: string, remote: boolean): Promise<Response> {
  const [m] = await loadMessages(env, "id = ? AND user_id = ?", [id, u.id]);
  if (!m) return error("not found", 404);
  const html = m.html ?? textToHtml(m.text ?? "");
  const page = `<!doctype html><html><head><meta charset="utf-8"><base target="_blank"><style>${MAIL_STYLE}</style></head><body>${await sanitizeHtml(html)}</body></html>`;
  return new Response(page, {
    headers: {
      "content-type": "text/html; charset=utf-8",
      "content-security-policy": bodyPolicy(remote),
      "x-content-type-options": "nosniff",
      "referrer-policy": "no-referrer",
      "cache-control": "private, no-store",
    },
  });
}

// ---------- an attachment shown ----------

/** Types a browser shows without running anything of the file's: pictures, PDFs and plain text. SVG can script. */
const PREVIEWABLE = /^(image\/(png|jpeg|gif|webp|avif|bmp)|application\/pdf|text\/plain|text\/csv)$/;

async function preview(env: Env, u: Caller, id: string): Promise<Response> {
  const a = await env.DB.prepare(
    `SELECT a.filename, a.mime_type, a.r2_key FROM attachments a JOIN messages m ON m.id = a.message_id WHERE a.id = ?1 AND m.user_id = ?2
     UNION ALL
     SELECT a.filename, a.mime_type, a.r2_key FROM draft_attachments a JOIN drafts d ON d.id = a.draft_id WHERE a.id = ?1 AND d.user_id = ?2
     LIMIT 1`,
  )
    .bind(id, u.id)
    .first<{ filename: string; mime_type: string; r2_key: string }>();
  if (!a) return error("not found", 404);
  const type = a.mime_type.toLowerCase();
  if (!PREVIEWABLE.test(type)) return error("this kind of file can't be previewed; download it", 415);
  const obj = await env.BUCKET.get(a.r2_key);
  if (!obj) return error("not found", 404);
  const pdf = type === "application/pdf";
  return new Response(obj.body, {
    headers: {
      "content-type": type.startsWith("text/") ? "text/plain; charset=utf-8" : type,
      "content-disposition": `inline; filename*=UTF-8''${encodeURIComponent(a.filename)}`,
      "x-content-type-options": "nosniff",
      // A browser's PDF viewer does not run inside a sandbox; nothing else needs more than to be drawn.
      "content-security-policy": pdf ? "default-src 'none'; object-src 'self'; frame-ancestors 'self'" : "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'self'; sandbox",
      "cache-control": "private, no-store",
    },
  });
}

// ---------- undo send ----------

/** Sends a draft whose time has come, once: whoever takes it from waiting sends it. */
export async function sendIfDue(env: Env, u: Caller, id: string, ctx?: ExecutionContext): Promise<void> {
  const taken = await env.DB.prepare("UPDATE drafts SET send_at = -1, send_error = NULL WHERE id = ? AND user_id = ? AND send_at > 0 AND send_at <= ?")
    .bind(id, u.id, Date.now())
    .run();
  if (!taken.meta.changes) return;
  let res: Response;
  try {
    res = await sendTaken(env, u, id, ctx);
  } catch (err) {
    res = error(`send failed: ${String(err)}`, 500);
  }
  // Sent; or it may have been, and sendTaken kept it from being sent again, saying why.
  if (res.status === 200 || mayHaveSent(res)) return;
  const why = ((await res.json().catch(() => ({}))) as { error?: string }).error ?? `send failed (${res.status})`;
  // Back among the drafts, saying why.
  await env.DB.prepare("UPDATE drafts SET send_at = NULL, send_error = ? WHERE id = ? AND user_id = ?").bind(why, id, u.id).run();
}

/**
 * Sends every due scheduled draft for `u` (called by `Watchers.alarm()`), returning the earliest remaining
 * future `send_at` timestamp (or `null` when none remain) so the Durable Object can re-arm its alarm.
 */
export async function sendDueDrafts(env: Env, u: Caller, ctx?: ExecutionContext): Promise<number | null> {
  const due = await env.DB.prepare("SELECT id FROM drafts WHERE user_id = ? AND send_at > 0 AND send_at <= ? ORDER BY send_at ASC")
    .bind(u.id, Date.now())
    .all<{ id: string }>();
  for (const d of due.results) await sendIfDue(env, u, d.id, ctx);
  const next = await env.DB.prepare("SELECT MIN(send_at) AS next FROM drafts WHERE user_id = ? AND send_at > 0")
    .bind(u.id)
    .first<{ next: number | null }>();
  return next?.next ?? null;
}

/** Fallback drain for any legacy overdue drafts scheduled before Durable Object alarms (or a missed alarm). */
export async function sendOverdue(env: Env, u: Caller, ctx?: ExecutionContext): Promise<void> {
  const due = await env.DB.prepare("SELECT id FROM drafts WHERE user_id = ? AND send_at > 0 AND send_at <= ? ORDER BY send_at ASC")
    .bind(u.id, Date.now() - 5000)
    .all<{ id: string }>();
  for (const d of due.results) await sendIfDue(env, u, d.id, ctx);
}

async function schedule(env: Env, u: Caller, req: Request, id: string, ctx: ExecutionContext | undefined): Promise<Response> {
  const row = await env.DB.prepare("SELECT send_at, send_error FROM drafts WHERE id = ? AND user_id = ?")
    .bind(id, u.id)
    .first<{ send_at: number | null; send_error: string | null }>();
  if (req.method === "GET") {
    // Gone is sent: a sent draft is removed.
    if (!row) return json({ state: "sent" });
    if (row.send_at && row.send_at > 0 && row.send_at <= Date.now() - 5000) {
      const drain = sendIfDue(env, u, id, ctx).catch((err) => console.error("overdue send", err));
      if (ctx) ctx.waitUntil(drain);
    }
    // Taken for sending with an error: it may have gone, and is not sent again (sendTaken in drafts.ts).
    const state = row.send_at === -1 ? (row.send_error ? "failed" : "sending") : row.send_at ? "scheduled" : row.send_error ? "failed" : "draft";
    return json({ state, send_at: row.send_at && row.send_at > 0 ? row.send_at : null, error: row.send_error });
  }
  if (!row) return error("draft not found", 404);
  if (req.method === "DELETE") {
    // Undo: back to a draft, if it has not started going.
    const res = await env.DB.prepare("UPDATE drafts SET send_at = NULL WHERE id = ? AND user_id = ? AND send_at > 0").bind(id, u.id).run();
    if (!res.meta.changes) return error("too late: it is already being sent", 409);
    if (env.WATCHERS) await scheduleSyncSendAlarm(env, u.id, ctx);
    return json({ ok: true });
  }
  if (req.method !== "POST") return error("method not allowed", 405);
  if (!env.WATCHERS) return error("scheduled sending needs the Watchers Durable Object", 500);
  const body = await readJson<{ delay?: unknown }>(req);
  const delay = Number(body?.delay ?? 10);
  if (!Number.isFinite(delay) || delay < 0 || delay > MAX_SEND_DELAY_S) return error(`delay must be 0 to ${MAX_SEND_DELAY_S} seconds`);
  if (row.send_at === -1) return error(row.send_error ?? "it is already being sent", 409);
  const at = Date.now() + Math.round(delay * 1000);
  // Checked again as it is written: a send that took it meanwhile must not find it waiting to be sent a second time.
  const set = await env.DB.prepare("UPDATE drafts SET send_at = ?, send_error = NULL WHERE id = ? AND user_id = ? AND (send_at IS NULL OR send_at > 0)")
    .bind(at, id, u.id)
    .run();
  if (!set.meta.changes) return error("it is already being sent", 409);
  try {
    await scheduleDraftSend(env, u.id, at);
  } catch (err) {
    // Never leave a draft marked scheduled without an armed Durable Object alarm.
    await env.DB.prepare("UPDATE drafts SET send_at = NULL WHERE id = ? AND user_id = ? AND send_at = ?").bind(id, u.id, at).run().catch(() => {});
    console.error("could not arm undo-send alarm", err);
    return error("could not schedule send", 503);
  }
  return json({ ok: true, send_at: at });
}

// ---------- who may sign in to the web client ----------

/** The Google addresses that sign in, and whose mail each opens. The admin signs in with Cloudflare instead. */
export async function webLogins(env: Env) {
  const rows = await env.DB.prepare(
    `SELECT l.email, u.name AS user, 'google' AS source FROM web_logins l JOIN users u ON u.id = l.user_id WHERE u.revoked_at IS NULL
     ORDER BY 2, 1`,
  ).all<{ email: string; user: string; source: string }>();
  return rows.results;
}

const EMAIL_RE = /^[^@\s]+@[^@\s]+\.[^@\s]+$/;

async function logins(env: Env, u: Caller, req: Request, email: string | null): Promise<Response> {
  if (!u.admin) return error("only the admin says who may sign in", 403);
  if (email === null) return req.method === "GET" ? json({ logins: await webLogins(env) }) : error("method not allowed", 405);
  if (!EMAIL_RE.test(email)) return error("invalid email address");
  if (req.method === "DELETE") {
    const res = await env.DB.prepare("DELETE FROM web_logins WHERE email = ?").bind(email).run();
    return res.meta.changes ? json({ ok: true }) : error("not found", 404);
  }
  if (req.method !== "PUT") return error("method not allowed", 405);
  const body = await readJson<{ user?: unknown }>(req);
  const user = typeof body?.user === "string" ? await findUser(env, body.user) : null;
  if (!user) return error("user must be the name of someone here", 404);
  if (user.id === OWNER) return error("the admin signs in with their Cloudflare account (`cloudmail web cloudflare`), not with Google");
  await env.DB.prepare("INSERT INTO web_logins (email, user_id, created_at) VALUES (?, ?, ?) ON CONFLICT (email) DO UPDATE SET user_id = excluded.user_id")
    .bind(email, user.id, Date.now())
    .run();
  return json({ ok: true, login: { email, user: user.name, source: "google" } });
}

/** How the web client's sign-in is set up (`cloudmail web cloudflare|google|status`). */
async function signIn(env: Env, u: Caller, req: Request): Promise<Response> {
  if (!u.admin) return error("only the admin sets up sign-in", 403);
  if (req.method === "PUT") {
    const body = await readJson<Record<string, unknown>>(req);
    if (!body) return error("invalid JSON");
    const fields = ["cloudflare_client_id", "admin_cloudflare_id", "google_client_id"] as const;
    const set = fields.filter((f) => body[f] !== undefined);
    for (const f of set) {
      if (typeof body[f] !== "string" || (body[f] !== "" && !CLIENT_ID_RE.test(body[f] as string))) return error(`${f} must be an ID, or "" to turn it off`);
    }
    if (set.includes("cloudflare_client_id") !== set.includes("admin_cloudflare_id") || !!body.cloudflare_client_id !== !!body.admin_cloudflare_id) {
      return error("cloudflare_client_id and admin_cloudflare_id go together");
    }
    if (set.length) {
      await env.DB.prepare(`UPDATE web_signin SET ${set.map((f) => `${f} = ?`).join(", ")}, updated_at = ? WHERE id = 1`)
        .bind(...set.map((f) => body[f]), Date.now())
        .run();
    }
  } else if (req.method !== "GET") {
    return error("method not allowed", 405);
  }
  const c = await signInConfig(env);
  return json({
    cloudflare: c.cloudflare_client_id ? { client_id: c.cloudflare_client_id, admin_id: c.admin_cloudflare_id } : null,
    google: c.google_client_id ? { client_id: c.google_client_id, secret_set: !!env.GOOGLE_CLIENT_SECRET } : null,
  });
}

function decoded(s: string): string {
  try {
    return normalizeEmail(decodeURIComponent(s));
  } catch {
    return "";
  }
}

/** The endpoints above, or null for a path that isn't one of them. */
export async function extras(env: Env, u: Caller, req: Request, url: URL, ctx?: ExecutionContext): Promise<Response | null> {
  const path = url.pathname;
  const method = req.method;
  let m: RegExpMatchArray | null;

  if (method === "GET" && path === "/api/views") return viewCounts(env, u, ctx);
  if (method === "GET" && (m = path.match(/^\/api\/views\/(\w+)$/))) {
    return (VIEWS as readonly string[]).includes(m[1]) ? listView(env, u, m[1] as View, url) : error(`view must be one of: ${VIEWS.join(", ")}`, 404);
  }

  if (method === "GET" && (m = path.match(/^\/api\/threads\/([\w-]+)\/state$/))) {
    const row = await env.DB.prepare("SELECT reply_later, set_aside, snoozed_until FROM threads WHERE id = ? AND user_id = ?")
      .bind(m[1], u.id)
      .first<{ reply_later: number; set_aside: number; snoozed_until: number | null }>();
    if (!row) return error("not found", 404);
    return json({ reply_later: !!row.reply_later, set_aside: !!row.set_aside, snoozed_until: row.snoozed_until });
  }
  if (method === "POST" && (m = path.match(/^\/api\/threads\/([\w-]+)\/(later|aside|snooze)$/))) {
    const body = await readJson<{ on?: unknown; until?: unknown }>(req);
    if (m[2] === "snooze") {
      const until = body?.until ?? null;
      if (until === null) return setFlag(env, u, m[1], "snoozed_until = NULL", []);
      if (typeof until !== "number" || !Number.isFinite(until) || until <= Date.now()) return error("until must be a time in the future (Unix ms), or null");
      // Read now; mail that comes meanwhile marks it unread and brings it back.
      return setFlag(env, u, m[1], "snoozed_until = ?, unread = 0", [Math.trunc(until)]);
    }
    if (typeof body?.on !== "boolean") return error("on must be true or false");
    return setFlag(env, u, m[1], `${m[2] === "later" ? "reply_later" : "set_aside"} = ?`, [body.on ? 1 : 0]);
  }

  if (method === "GET" && (m = path.match(/^\/api\/messages\/([\w-]+)\/body$/))) return messageBody(env, u, m[1], url.searchParams.get("images") === "1");
  if (method === "GET" && (m = path.match(/^\/api\/attachments\/([\w-]+)\/preview$/))) return preview(env, u, m[1]);
  if ((m = path.match(/^\/api\/drafts\/([\w-]+)\/schedule$/))) return schedule(env, u, req, m[1], ctx);

  if (path === "/api/web/signin") return signIn(env, u, req);
  if (path === "/api/web/logins") return logins(env, u, req, null);
  if ((m = path.match(/^\/api\/web\/logins\/([^/]+)$/))) return logins(env, u, req, decoded(m[1]));
  return null;
}
