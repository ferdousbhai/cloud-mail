import { drafts } from "./drafts";
import { extras } from "./extras";
import { LABELLED, labels, listLabelsStmt, threadLabelsStmt, withLabels, type Label } from "./labels";
import { releaseSend, reserveSend } from "./limits";
import {
  allMailboxes,
  deleteMailbox,
  findMailbox,
  getSettings,
  isForwardTarget,
  mailboxes,
  memberIds,
  SEND_LIMITS,
  type SettingsPatch,
  shareMailbox,
  unshareMailbox,
  updateSettings,
  upsertMailbox,
} from "./mailboxes";
import { shareSent } from "./shared";
import { deleteThread, type NewMessage, setSenderStatus, storeMessage } from "./store";
import {
  authenticate,
  type Caller,
  createUser,
  findUser,
  issueInvite,
  listMachines,
  listUsers,
  NAME_RE,
  OWNER,
  redeemInvite,
  removeMachine,
  revokeUser,
} from "./users";
import {
  type Address,
  arrayBufferToBase64,
  byteLength,
  error,
  json,
  messageIdList,
  normalizeEmail,
  normalizeMessageId,
  parseAddressList,
  textToHtml,
} from "./util";
import { disconnectWatchers, openWatcher, scheduleNotifyWatchers } from "./watchers";

export interface ThreadRow {
  id: string;
  subject: string;
  folder: string;
  snippet: string | null;
  from_name: string | null;
  from_email: string | null;
  to_address: string | null;
  message_count: number;
  unread: number;
  has_attachments: number;
  last_at: number;
  last_sent_at: number | null;
  starred: number;
  has_draft: number;
}

interface MessageRow {
  id: string;
  thread_id: string;
  outgoing: number;
  message_id: string | null;
  in_reply_to: string | null;
  refs: string | null;
  from_name: string | null;
  from_email: string;
  to_json: string;
  cc_json: string;
  reply_to_json: string;
  subject: string;
  text_body: string | null;
  html_body: string | null;
  html_key: string | null;
  text_key: string | null;
  date: number;
  auth: string | null;
}

interface AttachmentRow {
  id: string;
  message_id: string;
  filename: string;
  mime_type: string;
  size: number;
  content_id: string | null;
  inline: number;
  r2_key: string;
}

/** Base thread columns without the correlated `has_draft` subquery (so callers can hoist `has_draft` after `LIMIT`). */
export const THREAD_BASE_COLUMNS = `t.id, t.user_id, t.subject, t.folder, t.snippet, t.from_name, t.from_email, t.to_address, t.message_count,
  t.unread, t.has_attachments, t.last_at, t.last_sent_at, t.starred`;

/**
 * A thread's columns, for a query on `threads t`. `has_draft`: a draft answers one of its messages and waits (one
 * whose undo window is running, or that is going out, is no longer waiting).
 */
export const THREAD_COLUMNS = `${THREAD_BASE_COLUMNS},
  EXISTS (SELECT 1 FROM messages dm CROSS JOIN drafts d ON d.reply_to_message_id = dm.id
    WHERE dm.thread_id = t.id AND d.user_id = t.user_id AND d.send_at IS NULL) AS has_draft`;

/** Wraps a `LIMIT`-bounded thread query on `THREAD_BASE_COLUMNS` so `has_draft` runs only on the returned page. */
export function withHasDraft(innerSql: string): string {
  return `SELECT page.*,
    EXISTS (SELECT 1 FROM messages dm CROSS JOIN drafts d ON d.reply_to_message_id = dm.id
      WHERE dm.thread_id = page.id AND d.user_id = page.user_id AND d.send_at IS NULL) AS has_draft
    FROM (${innerSql}) page`;
}

export function threadSummary(t: ThreadRow) {
  return {
    id: t.id,
    subject: t.subject,
    folder: t.folder,
    snippet: t.snippet ?? "",
    from: { name: t.from_name ?? "", email: t.from_email ?? "" },
    to_address: t.to_address ?? "",
    message_count: t.message_count,
    unread: !!t.unread,
    has_attachments: !!t.has_attachments,
    last_at: t.last_at,
    starred: !!t.starred,
    has_draft: !!t.has_draft,
    // Filled in by withLabels.
    labels: [] as { id: string; name: string; color: string }[],
  };
}

async function messageView(env: Env, m: MessageRow, atts: AttachmentRow[]) {
  const [r2Html, r2Text] = await Promise.all([
    !m.html_body && m.html_key ? env.BUCKET.get(m.html_key).then((o) => o?.text() ?? null) : Promise.resolve(null),
    m.text_key ? env.BUCKET.get(m.text_key).then((o) => o?.text() ?? null) : Promise.resolve(null),
  ]);
  let html = m.html_body ?? r2Html;
  const text = r2Text ?? m.text_body;

  if (html && html.includes("cid:")) {
    let budget = 8 * 1024 * 1024;
    const inlineCids: AttachmentRow[] = [];
    for (const a of atts) {
      if (!a.content_id || !html.includes(`cid:${a.content_id}`) || a.size > budget) continue;
      budget -= a.size;
      inlineCids.push(a);
    }
    const fetched = await Promise.all(
      inlineCids.map(async (a) => {
        const obj = await env.BUCKET.get(a.r2_key);
        return obj ? { a, buf: await obj.arrayBuffer() } : null;
      }),
    );
    for (const item of fetched) {
      if (!item) continue;
      const mime = MIME_RE.test(item.a.mime_type.toLowerCase()) ? item.a.mime_type.toLowerCase() : "application/octet-stream";
      const dataUri = `data:${mime};base64,${arrayBufferToBase64(item.buf)}`;
      html = html.split(`cid:${item.a.content_id}`).join(dataUri);
    }
  }

  return {
    id: m.id,
    thread_id: m.thread_id,
    outgoing: !!m.outgoing,
    from: { name: m.from_name ?? "", email: m.from_email },
    to: JSON.parse(m.to_json) as Address[],
    cc: JSON.parse(m.cc_json) as Address[],
    reply_to: JSON.parse(m.reply_to_json) as Address[],
    subject: m.subject,
    date: m.date,
    text,
    html,
    message_id: m.message_id ?? "",
    auth: m.auth ? JSON.parse(m.auth) : null,
    attachments: atts.map((a) => ({
      id: a.id,
      filename: a.filename,
      mime_type: a.mime_type,
      size: a.size,
      inline: !!a.inline,
    })),
  };
}

function buildMessages(env: Env, messages: MessageRow[], attachments: AttachmentRow[]) {
  const byMessage = new Map<string, AttachmentRow[]>();
  for (const a of attachments) {
    let list = byMessage.get(a.message_id);
    if (!list) {
      list = [];
      byMessage.set(a.message_id, list);
    }
    list.push(a);
  }
  return Promise.all(messages.map((m) => messageView(env, m, byMessage.get(m.id) ?? [])));
}

export async function loadMessages(env: Env, where: string, bind: unknown[]) {
  // A join rather than `IN (?, …)`: D1 allows 100 bound parameters, and threads can be longer.
  const [messages, atts] = await env.DB.batch([
    env.DB.prepare(`SELECT * FROM messages WHERE ${where} ORDER BY date ASC`).bind(...bind),
    env.DB.prepare(`SELECT a.* FROM attachments a JOIN messages m ON m.id = a.message_id WHERE m.${where}`).bind(...bind),
  ]);
  const rows = messages.results as MessageRow[];
  if (rows.length === 0) return [];
  return buildMessages(env, rows, atts.results as AttachmentRow[]);
}

export function screenerStmt(env: Env, userId: string) {
  return env.DB.prepare(
    `SELECT s.email, s.name, COUNT(t.id) AS thread_count, MAX(t.last_at) AS last_at,
       (SELECT id FROM threads t2 WHERE t2.user_id = s.user_id AND t2.sender_email = s.email AND t2.folder = 'screener'
          ORDER BY t2.last_at DESC, t2.rowid DESC LIMIT 1) AS last_thread_id,
       (SELECT subject FROM threads t2 WHERE t2.user_id = s.user_id AND t2.sender_email = s.email AND t2.folder = 'screener'
          ORDER BY t2.last_at DESC, t2.rowid DESC LIMIT 1) AS last_subject
     FROM senders s JOIN threads t ON t.user_id = s.user_id AND t.sender_email = s.email AND t.folder = 'screener'
     WHERE s.user_id = ? AND s.status != 'blocked'
     GROUP BY s.email ORDER BY last_at DESC`,
  ).bind(userId);
}

const EMAIL_RE = /^[^@\s]+@[^@\s]+\.[^@\s]+$/;
/** The most rows one paginated list request returns, shared across threads, views, drafts and MCP. */
export const MAX_PAGE_LIMIT = 200;
/** A D1 row holds at most 2 MB; cap large text columns at half of that so a row never hits the limit. */
export const MAX_TEXT_BYTES = 1024 * 1024;
/** The highest sending limit the admin can set, an hour's or a day's. */
const MAX_SEND_LIMIT = 100_000;

function ftsQuery(q: string): string {
  return ftsWords(q).join(" ");
}

/** The search refinements of `GET /api/threads`, each a query parameter. */
const REFINEMENTS = ["from", "to", "subject", "exact", "any", "none", "date_since", "date_before", "in", "attachment", "starred", "label"] as const;

/**
 * Kinds of attached file, told apart by MIME type or file extension. The names are the CLI's `AttachmentKind`
 * (crates/cloudmail-api/src/search.rs).
 */
const ATTACHMENT_KINDS: Record<string, { mime: string[]; ext: string[] }> = {
  any: { mime: [], ext: [] },
  images: { mime: ["image/%"], ext: ["jpg", "jpeg", "png", "gif", "webp", "heic", "svg", "bmp", "tiff"] },
  pdfs: { mime: ["application/pdf"], ext: ["pdf"] },
  calendar_invites: { mime: ["text/calendar"], ext: ["ics"] },
  documents: {
    mime: ["application/msword", "application/vnd.openxmlformats-officedocument.wordprocessingml%", "application/vnd.oasis.opendocument.text", "application/rtf", "text/rtf"],
    ext: ["doc", "docx", "odt", "rtf", "txt", "md", "pages"],
  },
  spreadsheets: {
    mime: ["application/vnd.ms-excel", "application/vnd.openxmlformats-officedocument.spreadsheetml%", "application/vnd.oasis.opendocument.spreadsheet", "text/csv"],
    ext: ["xls", "xlsx", "ods", "csv", "numbers"],
  },
  presentations: {
    mime: ["application/vnd.ms-powerpoint", "application/vnd.openxmlformats-officedocument.presentationml%", "application/vnd.oasis.opendocument.presentation"],
    ext: ["ppt", "pptx", "odp", "key"],
  },
  media: { mime: ["audio/%", "video/%"], ext: ["mp3", "m4a", "wav", "ogg", "flac", "mp4", "mov", "m4v", "mkv", "webm", "avi"] },
  zip_files: {
    mime: ["application/zip", "application/x-zip-compressed", "application/gzip", "application/x-tar", "application/x-7z-compressed", "application/vnd.rar"],
    ext: ["zip", "gz", "tgz", "tar", "7z", "rar"],
  },
};

/** An FTS5 term a word: quoted, so nothing in it is syntax, and matched as a prefix. */
function ftsWords(q: string): string[] {
  return q
    .split(/\s+/)
    .map((w) => w.replace(/"/g, ""))
    .filter(Boolean)
    .map((w) => `"${w}"*`);
}

/**
 * The conditions a message must meet for a refined search, and the one its thread must (`folder`); an
 * error message for a value that isn't one. Text is found with instr(), not LIKE: D1 takes LIKE patterns
 * of at most 50 bytes.
 */
function refine(
  p: URLSearchParams,
  q: string | undefined,
): { folder: string; thread: string[]; threadBinds: string[]; where: string[]; binds: (string | number)[] } | string {
  const value = (name: (typeof REFINEMENTS)[number]) => p.get(name)?.trim() ?? "";
  const where: string[] = [];
  const binds: (string | number)[] = [];
  const fts = "SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?";

  const match: string[] = [...ftsWords(q ?? "")];
  const subject = ftsWords(value("subject"));
  if (subject.length) match.push(`subject : (${subject.join(" ")})`);
  const exact = value("exact").replace(/"/g, "").trim();
  if (exact) match.push(`"${exact}"`);
  const any = ftsWords(value("any"));
  if (any.length) match.push(`(${any.join(" OR ")})`);
  if (match.length) {
    where.push(`m.rowid IN (${fts})`);
    binds.push(match.join(" AND "));
  }
  const none = ftsWords(value("none"));
  if (none.length) {
    where.push(`m.rowid NOT IN (${fts})`);
    binds.push(none.join(" OR "));
  }

  const contains = (columns: string[], text: string) => {
    where.push(`(${columns.map((c) => `instr(lower(coalesce(${c}, '')), ?) > 0`).join(" OR ")})`);
    binds.push(...columns.map(() => text.toLowerCase()));
  };
  if (value("from")) contains(["m.from_email", "m.from_name"], value("from"));
  if (value("to")) contains(["m.to_json", "m.cc_json", "m.envelope_to"], value("to"));

  for (const [name, op] of [["date_since", ">"], ["date_before", "<"]] as const) {
    if (!value(name)) continue;
    const time = Number(value(name));
    if (!Number.isFinite(time)) return `${name} must be a time in Unix milliseconds`;
    where.push(`m.date ${op} ?`);
    binds.push(time);
  }

  // What the thread itself must be: starred, or carry a label.
  const thread: string[] = [];
  const threadBinds: string[] = [];
  if (value("starred")) {
    if (value("starred") !== "1") return "starred must be 1";
    thread.push("t.starred = 1");
  }
  if (value("label")) {
    thread.push(LABELLED);
    threadBinds.push(value("label"), value("label"));
  }

  let folder = "folder != 'blocked'";
  switch (value("in")) {
    case "":
      break;
    case "inbox":
    case "archive":
      folder = `folder = '${value("in")}'`;
      break;
    case "sent":
      where.push("m.outgoing = 1");
      break;
    default:
      return "in must be inbox, archive or sent";
  }

  if (value("attachment")) {
    const kind = ATTACHMENT_KINDS[value("attachment")];
    if (!kind) return `attachment must be one of: ${Object.keys(ATTACHMENT_KINDS).join(", ")}`;
    const tests = [...kind.mime.map((m) => `a.mime_type LIKE '${m}'`), ...kind.ext.map((e) => `lower(a.filename) LIKE '%.${e}'`)];
    where.push(`EXISTS (SELECT 1 FROM attachments a WHERE a.message_id = m.id AND a.inline = 0${tests.length ? ` AND (${tests.join(" OR ")})` : ""})`);
  }
  return { folder, thread, threadBinds, where, binds };
}

function asRecipient(a: Address) {
  return a.name ? { email: a.email, name: a.name } : a.email;
}

async function identities(env: Env, userId: string): Promise<Address[]> {
  return (await mailboxes(env, userId)).map(({ name, email }) => ({ name, email }));
}

/** decodeURIComponent that yields "" (an invalid address) instead of throwing on malformed input. */
function safeDecode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return "";
  }
}

export async function readJson<T>(req: Request): Promise<T | null> {
  try {
    return (await req.json()) as T;
  } catch {
    return null;
  }
}

function countsStmt(env: Env, userId: string) {
  return env.DB.prepare(
    `SELECT
       (SELECT COUNT(*) FROM senders s WHERE s.user_id = ?1 AND s.status != 'blocked'
          AND EXISTS (SELECT 1 FROM threads t WHERE t.user_id = ?1 AND t.sender_email = s.email AND t.folder = 'screener')) AS screener,
       (SELECT COUNT(*) FROM threads WHERE user_id = ?1 AND folder = 'inbox') AS inbox,
       (SELECT COUNT(*) FROM threads WHERE user_id = ?1 AND folder = 'inbox' AND unread = 1) AS inbox_unread`,
  ).bind(userId);
}

/**
 * Single-request bootstrap for API / desktop / bar clients: user role, sending identities, mailbox counts,
 * labels, pending Screener senders, and the requested folder's threads in one D1 batch. Scoped strictly to `u.id`.
 */
async function boot(env: Env, u: Caller, url: URL): Promise<Response> {
  const folder = url.searchParams.get("folder") ?? "inbox";
  const limit = Math.max(1, Math.min(Math.trunc(Number(url.searchParams.get("limit"))) || 50, MAX_PAGE_LIMIT));
  const unread = url.searchParams.get("unread") === "1" ? "AND unread = 1" : "";

  let threadsStmt: D1PreparedStatement;
  if (folder === "sent") {
    threadsStmt = env.DB.prepare(
      withHasDraft(
        `SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND last_sent_at IS NOT NULL ${unread} ORDER BY last_sent_at DESC, rowid DESC LIMIT ?`,
      ),
    ).bind(u.id, limit);
  } else if (folder === "all" || ["inbox", "archive", "screener", "blocked"].includes(folder)) {
    const [where, binds] = folder === "all" ? ["folder != 'blocked'", []] : ["folder = ?", [folder]];
    threadsStmt = env.DB.prepare(
      withHasDraft(
        `SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND ${where} ${unread} ORDER BY last_at DESC, rowid DESC LIMIT ?`,
      ),
    ).bind(u.id, ...binds, limit);
  } else {
    return error("unknown folder");
  }

  const [idRes, countsRes, labelsRes, screenerRes, threadsRes] = await env.DB.batch([
    env.DB.prepare(
      `SELECT m.email, m.name FROM mailbox_members mm JOIN mailboxes m ON m.email = mm.email
       WHERE mm.user_id = ? ORDER BY mm.position, mm.created_at, mm.rowid`,
    ).bind(u.id),
    countsStmt(env, u.id),
    listLabelsStmt(env, u.id),
    screenerStmt(env, u.id),
    threadsStmt,
  ]);

  const ids = idRes.results as Address[];
  const counts = (countsRes.results[0] ?? { screener: 0, inbox: 0, inbox_unread: 0 }) as {
    screener: number;
    inbox: number;
    inbox_unread: number;
  };
  const userLabels = labelsRes.results as (Label & { threads: number; unread: number })[];
  const screener = (screenerRes.results as Record<string, unknown>[]).map((r) => ({ ...r, name: r.name ?? "" }));
  const rows = threadsRes.results as ThreadRow[];
  const mapped = folder === "sent" ? rows.map((t) => ({ ...threadSummary(t), last_at: t.last_sent_at as number })) : rows.map(threadSummary);
  const threads = userLabels.length && mapped.length ? await withLabels(env, u.id, mapped) : mapped;

  return new Response(
    JSON.stringify({
      user: { name: u.name, role: u.admin ? "admin" : "user" },
      identities: ids,
      default_identity: ids[0] ?? null,
      counts,
      labels: userLabels,
      screener,
      threads,
    }),
    {
      status: 200,
      headers: {
        "content-type": "application/json; charset=utf-8",
        "cache-control": "private, no-store",
      },
    },
  );
}

async function listThreads(env: Env, u: Caller, url: URL): Promise<Response> {
  const folder = url.searchParams.get("folder") ?? "inbox";
  const limit = Math.max(1, Math.min(Math.trunc(Number(url.searchParams.get("limit"))) || 50, MAX_PAGE_LIMIT));
  const before = Number(url.searchParams.get("before")) || Number.MAX_SAFE_INTEGER;
  const q = url.searchParams.get("q")?.trim();
  const since = Number(url.searchParams.get("since")) || 0;
  const unread = url.searchParams.get("unread") === "1" ? "AND unread = 1" : "";

  const refinements = REFINEMENTS.filter((name) => url.searchParams.get(name)?.trim());
  if (refinements.length > 0) {
    // A search with refinements: threads with a message that meets every one of them (and the words).
    const refined = refine(url.searchParams, q);
    if (typeof refined === "string") return error(refined);
    const messageFilter = refined.where.length
      ? ` AND id IN (SELECT m.thread_id FROM messages m WHERE ${["m.user_id = ?", ...refined.where].join(" AND ")})`
      : "";
    const messageBinds = refined.where.length ? [u.id, ...refined.binds] : [];
    const found = await env.DB.prepare(
      withHasDraft(
        `SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND ${[refined.folder, ...refined.thread].join(" AND ")} AND last_at < ? AND last_at > ? ${unread}${messageFilter} ORDER BY last_at DESC, rowid DESC LIMIT ?`,
      ),
    )
      .bind(u.id, ...refined.threadBinds, before, since, ...messageBinds, limit)
      .all<ThreadRow>();
    // Naming those applied is how a client tells this worker from an older one, which ignored them.
    return json({ threads: await withLabels(env, u.id, found.results.map(threadSummary)), refinements });
  }

  let rows: D1Result<ThreadRow>;
  if (q) {
    const match = ftsQuery(q);
    if (!match) return json({ threads: [] });
    rows = await env.DB.prepare(
      withHasDraft(
        `SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND folder != 'blocked' AND last_at < ? AND last_at > ? ${unread} AND id IN (
           SELECT m.thread_id FROM messages_fts f JOIN messages m ON m.rowid = f.rowid WHERE messages_fts MATCH ? AND m.user_id = ?
         ) ORDER BY last_at DESC, rowid DESC LIMIT ?`,
      ),
    )
      .bind(u.id, before, since, match, u.id, limit)
      .all<ThreadRow>();
  } else if (folder === "sent") {
    rows = await env.DB.prepare(
      withHasDraft(
        `SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND last_sent_at IS NOT NULL AND last_sent_at < ? AND last_sent_at > ?
         ${unread} ORDER BY last_sent_at DESC, rowid DESC LIMIT ?`,
      ),
    )
      .bind(u.id, before, since, limit)
      .all<ThreadRow>();
    return json({ threads: await withLabels(env, u.id, rows.results.map((t) => ({ ...threadSummary(t), last_at: t.last_sent_at as number }))) });
  } else if (folder === "all" || ["inbox", "archive", "screener", "blocked"].includes(folder)) {
    const [where, binds] = folder === "all" ? ["folder != 'blocked'", []] : ["folder = ?", [folder]];
    rows = await env.DB.prepare(
      withHasDraft(
        `SELECT ${THREAD_BASE_COLUMNS} FROM threads t WHERE user_id = ? AND ${where} AND last_at < ? AND last_at > ?
         ${unread} ORDER BY last_at DESC, rowid DESC LIMIT ?`,
      ),
    )
      .bind(u.id, ...binds, before, since, limit)
      .all<ThreadRow>();
  } else {
    return error("unknown folder");
  }
  return json({ threads: await withLabels(env, u.id, rows.results.map(threadSummary)) });
}

interface SendBody {
  from?: string;
  to?: string[] | string;
  cc?: string[] | string;
  bcc?: string[] | string;
  subject?: string;
  text?: string;
  html?: string;
  reply_to_message_id?: string;
  attachments?: unknown;
}

// Cloudflare Email Service takes at most 5 MiB per message, attachments included once encoded, and 32
// attachments (developers.cloudflare.com/email-service/platform/limits/ and …/api/send-emails/workers-api/).
const MAX_MESSAGE_BYTES = 5 * 1024 * 1024;
export const MAX_ATTACHMENTS = 32;
// Headers, MIME boundaries and part headers, generously.
const MESSAGE_OVERHEAD = 16 * 1024;

export interface OutgoingAttachment {
  filename: string;
  mimeType: string;
  bytes: Uint8Array;
}

const MIME_RE = /^[a-z0-9][a-z0-9!#$&^_.+-]*\/[a-z0-9][a-z0-9!#$&^_.+-]*$/;
const BASE64_RE = /^[A-Za-z0-9+/]*={0,2}$/;
// Native where the runtime has it (far cheaper in CPU than atob for megabytes).
const fromBase64 = (Uint8Array as unknown as { fromBase64?: (s: string) => Uint8Array }).fromBase64;

/** Bytes once base64-encoded in 76-character lines, as a MIME part carries them. */
export function encodedSize(bytes: number): number {
  const b64 = Math.ceil(bytes / 3) * 4;
  return b64 + Math.ceil(b64 / 76) * 2;
}

function megabytes(n: number): string {
  return `${(n / (1024 * 1024)).toFixed(1)} MiB`;
}

/** A file name safe for a Content-Disposition header and for listing: one line, no path. */
function cleanFilename(name: string): string {
  const clean = name.replace(/[\u0000-\u001f\u007f]/g, "").replace(/[/\\]/g, "_").trim().slice(0, 255);
  return clean || "attachment";
}

export function parseAttachments(input: unknown): OutgoingAttachment[] | string {
  if (input === undefined || input === null) return [];
  if (!Array.isArray(input)) return "attachments must be an array";
  if (input.length > MAX_ATTACHMENTS) return `too many attachments (${input.length}); at most ${MAX_ATTACHMENTS}`;
  const out: OutgoingAttachment[] = [];
  for (const [i, a] of input.entries()) {
    const { filename, mime_type, content } = (a ?? {}) as { filename?: unknown; mime_type?: unknown; content?: unknown };
    if (typeof filename !== "string" || !filename.trim()) return `attachments[${i}].filename is required`;
    if (typeof content !== "string") return `attachments[${i}].content must be a base64 string`;
    const b64 = content.replace(/\s+/g, "");
    if (b64.length % 4 !== 0 || !BASE64_RE.test(b64)) return `attachments[${i}].content is not valid base64`;
    let bytes: Uint8Array;
    try {
      bytes = fromBase64 ? fromBase64.call(Uint8Array, b64) : Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    } catch {
      return `attachments[${i}].content is not valid base64`;
    }
    const type = typeof mime_type === "string" ? mime_type.trim().toLowerCase() : "";
    out.push({ filename: cleanFilename(filename), mimeType: MIME_RE.test(type) ? type : "application/octet-stream", bytes });
  }
  return out;
}

/** A message to send: what `POST /api/send` was asked for, or a saved draft. */
export interface Outgoing {
  from?: string;
  to: Address[];
  cc: Address[];
  bcc: Address[];
  subject?: string;
  text: string;
  html?: string;
  replyToMessageId?: string | null;
  attachments: OutgoingAttachment[];
}

/** Which of the user's mailboxes a message is from: the one asked for, or their first. */
export async function senderIdentity(env: Env, userId: string, asked?: string): Promise<{ from: Address; ids: Address[] } | null> {
  const ids = await identities(env, userId);
  const requested = asked ? (await parseAddressList(asked))[0] : ids[0];
  const identity = requested && ids.find((i) => i.email === requested.email);
  return identity ? { from: { email: identity.email, name: requested.name || identity.name }, ids } : null;
}

/** Why a message with these bodies and files is past the Email Service's limit, if it is. */
export function tooLarge(text: string, html: string, sizes: number[]): string | null {
  if (!sizes.length) return null;
  // Text and HTML bodies may be quoted-printable or base64 encoded: count them as base64.
  const bodies = encodedSize(byteLength(text)) + encodedSize(byteLength(html)) + MESSAGE_OVERHEAD;
  if (bodies + sizes.reduce((n, size) => n + encodedSize(size), 0) <= MAX_MESSAGE_BYTES) return null;
  const files = sizes.reduce((n, size) => n + size, 0);
  const room = Math.max(0, Math.floor(((MAX_MESSAGE_BYTES - bodies) * 3) / 4 / (78 / 76)));
  return `the attachments are too large (${megabytes(files)}): Cloudflare Email Service sends at most ${megabytes(MAX_MESSAGE_BYTES)} per message once encoded, which leaves about ${megabytes(room)} for attachments`;
}

/** Far past the message limit, so not worth reading (base64 makes attachments a third bigger in a request). */
export function oversized(req: Request): Response | null {
  if (Number(req.headers.get("content-length")) <= 2 * MAX_MESSAGE_BYTES) return null;
  return error(`the request is too large; a message can be at most ${megabytes(MAX_MESSAGE_BYTES)} with its attachments`, 413);
}

async function send(env: Env, u: Caller, req: Request, ctx?: ExecutionContext): Promise<Response> {
  const big = oversized(req);
  if (big) return big;
  const body = await readJson<SendBody>(req);
  if (!body) return error("invalid JSON");
  if (typeof body.text !== "string") return error("text is required");
  const attachments = parseAttachments(body.attachments);
  if (typeof attachments === "string") return error(attachments);
  const [to, cc, bcc] = await Promise.all([
    parseAddressList(body.to),
    parseAddressList(body.cc),
    parseAddressList(body.bcc),
  ]);
  return deliver(
    env,
    u,
    {
      from: body.from,
      to,
      cc,
      bcc,
      subject: body.subject,
      text: body.text,
      html: body.html,
      replyToMessageId: body.reply_to_message_id,
      attachments,
    },
    ctx,
  );
}

/**
 * The Email Service's errors that refuse a message before it goes: its documented codes but E_DELIVERY_FAILED and
 * E_INTERNAL_SERVER_ERROR. After any other failure, those two or one with no code, the message may have gone.
 */
const REFUSED = new Set([
  "E_VALIDATION_ERROR",
  "E_FIELD_MISSING",
  "E_TOO_MANY_RECIPIENTS",
  "E_TOO_MANY_ATTACHMENTS",
  "E_SENDER_NOT_VERIFIED",
  "E_SENDER_DOMAIN_NOT_AVAILABLE",
  "E_SENDER_DOMAIN_NOT_CONFIGURED",
  "E_EMAIL_SENDING_NOT_READY",
  "E_RECIPIENT_NOT_ALLOWED",
  "E_RECIPIENT_PLAN_RESTRICTED",
  "E_RECIPIENT_SUPPRESSED",
  "E_ACCOUNT_SUSPENDED",
  "E_CONTENT_TOO_LARGE",
  "E_RATE_LIMIT_EXCEEDED",
  "E_DAILY_LIMIT_EXCEEDED",
  "E_HEADER_NOT_ALLOWED",
  "E_HEADER_USE_API_FIELD",
  "E_HEADER_VALUE_INVALID",
  "E_HEADER_VALUE_TOO_LONG",
  "E_HEADER_NAME_INVALID",
  "E_HEADERS_TOO_LARGE",
  "E_HEADERS_TOO_MANY",
]);

/** deliver()'s failures after which the message may have gone all the same. */
const unsure = new WeakSet<Response>();

/** Whether deliver() failed in a way that may have sent the message: then it must not be sent again unasked. */
export function mayHaveSent(res: Response): boolean {
  return unsure.has(res);
}

/** Sends a message and keeps it in Sent. */
export async function deliver(env: Env, u: Caller, msg: Outgoing, ctx?: ExecutionContext): Promise<Response> {
  const { to, cc, bcc, attachments } = msg;
  if (to.length + cc.length + bcc.length === 0) return error("no recipients");
  const [sender, original] = await Promise.all([
    senderIdentity(env, u.id, msg.from),
    msg.replyToMessageId
      ? env.DB.prepare("SELECT * FROM messages WHERE id = ? AND user_id = ?").bind(msg.replyToMessageId, u.id).first<MessageRow>()
      : Promise.resolve(null),
  ]);
  if (!sender) return error("from must be one of your mailboxes");
  const { from, ids } = sender;
  if (msg.replyToMessageId && !original) return error("reply_to_message_id not found", 404);

  const headers: Record<string, string> = {};
  let refs: string[] = [];
  if (original?.message_id) {
    refs = [...messageIdList(original.refs), original.message_id].slice(-20);
    headers["In-Reply-To"] = original.message_id;
    headers["References"] = refs.join(" ");
  }

  const subject = msg.subject?.trim() || "(no subject)";
  const html = msg.html ?? textToHtml(msg.text);
  const large = tooLarge(msg.text, html, attachments.map((a) => a.bytes.length));
  if (large) return error(large, 413);
  const place = await reserveSend(env, u.id);
  if (place instanceof Response) return place;

  let result: EmailSendResult;
  try {
    result = await env.EMAIL.send({
      from,
      to: to.map(asRecipient),
      cc: cc.length ? cc.map(asRecipient) : undefined,
      bcc: bcc.length ? bcc.map(asRecipient) : undefined,
      subject,
      text: msg.text,
      html,
      headers,
      attachments: attachments.length
        ? // Bytes, not base64: the deployed Email Service sends a string content as the file's literal text.
          attachments.map((a) => ({ disposition: "attachment" as const, filename: a.filename, type: a.mimeType, content: a.bytes }))
        : undefined,
    });
  } catch (err) {
    const e = err as { code?: string; message?: string };
    const status = e.code === "E_CONTENT_TOO_LARGE" ? 413 : e.code === "E_TOO_MANY_ATTACHMENTS" ? 400 : 502;
    const res = error(`send failed: ${e.code ?? ""} ${e.message ?? String(err)}`.trim(), status);
    // Refused outright, it never went. Any other failure may have come after it went, so it keeps its place.
    if (REFUSED.has(e.code ?? "")) await releaseSend(env, place).catch((why) => console.error("send refused, its place not given back", why));
    else unsure.add(res);
    return res;
  }

  // The mail has gone out. Anything failing from here must not look like a failed send, or a
  // client would retry and send it twice.
  try {
    const kept: NewMessage = {
      userId: u.id,
      outgoing: true,
      messageId: normalizeMessageId(result.messageId) ?? `<${result.messageId}>`,
      inReplyTo: original?.message_id ?? null,
      refs,
      from,
      to,
      cc,
      replyTo: [],
      envelopeTo: null,
      subject,
      text: msg.text,
      html,
      date: Date.now(),
      raw: null,
      attachments: attachments.map((a) => ({ filename: a.filename, mimeType: a.mimeType, content: a.bytes, contentId: null, inline: false })),
      threadId: original?.thread_id,
      // A new conversation you start isn't something to act on; replies bring it to the inbox.
      newThreadFolder: "archive",
      markRead: true,
    };
    const { id, threadId, attachments: storedAttachments } = await storeMessage(env, kept);

    // Anyone you write to is screened in.
    const ownEmails = new Set(ids.map((i) => i.email));
    const uniqueRecipients = new Map<string, Address>();
    for (const r of [...to, ...cc, ...bcc]) {
      if (!ownEmails.has(r.email) && !uniqueRecipients.has(r.email)) uniqueRecipients.set(r.email, r);
    }
    const approveRecipients = async () => {
      if (!uniqueRecipients.size) return;
      const emails = [...uniqueRecipients.keys()];
      const approved = new Set(
        (
          await env.DB.prepare(
            "SELECT email FROM senders WHERE user_id = ? AND status = 'approved' AND email IN (SELECT value FROM json_each(?))",
          )
            .bind(u.id, JSON.stringify(emails))
            .all<{ email: string }>()
        ).results.map((r) => r.email),
      );
      const toApprove = emails.filter((e) => !approved.has(e));
      if (!toApprove.length) return;
      const now = Date.now();
      await env.DB.batch(
        toApprove.flatMap((e) => [
          env.DB.prepare(
            `INSERT INTO senders (user_id, email, name, status, decided_at, created_at) VALUES (?, ?, ?, 'approved', ?, ?)
             ON CONFLICT (user_id, email) DO UPDATE SET status = excluded.status, decided_at = excluded.decided_at,
               name = COALESCE(senders.name, excluded.name)`,
          ).bind(u.id, e, uniqueRecipients.get(e)!.name || null, now, now),
          env.DB.prepare(
            `UPDATE threads SET unread = CASE WHEN folder = 'blocked' THEN 1 ELSE unread END, folder = 'inbox'
             WHERE user_id = ? AND sender_email = ? AND folder IN ('screener', 'blocked')`,
          ).bind(u.id, e),
        ]),
      );
    };

    await Promise.all([
      // Your own reply moves the thread's activity too, as a watcher reading `since` would see.
      scheduleNotifyWatchers(env, u.id, ctx),
      approveRecipients(),
      // From a shared mailbox, its other members keep it too.
      shareSent(env, u.id, kept, ctx),
    ]);
    const message = {
      id,
      thread_id: threadId,
      outgoing: true,
      from: { name: kept.from.name ?? "", email: kept.from.email },
      to: kept.to,
      cc: kept.cc,
      reply_to: kept.replyTo,
      subject: kept.subject,
      date: kept.date,
      text: kept.text,
      html: kept.html,
      message_id: kept.messageId ?? "",
      auth: null,
      attachments: storedAttachments,
    };
    return json({ ok: true, thread_id: threadId, message });
  } catch (err) {
    console.error("sent but not stored", err);
    return json({
      ok: true,
      thread_id: original?.thread_id ?? null,
      message: null,
      warning: "it couldn't be saved to Sent",
    });
  }
}

/**
 * The API. `signedIn` is a caller someone else has already identified (the web client's own sign-in); without it
 * the request needs a bearer token.
 */
export async function handleApi(req: Request, env: Env, ctx?: ExecutionContext, signedIn?: Caller): Promise<Response> {
  const url = new URL(req.url);
  const path = url.pathname;

  const method = req.method;
  let m: RegExpMatchArray | null;

  if (path === "/health") return json({ ok: true });
  // Someone opened an invite link in a browser: say what to do with it. Says nothing about the code.
  if (method === "GET" && path.startsWith("/invite/")) {
    return new Response(
      `This is an invitation to read your mail with Cloudmail.\n\nOn your computer, install Cloudmail and run:\n\n  cloudmail connect ${url.origin}${path}\n`,
      { headers: { "content-type": "text/plain; charset=utf-8" } },
    );
  }
  if (!path.startsWith("/api/")) return error("not found", 404);

  // The one call without a token: trading an invite for one.
  if (method === "POST" && path === "/api/connect") {
    const body = await readJson<{ code?: unknown; machine?: unknown }>(req);
    const code = typeof body?.code === "string" ? body.code.trim() : "";
    const redeemed = code ? await redeemInvite(env, code, typeof body?.machine === "string" ? body.machine : "") : null;
    if (!redeemed) return error("this invite is invalid, used or expired; ask for a new one", 403);
    return json({ ok: true, ...redeemed });
  }

  const auth = req.headers.get("authorization") ?? "";
  const u = signedIn ?? (await authenticate(env, auth.startsWith("Bearer ") ? auth.slice(7) : ""));
  if (!u) return error("unauthorized", 401);
  const more =
    (await extras(env, u, req, url, ctx)) ??
    (await labels(env, u, req, url, ctx)) ??
    (path === "/api/mcp/clients" || path.startsWith("/api/mcp/clients/") ? await (await import("./oauth")).connections(env, u, req, url) : null);
  if (more) return more;

  // `cloudmail watch`: a WebSocket on which the caller's own object says the moment their mail changes.
  if (method === "GET" && path === "/api/watch") return openWatcher(env, u.id, u.machine, req);
  if (method === "GET" && path === "/api/me") return json({ user: { name: u.name, role: u.admin ? "admin" : "user" } });
  if (method === "GET" && path === "/api/boot") return boot(env, u, url);
  // Your own machines: each has its own token, so adding one never signs another out.
  if (path === "/api/machines") {
    if (method === "GET") return json({ machines: await listMachines(env, u) });
    // A one-time link that `cloudmail connect` on the new machine trades for its token.
    if (method === "POST") return json({ ok: true, invite: await issueInvite(env, u.id, url.origin) });
    return error("not found", 404);
  }
  if (method === "DELETE" && (m = path.match(/^\/api\/machines\/([\w-]+)$/))) {
    if (!(await removeMachine(env, u.id, m[1]))) return error("not found", 404);
    await disconnectWatchers(env, u.id, m[1]);
    return json({ ok: true });
  }
  if (path === "/api/users" || path.startsWith("/api/users/")) {
    if (!u.admin) return error("only the admin manages users", 403);
    return users(env, req, url);
  }

  if (method === "GET" && path === "/api/counts") {
    const row = await countsStmt(env, u.id).first<{ screener: number; inbox: number; inbox_unread: number }>();
    return json(row);
  }

  if (method === "GET" && path === "/api/threads") return listThreads(env, u, url);

  if ((m = path.match(/^\/api\/threads\/([\w-]+)$/))) {
    const id = m[1];
    if (method === "GET") {
      const wantState = url.searchParams.get("state") === "1";
      const [threadRes, labelRes, msgRes, attRes, notesRes] = await env.DB.batch([
        env.DB.prepare(
          `SELECT ${THREAD_COLUMNS}${wantState ? ", t.reply_later, t.set_aside, t.snoozed_until" : ""} FROM threads t WHERE id = ? AND user_id = ?`,
        ).bind(id, u.id),
        threadLabelsStmt(env, u.id, id),
        env.DB.prepare("SELECT * FROM messages WHERE thread_id = ? AND user_id = ? ORDER BY date ASC").bind(id, u.id),
        env.DB.prepare("SELECT a.* FROM attachments a JOIN messages m ON m.id = a.message_id WHERE m.thread_id = ? AND m.user_id = ?").bind(id, u.id),
        env.DB.prepare(
          `SELECT m.reply_notes FROM mailboxes m JOIN mailbox_members mm ON mm.email = m.email
           JOIN threads t ON lower(trim(t.to_address)) = m.email
           WHERE t.id = ? AND t.user_id = ? AND mm.user_id = ? LIMIT 1`,
        ).bind(id, u.id, u.id),
      ]);
      const t = (threadRes.results as (ThreadRow & { reply_later?: number; set_aside?: number; snoozed_until?: number | null })[])[0];
      if (!t) return error("not found", 404);
      const thread = { ...threadSummary(t), labels: labelRes.results as Label[] };
      const messages = await buildMessages(env, msgRes.results as MessageRow[], attRes.results as AttachmentRow[]);
      const reply_notes = (notesRes.results as { reply_notes: string }[])[0]?.reply_notes ?? "";
      return json({
        thread,
        messages,
        reply_notes,
        ...(wantState ? { state: { reply_later: !!t.reply_later, set_aside: !!t.set_aside, snoozed_until: t.snoozed_until ?? null } } : {}),
      });
    }
    if (method === "DELETE") {
      if (!(await deleteThread(env, u.id, id))) return error("not found", 404);
      await scheduleNotifyWatchers(env, u.id, ctx);
      return json({ ok: true });
    }
  }

  if (method === "POST" && (m = path.match(/^\/api\/threads\/([\w-]+)\/move$/))) {
    const body = await readJson<{ folder?: string }>(req);
    if (body?.folder !== "inbox" && body?.folder !== "archive") return error("folder must be inbox or archive");
    // Only between Inbox and Archive: a Screener or Blocked thread leaves by deciding on its sender.
    const res = await env.DB.prepare("UPDATE threads SET folder = ? WHERE id = ? AND user_id = ? AND folder IN ('inbox', 'archive')")
      .bind(body.folder, m[1], u.id)
      .run();
    if (res.meta.changes) {
      await scheduleNotifyWatchers(env, u.id, ctx);
      return json({ ok: true });
    }
    const t = await env.DB.prepare("SELECT folder FROM threads WHERE id = ? AND user_id = ?").bind(m[1], u.id).first<{ folder: string }>();
    if (!t) return error("not found", 404);
    return error(`this thread is in ${t.folder}; approve or block its sender instead (POST /api/senders/:email)`, 409);
  }

  if (method === "POST" && (m = path.match(/^\/api\/threads\/([\w-]+)\/read$/))) {
    const body = await readJson<{ unread?: boolean }>(req);
    const res = await env.DB.prepare("UPDATE threads SET unread = ? WHERE id = ? AND user_id = ?").bind(body?.unread ? 1 : 0, m[1], u.id).run();
    if (!res.meta.changes) return error("not found", 404);
    await scheduleNotifyWatchers(env, u.id, ctx);
    return json({ ok: true });
  }

  if (method === "GET" && path === "/api/screener") {
    const rows = await screenerStmt(env, u.id).all();
    return json({ senders: rows.results.map((r) => ({ ...r, name: r.name ?? "" })) });
  }

  if (method === "GET" && path === "/api/senders") {
    const status = url.searchParams.get("status") ?? "approved";
    const rows = await env.DB.prepare(
      "SELECT email, COALESCE(name, '') AS name, status, decided_at FROM senders WHERE user_id = ? AND status = ? ORDER BY decided_at DESC",
    )
      .bind(u.id, status)
      .all();
    return json({ senders: rows.results });
  }

  if (method === "POST" && (m = path.match(/^\/api\/senders\/([^/]+)$/))) {
    const email = normalizeEmail(safeDecode(m[1]));
    if (!email.includes("@")) return error("invalid email address");
    const body = await readJson<{ status?: string }>(req);
    if (body?.status !== "approved" && body?.status !== "blocked") return error("status must be approved or blocked");
    const moved = await setSenderStatus(env, u.id, email, null, body.status);
    await scheduleNotifyWatchers(env, u.id, ctx);
    return json({ ok: true, moved });
  }

  if (method === "POST" && path === "/api/send") return send(env, u, req, ctx);

  if (path === "/api/drafts" || path.startsWith("/api/drafts/")) return drafts(env, u, req, path, url, ctx);

  if (method === "GET" && (m = path.match(/^\/api\/attachments\/([\w-]+)$/))) {
    // A sent or received message's file, or a draft's.
    const a = await env.DB.prepare(
      `SELECT a.filename, a.mime_type, a.r2_key FROM attachments a JOIN messages m ON m.id = a.message_id WHERE a.id = ?1 AND m.user_id = ?2
       UNION ALL
       SELECT a.filename, a.mime_type, a.r2_key FROM draft_attachments a JOIN drafts d ON d.id = a.draft_id WHERE a.id = ?1 AND d.user_id = ?2
       LIMIT 1`,
    )
      .bind(m[1], u.id)
      .first<{ filename: string; mime_type: string; r2_key: string }>();
    const obj = a && (await env.BUCKET.get(a.r2_key));
    if (!a || !obj) return error("not found", 404);
    return new Response(obj.body, {
      headers: {
        "content-type": a.mime_type,
        "content-disposition": `attachment; filename*=UTF-8''${encodeURIComponent(a.filename)}`,
      },
    });
  }

  if (method === "GET" && (m = path.match(/^\/api\/messages\/([\w-]+)\/raw$/))) {
    const row = await env.DB.prepare("SELECT raw_key FROM messages WHERE id = ? AND user_id = ?")
      .bind(m[1], u.id)
      .first<{ raw_key: string | null }>();
    const obj = row?.raw_key && (await env.BUCKET.get(row.raw_key));
    if (!obj) return error("not found", 404);
    return new Response(obj.body, {
      headers: { "content-type": "message/rfc822", "content-disposition": `attachment; filename="${m[1]}.eml"` },
    });
  }

  if (method === "GET" && path === "/api/identities") {
    const ids = await identities(env, u.id);
    return json({ identities: ids, default: ids[0] ?? null });
  }

  if (method === "GET" && path === "/api/mailboxes") {
    // The admin can see every mailbox and who shares it.
    const all = u.admin && url.searchParams.get("all") === "1";
    return json({ mailboxes: all ? await allMailboxes(env) : await mailboxes(env, u.id) });
  }

  if ((m = path.match(/^\/api\/mailboxes\/([^/]+)$/))) {
    const email = normalizeEmail(safeDecode(m[1]));
    if (method === "PUT") {
      const body = await readJson<{ name?: unknown; screen?: unknown; position?: unknown; user?: unknown; reply_notes?: unknown }>(req);
      if (!body) return error("invalid JSON");
      if (!EMAIL_RE.test(email)) return error("invalid email address");
      if (body.name !== undefined && typeof body.name !== "string") return error("name must be a string");
      if (body.reply_notes !== undefined && typeof body.reply_notes !== "string") return error("reply_notes must be a string");
      const notes = typeof body.reply_notes === "string" ? body.reply_notes.replace(/\r\n?/g, "\n").trim() : undefined;
      if (notes && byteLength(notes) > MAX_TEXT_BYTES) return error("reply_notes is too long (at most 1 MiB)");
      if (body.screen !== undefined && typeof body.screen !== "boolean") return error("screen must be a boolean");
      if (body.position !== undefined && !Number.isInteger(body.position)) return error("position must be an integer");
      if (body.user !== undefined && typeof body.user !== "string") return error("user must be a user name");
      const members = await memberIds(env, email);
      let userId: string;
      if (!u.admin) {
        // Anyone can rename or reorder their own addresses; adding or giving them away is the admin's, and so are a
        // shared one's name, screening and reply notes, which are every member's.
        if (body.user !== undefined || !members.includes(u.id)) return error("only the admin adds mailboxes or gives them to someone", 403);
        if (members.length > 1 && (body.name !== undefined || body.screen !== undefined || body.reply_notes !== undefined)) {
          return error("only the admin changes a shared mailbox's name, screening or reply notes", 403);
        }
        userId = u.id;
      } else if (typeof body.user === "string") {
        const target = await userIdFor(env, body.user);
        if (target instanceof Response) return target;
        userId = target;
      } else {
        // The admin's own place in the list when it is theirs too, else its first member's.
        userId = members.includes(u.id) ? u.id : (members[0] ?? u.id);
      }
      // Mail to this address would be forwarded straight back here, forever.
      if (await isForwardTarget(env, email)) return error("this address is a forward_to target; change forward_to first");
      const mailbox = await upsertMailbox(env, {
        email,
        userId,
        name: body.name as string | undefined,
        screen: body.screen as boolean | undefined,
        position: body.position as number | undefined,
        replyNotes: notes,
      });
      if (!mailbox) return sharedElsewhere(env, email);
      return json({ ok: true, mailbox });
    }
    if (method === "DELETE") {
      if (!u.admin) return error("only the admin removes mailboxes", 403);
      return (await deleteMailbox(env, email)) ? json({ ok: true }) : error("not found", 404);
    }
  }

  // Sharing a mailbox: each member gets their own copy of its mail and may send from it.
  if ((m = path.match(/^\/api\/mailboxes\/([^/]+)\/members(?:\/([^/]+))?$/))) {
    if (!u.admin) return error("only the admin shares mailboxes", 403);
    const email = normalizeEmail(safeDecode(m[1]));
    let name: unknown = m[2] === undefined ? undefined : safeDecode(m[2]);
    if (method === "POST" && m[2] === undefined) name = (await readJson<{ user?: unknown }>(req))?.user;
    else if (method !== "DELETE" || m[2] === undefined) return error("not found", 404);
    if (typeof name !== "string") return error("user must be a user name");
    const userId = await userIdFor(env, name);
    if (userId instanceof Response) return userId;
    if (method === "POST") {
      if (!(await shareMailbox(env, email, userId))) return error(`no mailbox ${email}`, 404);
    } else {
      const done = await unshareMailbox(env, email, userId);
      if (done === "last") return error(`${name} is the last member of ${email}; remove the mailbox instead`, 409);
      if (done === "not_member") return error(`${name} is not a member of ${email}`, 404);
    }
    return json({ ok: true, mailbox: findMailbox(await allMailboxes(env), email) });
  }

  if (path === "/api/settings") {
    // The admin can see and set someone's forwarding (its destination is verified in the admin's Cloudflare account).
    const who = url.searchParams.get("user");
    let userId = u.id;
    if (who) {
      if (!u.admin) return error("only the admin changes someone else's settings", 403);
      const target = await userIdFor(env, who);
      if (target instanceof Response) return target;
      userId = target;
    }
    if (method === "GET") return json({ settings: await getSettings(env, userId) });
    if (method === "PATCH") {
      const body = await readJson<Record<string, unknown>>(req);
      if (!body) return error("invalid JSON");
      const patch: SettingsPatch = {};
      if (body.forward_to !== undefined) {
        if (typeof body.forward_to !== "string") return error("forward_to must be a string");
        const forward_to = normalizeEmail(body.forward_to);
        if (forward_to && !EMAIL_RE.test(forward_to)) return error("forward_to must be an email address");
        // Forwarding to an address this worker receives would route straight back here, forever.
        if ((await memberIds(env, forward_to)).length) return error("forward_to cannot be a mailbox here");
        patch.forward_to = forward_to;
      }
      // A limit on someone's sending is the admin's to set, their own included; null is the default again.
      for (const key of SEND_LIMITS) {
        const value = body[key];
        if (value === undefined) continue;
        if (!u.admin) return error("only the admin sets sending limits", 403);
        if (value !== null && !(Number.isInteger(value) && (value as number) >= 0 && (value as number) <= MAX_SEND_LIMIT)) {
          return error(`${key} must be a whole number from 0 to ${MAX_SEND_LIMIT}, or null for the default`);
        }
        patch[key] = value as number | null;
      }
      return json({ ok: true, settings: await updateSettings(env, userId, patch) });
    }
  }

  return error("not found", 404);
}

/** The answer to giving away a mailbox that several users share. */
async function sharedElsewhere(env: Env, email: string): Promise<Response> {
  const shared = findMailbox(await allMailboxes(env), email);
  return error(`${email} is shared by ${shared?.members.join(", ")}; \`cloudmail mailbox share\` and \`unshare\` change who has it`, 409);
}

/** A user's id by name, or the 404 to answer with. */
async function userIdFor(env: Env, name: string): Promise<string | Response> {
  return (await findUser(env, name))?.id ?? error(`no user named ${name}`, 404);
}

/**
 * The admin's user management. `POST /api/users` invites someone: a new user, or an existing one
 * given any new mailboxes and a fresh link (which also lets a revoked one back in).
 */
async function users(env: Env, req: Request, url: URL): Promise<Response> {
  const method = req.method;
  const path = url.pathname;
  if (path === "/api/users") {
    if (method === "GET") return json({ users: await listUsers(env) });
    if (method === "POST") {
      const body = await readJson<{ name?: unknown; mailboxes?: unknown }>(req);
      const name = typeof body?.name === "string" ? body.name.trim().toLowerCase() : "";
      if (!NAME_RE.test(name)) return error("name must be 1–32 lowercase letters, digits, - or _, starting with a letter or digit");
      const list = body?.mailboxes ?? [];
      if (!Array.isArray(list) || list.some((e) => typeof e !== "string" || !EMAIL_RE.test(normalizeEmail(e)))) {
        return error("mailboxes must be a list of email addresses");
      }
      const existing = await findUser(env, name);
      if (existing?.id === OWNER) return error("that's you: `cloudmail machine add` connects another machine of yours");
      for (const e of list as string[]) {
        if (await isForwardTarget(env, e)) return error(`${normalizeEmail(e)} is a forward_to target; change forward_to first`);
        // Giving them a mailbox others share would take it from those others: that is `mailbox share`.
        const members = await memberIds(env, e);
        if (members.length > 1 && !members.includes(existing?.id ?? "")) return sharedElsewhere(env, normalizeEmail(e));
      }
      const id = existing?.id ?? (await createUser(env, name));
      for (const e of list as string[]) await upsertMailbox(env, { email: e, userId: id });
      const invite = await issueInvite(env, id, url.origin);
      const user = { name, role: "user", mailboxes: (await mailboxes(env, id)).map((b) => b.email) };
      return json({ ok: true, user, invite });
    }
    return error("not found", 404);
  }

  const m = path.match(/^\/api\/users\/([^/]+)$/);
  if (!m || method !== "DELETE") return error("not found", 404);
  const user = await findUser(env, safeDecode(m[1]));
  if (!user) return error("not found", 404);
  if (user.id === OWNER) return error("the admin signs in with the worker's API_TOKEN; rotate it with `cloudmail setup --force`");
  const purge = url.searchParams.get("purge") === "1";
  await revokeUser(env, user, purge);
  await disconnectWatchers(env, user.id);
  return json({ ok: true, purged: purge });
}
