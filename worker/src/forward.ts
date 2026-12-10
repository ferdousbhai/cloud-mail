/**
 * Forwarding: a message, or a whole thread, becomes a new draft whose text quotes it the way Gmail does (a
 * "Forwarded message" line, then From, Date, Subject, To and Cc) and which carries its files. From there it is a draft
 * like any other: changed, sent, or sent after the web's undo window, by the same path as a reply.
 */
import type { OutgoingAttachment } from "./api";
import { type Address, htmlToText } from "./util";

interface Row {
  id: string;
  thread_id: string;
  from_name: string | null;
  from_email: string;
  to_json: string;
  cc_json: string;
  subject: string;
  text_body: string | null;
  text_key: string | null;
  html_body: string | null;
  html_key: string | null;
  date: number;
}

export interface Forwarded {
  subject: string;
  /** The quoted messages, oldest first, for the draft's text under what the writer adds. */
  text: string;
  files: OutgoingAttachment[];
  messages: number;
}

/** A time zone the runtime knows, or null. */
export function timeZone(tz: unknown): string | null {
  if (typeof tz !== "string" || !tz.trim()) return null;
  try {
    return new Intl.DateTimeFormat("en-US", { timeZone: tz.trim() }).resolvedOptions().timeZone;
  } catch {
    return null;
  }
}

/** "Mon, Nov 30, 2026 at 9:15 AM", as Gmail writes a forwarded date; in UTC (and saying so) without a zone. */
export function forwardDate(ms: number, tz: string | null): string {
  const d = new Date(ms);
  const zone = tz ?? "UTC";
  const day = new Intl.DateTimeFormat("en-US", { timeZone: zone, weekday: "short", month: "short", day: "numeric", year: "numeric" }).format(d);
  const time = new Intl.DateTimeFormat("en-US", { timeZone: zone, hour: "numeric", minute: "2-digit" }).format(d);
  return `${day} at ${time}${tz ? "" : " UTC"}`;
}

function person(a: Address): string {
  return a.name ? `${a.name} <${a.email}>` : `<${a.email}>`;
}

/** The subject a forward goes out with: "Fwd: " once, before the original's. */
export function forwardSubject(subject: string): string {
  const s = subject.trim() || "(no subject)";
  return /^fwd?:/i.test(s) ? s : `Fwd: ${s}`;
}

async function bodyText(env: Env, m: Row): Promise<string> {
  if (m.text_key) {
    const full = await (await env.BUCKET.get(m.text_key))?.text();
    if (full !== undefined) return full;
  }
  if (m.text_body) return m.text_body;
  const html = m.html_body ?? (m.html_key ? ((await (await env.BUCKET.get(m.html_key))?.text()) ?? "") : "");
  return html ? htmlToText(html) : "";
}

/** One message as Gmail quotes it in a forward. */
export function quoteBlock(m: { from: Address; to: Address[]; cc: Address[]; subject: string; date: number; text: string }, tz: string | null): string {
  const lines = [
    "---------- Forwarded message ---------",
    `From: ${person(m.from)}`,
    `Date: ${forwardDate(m.date, tz)}`,
    `Subject: ${m.subject}`,
  ];
  if (m.to.length) lines.push(`To: ${m.to.map(person).join(", ")}`);
  if (m.cc.length) lines.push(`Cc: ${m.cc.map(person).join(", ")}`);
  return `${lines.join("\n")}\n\n${m.text.trimEnd()}\n`;
}

/**
 * What forwarding one of the user's messages, or every message of one of their threads, puts in a draft; null when
 * it is not theirs. Files are the messages' own (not those drawn inside an HTML body), read from R2.
 */
export async function forwardContent(env: Env, userId: string, what: { messageId?: string; threadId?: string }, tz: string | null): Promise<Forwarded | null> {
  const [where, key] = what.messageId ? ["id = ?", what.messageId] : ["thread_id = ?", what.threadId ?? ""];
  const [msgRes, attRes] = await env.DB.batch([
    env.DB.prepare(
      `SELECT id, thread_id, from_name, from_email, to_json, cc_json, subject, text_body, text_key, html_body, html_key, date
       FROM messages WHERE ${where} AND user_id = ? ORDER BY date ASC`,
    ).bind(key, userId),
    env.DB.prepare(
      `SELECT a.filename, a.mime_type, a.r2_key FROM attachments a JOIN messages m ON m.id = a.message_id
       WHERE m.${where} AND m.user_id = ? AND a.inline = 0 ORDER BY m.date, a.rowid`,
    ).bind(key, userId),
  ]);
  const rows = msgRes.results as Row[];
  if (!rows.length) return null;
  const atts = attRes.results as { filename: string; mime_type: string; r2_key: string }[];
  const [blocks, loadedFiles] = await Promise.all([
    Promise.all(
      rows.map(async (m) =>
        quoteBlock(
          {
            from: { name: m.from_name ?? "", email: m.from_email },
            to: JSON.parse(m.to_json),
            cc: JSON.parse(m.cc_json),
            subject: m.subject,
            date: m.date,
            text: await bodyText(env, m),
          },
          tz,
        ),
      ),
    ),
    Promise.all(
      atts.map(async (a) => {
        const obj = await env.BUCKET.get(a.r2_key);
        return obj ? ({ filename: a.filename, mimeType: a.mime_type, bytes: new Uint8Array(await obj.arrayBuffer()) } satisfies OutgoingAttachment) : null;
      }),
    ),
  ]);
  const files: OutgoingAttachment[] = loadedFiles.filter((f) => f !== null);
  const last = rows[rows.length - 1];
  return { subject: forwardSubject(last.subject), text: blocks.join("\n"), files, messages: rows.length };
}
