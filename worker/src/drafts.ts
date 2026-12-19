import {
  deliver,
  MAX_ATTACHMENTS,
  MAX_PAGE_LIMIT,
  MAX_TEXT_BYTES,
  mayHaveSent,
  type OutgoingAttachment,
  oversized,
  parseAttachments,
  readJson,
  senderIdentity,
  tooLarge,
} from "./api";
import { forwardContent, type Forwarded, timeZone } from "./forward";
import type { Caller } from "./users";
import { type Address, byteLength, error, json, makeSnippet, newId, parseAddressList, textToHtml } from "./util";

interface DraftHead {
  id: string;
  from_address: string;
  to_json: string;
  cc_json: string;
  bcc_json: string;
  subject: string;
  reply_to_message_id: string | null;
  thread_id: string | null;
  updated_at: number;
}

interface DraftRow extends DraftHead {
  text_body: string;
}

/** A draft as a list reads it: the start of its text, and how many files it has. */
export interface DraftListRow extends DraftHead {
  text_start: string;
  attachment_count: number;
}

interface FileRow {
  id: string;
  draft_id: string;
  filename: string;
  mime_type: string;
  size: number;
  r2_key: string;
}

interface DraftBody {
  from?: unknown;
  to?: unknown;
  cc?: unknown;
  bcc?: unknown;
  subject?: unknown;
  text?: unknown;
  reply_to_message_id?: unknown;
  attachments?: unknown;
  keep_attachments?: unknown;
  forward_message_id?: unknown;
  forward_thread_id?: unknown;
  time_zone?: unknown;
}

const THREAD_ID = "(SELECT m.thread_id FROM messages m WHERE m.id = d.reply_to_message_id AND m.user_id = d.user_id) AS thread_id";

const SELECT = `SELECT d.id, d.from_address, d.to_json, d.cc_json, d.bcc_json, d.subject, d.text_body, d.reply_to_message_id, d.updated_at, ${THREAD_ID}
  FROM drafts d`;

/** The first 50 addresses of a column. */
const addresses = (column: string) =>
  `(SELECT json_group_array(json_object('name', substr(json_extract(value, '$.name'), 1, 200), 'email', substr(json_extract(value, '$.email'), 1, 320)))
    FROM json_each(d.${column}) WHERE key < 50) AS ${column}`;

/** Every column of a list is cut in D1, so that a page of drafts is small however large each of them is. */
const SELECT_LISTED = `SELECT d.id, substr(d.from_address, 1, 500) AS from_address, ${addresses("to_json")}, ${addresses("cc_json")}, ${addresses("bcc_json")},
  substr(d.subject, 1, 500) AS subject, substr(d.text_body, 1, 4000) AS text_start, d.reply_to_message_id, d.updated_at, ${THREAD_ID},
  (SELECT COUNT(*) FROM draft_attachments a WHERE a.draft_id = d.id) AS attachment_count
  FROM drafts d`;

function head(d: DraftHead) {
  return {
    id: d.id,
    from: d.from_address,
    to: JSON.parse(d.to_json) as Address[],
    cc: JSON.parse(d.cc_json) as Address[],
    bcc: JSON.parse(d.bcc_json) as Address[],
    subject: d.subject,
    // A reply whose answered message has since been deleted answers nothing any more: it is sent as a new message.
    reply_to_message_id: d.thread_id ? d.reply_to_message_id : null,
    thread_id: d.thread_id,
    updated_at: d.updated_at,
  };
}

function view(d: DraftRow, files: FileRow[]) {
  return {
    ...head(d),
    text: d.text_body,
    attachments: files.map((f) => ({ id: f.id, filename: f.filename, mime_type: f.mime_type, size: f.size, inline: false })),
  };
}

export interface DraftListOptions {
  limit: number;
  /** Only drafts after this one in the list, which its time and ID place: many may be saved in one millisecond. */
  after?: { updatedAt: number; id: string };
  before?: number;
  threadId?: string;
}

/** A page of the user's drafts, newest first, and one row more when there is another page (`draftPage`). */
export function listDraftsStmt(env: Env, userId: string, opts: DraftListOptions): D1PreparedStatement {
  const where = ["d.user_id = ?"];
  const binds: unknown[] = [userId];
  if (opts.threadId) {
    where.push("d.reply_to_message_id IN (SELECT id FROM messages WHERE thread_id = ? AND user_id = ?)");
    binds.push(opts.threadId, userId);
  }
  if (opts.after) {
    where.push("(d.updated_at, d.id) < (?, ?)");
    binds.push(opts.after.updatedAt, opts.after.id);
  }
  if (opts.before !== undefined) {
    where.push("d.updated_at < ?");
    binds.push(opts.before);
  }
  return env.DB.prepare(`${SELECT_LISTED} WHERE ${where.join(" AND ")} ORDER BY d.updated_at DESC, d.id DESC LIMIT ?`).bind(...binds, opts.limit + 1);
}

export function draftPage(rows: DraftListRow[], limit: number) {
  const drafts = rows.slice(0, limit).map((d) => ({ ...head(d), snippet: makeSnippet(d.text_start), attachment_count: d.attachment_count }));
  const last = rows.length > limit ? drafts[limit - 1] : undefined;
  return { drafts, next_cursor: last && `${last.updated_at}.${last.id}` };
}

async function find(env: Env, userId: string, id: string): Promise<{ row: DraftRow; files: FileRow[] } | null> {
  const [rowRes, filesRes] = await env.DB.batch([
    env.DB.prepare(`${SELECT} WHERE d.id = ? AND d.user_id = ?`).bind(id, userId),
    env.DB.prepare("SELECT a.* FROM draft_attachments a JOIN drafts d ON d.id = a.draft_id WHERE a.draft_id = ? AND d.user_id = ? ORDER BY a.rowid").bind(id, userId),
  ]);
  const row = (rowRes.results as DraftRow[])[0];
  if (!row) return null;
  return { row, files: filesRes.results as FileRow[] };
}

/** The fields of a request that were given, checked; a message for the first that is wrong. */
async function fields(env: Env, userId: string, body: DraftBody) {
  const out: { from?: string; to?: Address[]; cc?: Address[]; bcc?: Address[]; subject?: string; text?: string } = {};
  for (const name of ["to", "cc", "bcc"] as const) {
    const value = body[name];
    if (value === undefined) continue;
    if (typeof value !== "string" && !(Array.isArray(value) && value.every((v) => typeof v === "string"))) return `${name} must be a list of addresses`;
    const list = await parseAddressList(value as string | string[]);
    const given = (Array.isArray(value) ? value : [value]).filter((v) => v.trim()).length;
    if (list.length < given) return `${name} has something that is not an email address`;
    out[name] = list;
  }
  for (const name of ["subject", "text"] as const) {
    if (body[name] === undefined) continue;
    if (typeof body[name] !== "string") return `${name} must be a string`;
    out[name] = body[name];
  }
  if (out.text !== undefined && byteLength(out.text) > MAX_TEXT_BYTES) return "the text is too long for a draft (at most 1 MiB)";
  if (body.from !== undefined) {
    if (typeof body.from !== "string") return "from must be a string";
    out.from = body.from.trim();
    // A draft that could not be sent is refused when it is written, not when it is sent.
    if (out.from && !(await senderIdentity(env, userId, out.from))) return "from must be one of your mailboxes";
  }
  return out;
}

/**
 * A draft no send has taken (`send_at` -1 is taken: being sent, or kept after a send that may have gone). What is sent
 * is read from the draft after it is taken, so it is changed only while this holds, checked in the statement that
 * changes it.
 */
const NOT_TAKEN = "(send_at IS NULL OR send_at > 0)";

/** A draft its writer may delete: any but one being sent now. One kept after a send that may have gone says why. */
const DELETABLE = "(send_at IS NOT -1 OR send_error IS NOT NULL)";

/**
 * Stores new files in R2: their keys, rows, and the statements to insert them, which insert nothing once a send has
 * taken the draft. Removes what landed if one fails.
 */
async function storeFiles(
  env: Env,
  draftId: string,
  files: OutgoingAttachment[],
): Promise<{ keys: string[]; files: FileRow[]; inserts: D1PreparedStatement[] }> {
  const rows = files.map((f) => ({ id: newId("da"), f }));
  const settled = await Promise.allSettled(rows.map((r) => env.BUCKET.put(`draft/${r.id}`, r.f.bytes, { httpMetadata: { contentType: r.f.mimeType } })));
  const failed = settled.find((s) => s.status === "rejected");
  if (failed) {
    await env.BUCKET.delete(rows.map((r) => `draft/${r.id}`)).catch(() => {});
    throw (failed as PromiseRejectedResult).reason;
  }
  return {
    keys: rows.map((r) => `draft/${r.id}`),
    files: rows.map((r) => ({
      id: r.id,
      draft_id: draftId,
      filename: r.f.filename,
      mime_type: r.f.mimeType,
      size: r.f.bytes.length,
      r2_key: `draft/${r.id}`,
    })),
    inserts: rows.map((r) =>
      env.DB.prepare(
        `INSERT INTO draft_attachments (id, draft_id, filename, mime_type, size, r2_key)
         SELECT ?, ?, ?, ?, ?, ? WHERE EXISTS (SELECT 1 FROM drafts WHERE id = ? AND ${NOT_TAKEN})`,
      ).bind(r.id, draftId, r.f.filename, r.f.mimeType, r.f.bytes.length, `draft/${r.id}`, draftId),
    ),
  };
}

/** Why a draft can't be changed or deleted now: what its send said, or that it is being sent. */
async function busy(env: Env, userId: string, id: string): Promise<Response> {
  const row = await env.DB.prepare("SELECT send_error FROM drafts WHERE id = ? AND user_id = ?").bind(id, userId).first<{ send_error: string | null }>();
  return row ? error(row.send_error ?? "it is being sent: wait until it has gone or failed", 409) : error("draft not found", 404);
}

async function remove(env: Env, id: string, files: FileRow[]): Promise<void> {
  await env.DB.batch([env.DB.prepare("DELETE FROM draft_attachments WHERE draft_id = ?").bind(id), env.DB.prepare("DELETE FROM drafts WHERE id = ?").bind(id)]);
  if (files.length) await env.BUCKET.delete(files.map((x) => x.r2_key)).catch(() => {});
}

const KEPT_AFTER_SENDING = "it was sent, but its draft couldn't be removed: delete the draft, don't send it again";

/**
 * Sends a draft its writer has taken for sending (`send_at` -1), and keeps what came of it. Sent, the draft goes.
 * Refused, or never sent, it is a draft again. When the Email Service failed without saying whether it went, or it went
 * and the draft could not be removed, it stays taken with the reason as its `send_error`, so no retry sends it again;
 * its writer deletes it.
 */
export async function sendTaken(env: Env, u: Caller, id: string, ctx?: ExecutionContext): Promise<Response> {
  const release = () => env.DB.prepare("UPDATE drafts SET send_at = NULL WHERE id = ? AND user_id = ? AND send_at = -1").bind(id, u.id).run();
  const keep = (why: string) => env.DB.prepare("UPDATE drafts SET send_error = ? WHERE id = ? AND user_id = ?").bind(why, id, u.id).run();
  let draft: Awaited<ReturnType<typeof find>>;
  let res: Response;
  try {
    draft = await find(env, u.id, id);
    if (!draft) return error("draft not found", 404);
    const loaded = await Promise.all(
      draft.files.map(async (file) => {
        const obj = await env.BUCKET.get(file.r2_key);
        return { file, bytes: obj ? new Uint8Array(await obj.arrayBuffer()) : null };
      }),
    );
    const missingFile = loaded.find((x) => !x.bytes);
    if (missingFile) {
      await release();
      return error(`the draft's file ${missingFile.file.filename} is gone; remove it from the draft and attach it again`, 409);
    }
    const attachments: OutgoingAttachment[] = loaded.map(({ file, bytes }) => ({
      filename: file.filename,
      mimeType: file.mime_type,
      bytes: bytes as Uint8Array,
    }));
    const d = view(draft.row, draft.files);
    // deliver() throws only before the message goes.
    res = await deliver(
      env,
      u,
      {
        from: d.from || undefined,
        to: d.to,
        cc: d.cc,
        bcc: d.bcc,
        subject: d.subject,
        text: d.text,
        replyToMessageId: d.reply_to_message_id,
        attachments,
      },
      ctx,
    );
  } catch (err) {
    await release().catch(() => {});
    throw err;
  }
  if (res.status !== 200) {
    if (!mayHaveSent(res)) {
      await release();
      return res;
    }
    const why = ((await res.clone().json()) as { error?: string }).error ?? `send failed (${res.status})`;
    await keep(`${why}. It may have gone anyway, so it is not sent again: delete this draft, or write it again if it never arrived`);
    return res;
  }
  // The mail has gone out: a draft that stays must not look like a failed send, nor be sent again.
  try {
    await remove(env, id, draft.files);
    return res;
  } catch (err) {
    console.error("sent but the draft was not removed", err);
    await keep(KEPT_AFTER_SENDING).catch(() => {});
    const sent = (await res.json()) as Record<string, unknown>;
    return json({ ...sent, warning: KEPT_AFTER_SENDING });
  }
}

/**
 * `/api/drafts…`: messages written and not yet sent. A worker from before drafts answers these paths with a plain
 * 404 "not found", which the client reads as "update your worker": nothing here may say that. A draft that is not
 * there, whatever its ID looks like, is "draft not found".
 */
export async function drafts(env: Env, u: Caller, req: Request, path: string, url?: URL, ctx?: ExecutionContext): Promise<Response> {
  const method = req.method;
  const missing = () => error("draft not found", 404);
  const notAllowed = () => error("method not allowed", 405);

  if (path === "/api/drafts") {
    if (method === "GET") {
      const params = (url ?? new URL(req.url)).searchParams;
      const limit = Math.max(1, Math.min(Math.trunc(Number(params.get("limit"))) || 50, MAX_PAGE_LIMIT));
      const opts: DraftListOptions = { limit, threadId: params.get("thread_id")?.trim() };
      const cursor = params.get("cursor");
      if (cursor) {
        const at = cursor.match(/^(\d{1,15})\.([\w-]+)$/);
        if (!at) return error("cursor must be the next_cursor of the page before");
        opts.after = { updatedAt: Number(at[1]), id: at[2] };
      }
      const before = params.get("before");
      if (before) {
        opts.before = Number(before);
        if (!Number.isFinite(opts.before)) return error("before must be a time in Unix milliseconds");
      }
      const rows = await listDraftsStmt(env, u.id, opts).all<DraftListRow>();
      const page = draftPage(rows.results, limit);
      // For a client from before `next_cursor`: a time alone, which passes over drafts saved in the same millisecond.
      return json({ ...page, next_before: page.next_cursor && page.drafts[limit - 1].updated_at });
    }
    if (method !== "POST") return notAllowed();
    const big = oversized(req);
    if (big) return big;
    const body = await readJson<DraftBody>(req);
    if (!body) return error("invalid JSON");
    const given = await fields(env, u.id, body);
    if (typeof given === "string") return error(given);
    let attachments = parseAttachments(body.attachments);
    if (typeof attachments === "string") return error(attachments);
    // A forward: the message or thread quoted under whatever text was given, with its files.
    let forwarded: Forwarded | null = null;
    const fwdMessage = body.forward_message_id ?? undefined;
    const fwdThread = body.forward_thread_id ?? undefined;
    if (fwdMessage !== undefined || fwdThread !== undefined) {
      if (fwdMessage !== undefined && fwdThread !== undefined) return error("forward a message or a thread, not both");
      if ((fwdMessage !== undefined && typeof fwdMessage !== "string") || (fwdThread !== undefined && typeof fwdThread !== "string")) {
        return error("forward_message_id and forward_thread_id must be strings");
      }
      if (body.reply_to_message_id !== undefined && body.reply_to_message_id !== null) return error("a forward is not a reply: leave out reply_to_message_id");
      const tz = body.time_zone === undefined || body.time_zone === null ? null : timeZone(body.time_zone);
      if (body.time_zone !== undefined && body.time_zone !== null && !tz) return error("time_zone must be an IANA time zone, like Europe/Copenhagen");
      forwarded = await forwardContent(env, u.id, { messageId: fwdMessage as string | undefined, threadId: fwdThread as string | undefined }, tz);
      if (!forwarded) return error(fwdMessage !== undefined ? "forward_message_id not found" : "forward_thread_id not found", 404);
      const note = (given.text ?? "").trimEnd();
      given.text = note ? `${note}\n\n${forwarded.text}` : `\n\n${forwarded.text}`;
      if (!given.subject?.trim()) given.subject = forwarded.subject;
      attachments = [...forwarded.files, ...attachments];
      if (attachments.length > MAX_ATTACHMENTS) return error(`too many attachments to forward (${attachments.length}); at most ${MAX_ATTACHMENTS}`);
      if (byteLength(given.text) > MAX_TEXT_BYTES) return error("the forwarded text is too long for a draft (at most 1 MiB)", 413);
    }
    const text = given.text ?? "";
    const large = tooLarge(text, textToHtml(text), attachments.map((a) => a.bytes.length));
    if (large) return error(large, 413);
    let replyTo: string | null = null;
    let threadId: string | null = null;
    if (body.reply_to_message_id !== undefined && body.reply_to_message_id !== null) {
      if (typeof body.reply_to_message_id !== "string") return error("reply_to_message_id must be a string");
      const original = await env.DB.prepare("SELECT id, thread_id FROM messages WHERE id = ? AND user_id = ?")
        .bind(body.reply_to_message_id, u.id)
        .first<{ id: string; thread_id: string }>();
      if (!original) return error("reply_to_message_id not found", 404);
      replyTo = body.reply_to_message_id;
      threadId = original.thread_id;
    }
    const id = newId("d");
    const now = Date.now();
    const fromAddress = given.from ?? "";
    const toJson = JSON.stringify(given.to ?? []);
    const ccJson = JSON.stringify(given.cc ?? []);
    const bccJson = JSON.stringify(given.bcc ?? []);
    const subject = given.subject ?? "";
    const { keys, files: storedFiles, inserts } = await storeFiles(env, id, attachments);
    try {
      await env.DB.batch([
        env.DB.prepare(
          `INSERT INTO drafts (id, user_id, from_address, to_json, cc_json, bcc_json, subject, text_body, reply_to_message_id, created_at, updated_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        ).bind(id, u.id, fromAddress, toJson, ccJson, bccJson, subject, text, replyTo, now, now),
        ...inserts,
      ]);
    } catch (err) {
      if (keys.length) await env.BUCKET.delete(keys).catch(() => {});
      throw err;
    }
    const made: DraftRow = {
      id,
      from_address: fromAddress,
      to_json: toJson,
      cc_json: ccJson,
      bcc_json: bccJson,
      subject,
      text_body: text,
      reply_to_message_id: replyTo,
      thread_id: threadId,
      updated_at: now,
    };
    // Saying what was forwarded is how a client tells this worker from one that ignored the request.
    const extra = forwarded ? { forwarded: { messages: forwarded.messages, attachments: forwarded.files.length } } : {};
    return json({ ok: true, draft: view(made, storedFiles), ...extra });
  }

  const m = path.match(/^\/api\/drafts\/([\w-]+)(\/send)?$/);
  if (!m) return missing();
  const id = m[1];

  if (m[2]) {
    if (method !== "POST") return notAllowed();
    // Taken before it goes, so that two sends at once can't both deliver it (the undo window's send takes it so too).
    const taken = await env.DB.prepare("UPDATE drafts SET send_at = -1, send_error = NULL WHERE id = ? AND user_id = ? AND (send_at IS NULL OR send_at > 0)")
      .bind(id, u.id)
      .run();
    if (!taken.meta.changes) {
      const row = await env.DB.prepare("SELECT send_error FROM drafts WHERE id = ? AND user_id = ?").bind(id, u.id).first<{ send_error: string | null }>();
      return row ? error(row.send_error ?? "it is already being sent", 409) : missing();
    }
    return sendTaken(env, u, id, ctx);
  }

  const draft = await find(env, u.id, id);
  if (!draft) return missing();
  if (method === "GET") return json({ draft: view(draft.row, draft.files) });
  if (method === "DELETE") {
    // Not while a send reads it; checked as it is deleted, so a send that takes it first keeps it whole.
    const [, gone] = await env.DB.batch([
      env.DB.prepare(`DELETE FROM draft_attachments WHERE draft_id IN (SELECT id FROM drafts WHERE id = ? AND user_id = ? AND ${DELETABLE})`).bind(id, u.id),
      env.DB.prepare(`DELETE FROM drafts WHERE id = ? AND user_id = ? AND ${DELETABLE}`).bind(id, u.id),
    ]);
    if (!gone.meta.changes) return busy(env, u.id, id);
    if (draft.files.length) await env.BUCKET.delete(draft.files.map((x) => x.r2_key)).catch(() => {});
    return json({ ok: true });
  }
  if (method !== "PATCH") return notAllowed();

  const big = oversized(req);
  if (big) return big;
  const body = await readJson<DraftBody>(req);
  if (!body) return error("invalid JSON");
  const given = await fields(env, u.id, body);
  if (typeof given === "string") return error(given);
  const added = parseAttachments(body.attachments);
  if (typeof added === "string") return error(added);
  let kept = draft.files;
  if (body.keep_attachments !== undefined) {
    const keep = body.keep_attachments;
    if (!Array.isArray(keep) || keep.some((k) => typeof k !== "string")) return error("keep_attachments must be a list of attachment ids");
    const unknown = keep.find((k) => !draft.files.some((x) => x.id === k));
    if (unknown) return error(`keep_attachments: ${unknown} is not a file of this draft`);
    kept = draft.files.filter((x) => keep.includes(x.id));
  }
  if (kept.length + added.length > MAX_ATTACHMENTS) return error(`too many attachments (${kept.length + added.length}); at most ${MAX_ATTACHMENTS}`);
  const text = given.text ?? draft.row.text_body;
  const large = tooLarge(text, textToHtml(text), [...kept.map((x) => x.size), ...added.map((a) => a.bytes.length)]);
  if (large) return error(large, 413);

  const dropped = draft.files.filter((x) => !kept.includes(x));
  const { keys, files: addedFiles, inserts } = await storeFiles(env, id, added);
  const updatedAt = Date.now();
  const sets: string[] = ["updated_at = ?"];
  const binds: unknown[] = [updatedAt];
  const set = (column: string, value: unknown) => {
    if (value === undefined) return;
    sets.push(`${column} = ?`);
    binds.push(value);
  };
  const toJson = given.to && JSON.stringify(given.to);
  const ccJson = given.cc && JSON.stringify(given.cc);
  const bccJson = given.bcc && JSON.stringify(given.bcc);
  set("from_address", given.from);
  set("to_json", toJson);
  set("cc_json", ccJson);
  set("bcc_json", bccJson);
  set("subject", given.subject);
  set("text_body", given.text);
  // Every statement holds only while no send has taken the draft, so a send that took it meanwhile sends it as it was.
  let changed: D1Result;
  try {
    [changed] = await env.DB.batch([
      env.DB.prepare(`UPDATE drafts SET ${sets.join(", ")} WHERE id = ? AND user_id = ? AND ${NOT_TAKEN}`).bind(...binds, id, u.id),
      ...dropped.map((x) =>
        env.DB.prepare(`DELETE FROM draft_attachments WHERE id = ? AND draft_id IN (SELECT id FROM drafts WHERE id = ? AND ${NOT_TAKEN})`).bind(x.id, id),
      ),
      ...inserts,
    ]);
  } catch (err) {
    if (keys.length) await env.BUCKET.delete(keys).catch(() => {});
    throw err;
  }
  if (!changed.meta.changes) {
    if (keys.length) await env.BUCKET.delete(keys).catch(() => {});
    return busy(env, u.id, id);
  }
  if (dropped.length) await env.BUCKET.delete(dropped.map((x) => x.r2_key)).catch(() => {});
  const updated: DraftRow = {
    ...draft.row,
    from_address: given.from ?? draft.row.from_address,
    to_json: toJson ?? draft.row.to_json,
    cc_json: ccJson ?? draft.row.cc_json,
    bcc_json: bccJson ?? draft.row.bcc_json,
    subject: given.subject ?? draft.row.subject,
    text_body: text,
    updated_at: updatedAt,
  };
  return json({ ok: true, draft: view(updated, [...kept, ...addedFiles]) });
}
