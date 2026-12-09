/**
 * What the web client added to the API, for every client: HEY's piles (the Imbox, The Feed, the Paper Trail, Reply
 * Later, Set Aside) and Gmail's snooze and undo send; a message's body as a page of its own, safe to frame; and an
 * attachment shown rather than downloaded. The admin's list of who may sign in to the web client is here too.
 * Every query is scoped by the caller's user_id.
 */
import { sendTaken } from "./drafts";
import { loadMessages, mayHaveSent, readJson, THREAD_COLUMNS, type ThreadRow, threadSummary } from "./api";
import { withLabels } from "./labels";
import { CLIENT_ID_RE, signInConfig } from "./signin";
import { findUser, type Caller, OWNER } from "./users";
import { error, json, normalizeEmail, textToHtml } from "./util";

const VIEWS = ["imbox", "feed", "paper_trail", "reply_later", "set_aside", "snoozed"] as const;
type View = (typeof VIEWS)[number];
export const CATEGORIES = ["imbox", "feed", "paper_trail"] as const;

/** The longest an undo-send window may be: a Worker may finish work for 30 s after it has answered. */
export const MAX_SEND_DELAY_S = 30;

interface PileRow extends ThreadRow {
  category: string | null;
  reply_later: number;
  set_aside: number;
  snoozed_until: number | null;
  sort_at: number;
}

function pileSummary(t: PileRow) {
  return {
    ...threadSummary(t),
    category: t.category ?? "imbox",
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
const CATEGORY = "COALESCE(s.category, 'imbox')";

function viewWhere(view: View): string {
  switch (view) {
    case "imbox":
      return `t.folder = 'inbox' AND ${CATEGORY} = 'imbox' AND t.reply_later = 0 AND t.set_aside = 0 AND NOT ${SNOOZED}`;
    case "feed":
    case "paper_trail":
      // Neither needs clearing out: what was read stays, archived or not.
      return `t.folder IN ('inbox', 'archive') AND ${CATEGORY} = '${view}' AND t.reply_later = 0 AND t.set_aside = 0 AND NOT ${SNOOZED}`;
    case "reply_later":
      return "t.folder != 'blocked' AND t.reply_later = 1";
    case "set_aside":
      return "t.folder != 'blocked' AND t.set_aside = 1";
    case "snoozed":
      return `t.folder != 'blocked' AND ${SNOOZED}`;
  }
}

// A function, not a constant: api.ts imports this module, so its constants are not there yet when this one loads.
const pileSelect = () => `SELECT ${THREAD_COLUMNS}, s.category, t.reply_later, t.set_aside, t.snoozed_until,
  MAX(t.last_at, CASE WHEN t.snoozed_until IS NOT NULL AND t.snoozed_until <= ?1 THEN t.snoozed_until ELSE 0 END) AS sort_at
  FROM threads t LEFT JOIN senders s ON s.user_id = t.user_id AND s.email = t.sender_email`;

async function listView(env: Env, u: Caller, view: View, url: URL): Promise<Response> {
  const limit = Math.max(1, Math.min(Math.trunc(Number(url.searchParams.get("limit"))) || 50, 200));
  const before = Number(url.searchParams.get("before")) || Number.MAX_SAFE_INTEGER;
  const order = view === "snoozed" ? "t.snoozed_until ASC" : "sort_at DESC";
  const rows = await env.DB.prepare(
    `SELECT * FROM (${pileSelect()} WHERE t.user_id = ?2 AND ${viewWhere(view)}) WHERE sort_at < ?3 ORDER BY ${order.replace("t.", "")} LIMIT ?4`,
  )
    .bind(Date.now(), u.id, before, limit)
    .all<PileRow>();
  return json({ view, threads: await withLabels(env, u.id, rows.results.map(pileSummary)) });
}

async function viewCounts(env: Env, u: Caller): Promise<Response> {
  const count = (view: View, unread = false) =>
    `(SELECT COUNT(*) FROM threads t LEFT JOIN senders s ON s.user_id = t.user_id AND s.email = t.sender_email
      WHERE t.user_id = ?2 AND ${viewWhere(view)}${unread ? " AND t.unread = 1" : ""})`;
  const row = await env.DB.prepare(
    `SELECT ${count("imbox", true)} AS imbox_unread, ${count("feed", true)} AS feed_unread, ${count("paper_trail", true)} AS paper_trail_unread,
       ${count("reply_later")} AS reply_later, ${count("set_aside")} AS set_aside, ${count("snoozed")} AS snoozed,
       (SELECT COUNT(*) FROM senders s WHERE s.user_id = ?2 AND s.status != 'blocked'
          AND EXISTS (SELECT 1 FROM threads t WHERE t.user_id = ?2 AND t.sender_email = s.email AND t.folder = 'screener')) AS screener,
       (SELECT COUNT(*) FROM drafts WHERE user_id = ?2) AS drafts`,
  )
    .bind(Date.now(), u.id)
    .first();
  return json({ counts: row });
}

/** A thread's flag, set or cleared; a 404 when the thread isn't the caller's. */
async function setFlag(env: Env, u: Caller, id: string, sql: string, binds: unknown[]): Promise<Response> {
  const res = await env.DB.prepare(`UPDATE threads SET ${sql} WHERE id = ? AND user_id = ?`).bind(...binds, id, u.id).run();
  return res.meta.changes ? json({ ok: true }) : error("not found", 404);
}

// ---------- a message's body, framed ----------

/** Elements that carry or load something other than mail to read: gone, with what they hold. */
const DROPPED = "script, noscript, iframe, frame, frameset, object, embed, applet, meta, base, link, input, button, select, textarea, portal, template";
const URL_ATTRS = ["href", "src", "action", "formaction", "xlink:href", "background", "poster", "srcset"];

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
          else if (URL_ATTRS.includes(n) && /^\s*(javascript|vbscript|data:(?!image\/(png|jpe?g|gif|webp|avif|bmp)))/i.test(value)) drop.push(name);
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
  const a =
    (await env.DB.prepare("SELECT a.* FROM attachments a JOIN messages m ON m.id = a.message_id WHERE a.id = ? AND m.user_id = ?")
      .bind(id, u.id)
      .first<{ filename: string; mime_type: string; r2_key: string }>()) ??
    (await env.DB.prepare("SELECT a.* FROM draft_attachments a JOIN drafts d ON d.id = a.draft_id WHERE a.id = ? AND d.user_id = ?")
      .bind(id, u.id)
      .first<{ filename: string; mime_type: string; r2_key: string }>());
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
export async function sendIfDue(env: Env, u: Caller, id: string): Promise<void> {
  const taken = await env.DB.prepare("UPDATE drafts SET send_at = -1, send_error = NULL WHERE id = ? AND user_id = ? AND send_at > 0 AND send_at <= ?")
    .bind(id, u.id, Date.now())
    .run();
  if (!taken.meta.changes) return;
  let res: Response;
  try {
    res = await sendTaken(env, u, id);
  } catch (err) {
    res = error(`send failed: ${String(err)}`, 500);
  }
  // Sent; or it may have been, and sendTaken kept it from being sent again, saying why.
  if (res.status === 200 || mayHaveSent(res)) return;
  const why = ((await res.json().catch(() => ({}))) as { error?: string }).error ?? `send failed (${res.status})`;
  // Back among the drafts, saying why.
  await env.DB.prepare("UPDATE drafts SET send_at = NULL, send_error = ? WHERE id = ? AND user_id = ?").bind(why, id, u.id).run();
}

/** Sends the caller's drafts whose time has passed and that nothing sent: the net under a Worker stopped early. */
export async function sendOverdue(env: Env, u: Caller): Promise<void> {
  const due = await env.DB.prepare("SELECT id FROM drafts WHERE user_id = ? AND send_at > 0 AND send_at <= ?")
    .bind(u.id, Date.now() - 5000)
    .all<{ id: string }>();
  for (const d of due.results) await sendIfDue(env, u, d.id);
}

async function schedule(env: Env, u: Caller, req: Request, id: string, ctx: ExecutionContext | undefined): Promise<Response> {
  const row = await env.DB.prepare("SELECT send_at, send_error FROM drafts WHERE id = ? AND user_id = ?")
    .bind(id, u.id)
    .first<{ send_at: number | null; send_error: string | null }>();
  if (req.method === "GET") {
    // Gone is sent: a sent draft is removed.
    if (!row) return json({ state: "sent" });
    // Taken for sending with an error: it may have gone, and is not sent again (sendTaken in drafts.ts).
    const state = row.send_at === -1 ? (row.send_error ? "failed" : "sending") : row.send_at ? "scheduled" : row.send_error ? "failed" : "draft";
    return json({ state, send_at: row.send_at && row.send_at > 0 ? row.send_at : null, error: row.send_error });
  }
  if (!row) return error("draft not found", 404);
  if (req.method === "DELETE") {
    // Undo: back to a draft, if it has not started going.
    const res = await env.DB.prepare("UPDATE drafts SET send_at = NULL WHERE id = ? AND user_id = ? AND send_at > 0").bind(id, u.id).run();
    return res.meta.changes ? json({ ok: true }) : error("too late: it is already being sent", 409);
  }
  if (req.method !== "POST") return error("method not allowed", 405);
  if (!ctx) return error("scheduled sending needs the Worker's context", 500);
  const body = await readJson<{ delay?: unknown }>(req);
  const delay = Number(body?.delay ?? 10);
  if (!Number.isFinite(delay) || delay < 0 || delay > MAX_SEND_DELAY_S) return error(`delay must be 0 to ${MAX_SEND_DELAY_S} seconds`);
  if (row.send_at === -1) return error(row.send_error ?? "it is already being sent", 409);
  const at = Date.now() + Math.round(delay * 1000);
  await env.DB.prepare("UPDATE drafts SET send_at = ?, send_error = NULL WHERE id = ? AND user_id = ?").bind(at, id, u.id).run();
  ctx.waitUntil(
    (async () => {
      await new Promise((r) => setTimeout(r, Math.max(0, at - Date.now())));
      await sendIfDue(env, u, id);
    })(),
  );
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

  if (method === "GET" && path === "/api/views") return viewCounts(env, u);
  if (method === "GET" && (m = path.match(/^\/api\/views\/(\w+)$/))) {
    return (VIEWS as readonly string[]).includes(m[1]) ? listView(env, u, m[1] as View, url) : error(`view must be one of: ${VIEWS.join(", ")}`, 404);
  }

  if (method === "GET" && (m = path.match(/^\/api\/threads\/([\w-]+)\/state$/))) {
    const row = await env.DB.prepare(
      `SELECT t.reply_later, t.set_aside, t.snoozed_until, s.category FROM threads t
       LEFT JOIN senders s ON s.user_id = t.user_id AND s.email = t.sender_email WHERE t.id = ? AND t.user_id = ?`,
    )
      .bind(m[1], u.id)
      .first<{ reply_later: number; set_aside: number; snoozed_until: number | null; category: string | null }>();
    if (!row) return error("not found", 404);
    return json({ reply_later: !!row.reply_later, set_aside: !!row.set_aside, snoozed_until: row.snoozed_until, category: row.category ?? "imbox" });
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

  if (method === "POST" && (m = path.match(/^\/api\/senders\/([^/]+)\/category$/))) {
    const email = decoded(m[1]);
    if (!email.includes("@")) return error("invalid email address");
    const body = await readJson<{ category?: unknown }>(req);
    const category = body?.category;
    if (typeof category !== "string" || !(CATEGORIES as readonly string[]).includes(category)) return error(`category must be one of: ${CATEGORIES.join(", ")}`);
    // A sender never screened (mail to a direct mailbox) gets a row that decides nothing.
    await env.DB.prepare(
      `INSERT INTO senders (user_id, email, name, status, decided_at, created_at, category) VALUES (?, ?, NULL, 'pending', NULL, ?, ?)
       ON CONFLICT (user_id, email) DO UPDATE SET category = excluded.category`,
    )
      .bind(u.id, email, Date.now(), category === "imbox" ? null : category)
      .run();
    return json({ ok: true, category });
  }

  if (method === "GET" && (m = path.match(/^\/api\/messages\/([\w-]+)\/body$/))) return messageBody(env, u, m[1], url.searchParams.get("images") === "1");
  if (method === "GET" && (m = path.match(/^\/api\/attachments\/([\w-]+)\/preview$/))) return preview(env, u, m[1]);
  if ((m = path.match(/^\/api\/drafts\/([\w-]+)\/schedule$/))) return schedule(env, u, req, m[1], ctx);

  if (path === "/api/web/signin") return signIn(env, u, req);
  if (path === "/api/web/logins") return logins(env, u, req, null);
  if ((m = path.match(/^\/api\/web\/logins\/([^/]+)$/))) return logins(env, u, req, decoded(m[1]));
  return null;
}
