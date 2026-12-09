import { OWNER } from "./users";
import { type Address, normalizeEmail } from "./util";

export interface Mailbox extends Address {
  screen: boolean;
  /** Where it comes in its user's list: their first is their default From. */
  position: number;
  /** What a reply from this address should follow (tone, signature, standard answers), for whoever drafts one. */
  reply_notes: string;
  /** The user whose list this is (users.id) and their name; in everyone's list, its first member. */
  user_id: string;
  user: string;
  /** Everyone it belongs to, by name, the first member first. More than one: it is shared. */
  members: string[];
}

export interface Settings {
  forward_to: string;
  /** The most messages the user may send in an hour, and in a day (src/limits.ts). Only the admin sets them. */
  send_per_hour: number;
  send_per_day: number;
}

export const DEFAULT_SETTINGS: Settings = { forward_to: "", send_per_hour: 50, send_per_day: 300 };
export const SEND_LIMITS = ["send_per_hour", "send_per_day"] as const;

/** A change to the settings: a value, or for a sending limit `null`, which is the default again. */
export type SettingsPatch = { forward_to?: string } & { [K in (typeof SEND_LIMITS)[number]]?: number | null };

interface MailboxRow {
  email: string;
  name: string;
  screen: number;
  position: number;
  reply_notes: string;
  user_id: string;
  user: string;
  members: string;
}

// The members' names, oldest membership first (JSON: D1 has no arrays).
const MEMBERS = `(SELECT json_group_array(name) FROM (SELECT u2.name FROM mailbox_members x JOIN users u2 ON u2.id = x.user_id
  WHERE x.email = m.email ORDER BY x.created_at, x.rowid)) AS members`;

function toMailbox(r: MailboxRow): Mailbox {
  return { ...r, screen: !!r.screen, members: JSON.parse(r.members) as string[] };
}

/** One user's mailboxes: those they are a member of, in their own order. */
export async function mailboxes(env: Env, userId: string): Promise<Mailbox[]> {
  const rows = await env.DB.prepare(
    `SELECT m.email, m.name, m.screen, mm.position, m.reply_notes, mm.user_id, u.name AS user, ${MEMBERS}
     FROM mailbox_members mm JOIN mailboxes m ON m.email = mm.email JOIN users u ON u.id = mm.user_id
     WHERE mm.user_id = ? ORDER BY mm.position, mm.created_at, mm.rowid`,
  )
    .bind(userId)
    .all<MailboxRow>();
  return rows.results.map(toMailbox);
}

/** Every mailbox once, with its members (the admin's list). */
export async function allMailboxes(env: Env): Promise<Mailbox[]> {
  const rows = await env.DB.prepare(
    `SELECT m.email, m.name, m.screen, f.position, m.reply_notes, f.user_id, u.name AS user, ${MEMBERS}
     FROM mailboxes m
     JOIN mailbox_members f ON f.rowid = (SELECT x.rowid FROM mailbox_members x WHERE x.email = m.email ORDER BY x.created_at, x.rowid LIMIT 1)
     JOIN users u ON u.id = f.user_id
     ORDER BY f.position, m.created_at`,
  ).all<MailboxRow>();
  return rows.results.map(toMailbox);
}

/** Who a mailbox belongs to (users.id), the first member first; nobody for an address that isn't one. */
export async function memberIds(env: Env, email: string): Promise<string[]> {
  const rows = await env.DB.prepare("SELECT user_id FROM mailbox_members WHERE email = ? ORDER BY created_at, rowid")
    .bind(normalizeEmail(email))
    .all<{ user_id: string }>();
  return rows.results.map((r) => r.user_id);
}

export function findMailbox(list: Mailbox[], email: string): Mailbox | undefined {
  const e = normalizeEmail(email);
  return list.find((m) => m.email === e);
}

/**
 * Creates or updates a mailbox as `userId`'s. A new one is theirs alone; one they are a member of keeps its members,
 * and `position` is their own. One with a single other member is given to them, its threads with it (that member's
 * screening decisions stay theirs); mail to an address without a mailbox went to the owner, so a new mailbox takes the
 * owner's. A shared mailbox is never given away like this (`shareMailbox`, `unshareMailbox`): null.
 */
export async function upsertMailbox(
  env: Env,
  input: { email: string; userId: string; name?: string; screen?: boolean; position?: number; replyNotes?: string },
): Promise<Mailbox | null> {
  const email = normalizeEmail(input.email);
  const [row, members] = await Promise.all([
    env.DB.prepare("SELECT name, screen, reply_notes, user_id FROM mailboxes WHERE email = ?")
      .bind(email)
      .first<{ name: string; screen: number; reply_notes: string; user_id: string }>(),
    memberIds(env, email),
  ]);
  const member = members.includes(input.userId);
  if (row && !member && members.length > 1) return null;
  const name = input.name ?? row?.name ?? "";
  const screen = input.screen ?? (row ? !!row.screen : true);
  const notes = input.replyNotes ?? row?.reply_notes ?? "";
  const position = input.position ?? (member ? null : await nextPosition(env, input.userId));
  const now = Date.now();
  const stmts = [
    // user_id and position are only for a worker one version back (migrations/0013_mailbox_members.sql).
    env.DB.prepare(
      `INSERT INTO mailboxes (email, name, screen, position, reply_notes, user_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT (email) DO UPDATE SET name = excluded.name, screen = excluded.screen, reply_notes = excluded.reply_notes`,
    ).bind(email, name, screen ? 1 : 0, position ?? 0, notes, input.userId, now),
  ];
  if (member) {
    if (position !== null) {
      stmts.push(env.DB.prepare("UPDATE mailbox_members SET position = ? WHERE email = ? AND user_id = ?").bind(position, email, input.userId));
    }
  } else {
    const previous = members[0] ?? row?.user_id ?? OWNER;
    stmts.push(
      env.DB.prepare("DELETE FROM mailbox_members WHERE email = ?").bind(email),
      env.DB.prepare("INSERT INTO mailbox_members (email, user_id, position, created_at) VALUES (?, ?, ?, ?)").bind(email, input.userId, position ?? 0, now),
    );
    if (previous !== input.userId) {
      const moved = "SELECT id FROM threads WHERE user_id = ? AND to_address = ?";
      stmts.push(
        env.DB.prepare(`UPDATE messages SET user_id = ? WHERE thread_id IN (${moved})`).bind(input.userId, previous, email),
        env.DB.prepare("UPDATE threads SET user_id = ? WHERE user_id = ? AND to_address = ?").bind(input.userId, previous, email),
      );
    }
  }
  await env.DB.batch(stmts);
  return findMailbox(await mailboxes(env, input.userId), email)!;
}

async function nextPosition(env: Env, userId: string): Promise<number> {
  const row = await env.DB.prepare("SELECT COALESCE(MAX(position), -1) + 1 AS p FROM mailbox_members WHERE user_id = ?")
    .bind(userId)
    .first<{ p: number }>();
  return row?.p ?? 0;
}

/**
 * The reply notes of a mailbox the user is a member of; '' for none, or for an address that is no mailbox of theirs.
 */
export async function replyNotes(env: Env, userId: string, email: string | null): Promise<string> {
  if (!email) return "";
  const row = await env.DB.prepare(
    "SELECT m.reply_notes FROM mailboxes m JOIN mailbox_members mm ON mm.email = m.email WHERE m.email = ? AND mm.user_id = ?",
  )
    .bind(normalizeEmail(email), userId)
    .first<{ reply_notes: string }>();
  return row?.reply_notes ?? "";
}

/**
 * Makes a user a member of a mailbox: from now on its mail comes to them too, as their own copy, and they may send
 * from it. What came before stays with those who had it. False when there is no such mailbox.
 */
export async function shareMailbox(env: Env, email: string, userId: string): Promise<boolean> {
  const e = normalizeEmail(email);
  await env.DB.prepare(
    `INSERT INTO mailbox_members (email, user_id, position, created_at)
     SELECT email, ?2, (SELECT COALESCE(MAX(position), -1) + 1 FROM mailbox_members WHERE user_id = ?2), ?3 FROM mailboxes WHERE email = ?1
     ON CONFLICT (email, user_id) DO NOTHING`,
  )
    .bind(e, userId, Date.now())
    .run();
  return (await memberIds(env, e)).includes(userId);
}

/**
 * Takes a user off a mailbox: its mail stops coming to them and they can't send from it; what they have of it stays
 * theirs. Never its last member, in one statement so that two at once can't both go: `last` then.
 */
export async function unshareMailbox(env: Env, email: string, userId: string): Promise<"removed" | "last" | "not_member"> {
  const e = normalizeEmail(email);
  const res = await env.DB.prepare(
    "DELETE FROM mailbox_members WHERE email = ?1 AND user_id = ?2 AND (SELECT COUNT(*) FROM mailbox_members WHERE email = ?1) > 1",
  )
    .bind(e, userId)
    .run();
  if (res.meta.changes) return "removed";
  return (await memberIds(env, e)).includes(userId) ? "last" : "not_member";
}

export async function deleteMailbox(env: Env, email: string): Promise<boolean> {
  const e = normalizeEmail(email);
  const [, res] = await env.DB.batch([
    env.DB.prepare("DELETE FROM mailbox_members WHERE email = ?").bind(e),
    env.DB.prepare("DELETE FROM mailboxes WHERE email = ?").bind(e),
  ]);
  return (res.meta.changes ?? 0) > 0;
}

export async function getSettings(env: Env, userId: string): Promise<Settings> {
  const rows = await env.DB.prepare("SELECT key, value FROM settings WHERE user_id = ?").bind(userId).all<{ key: string; value: string }>();
  const out: Settings = { ...DEFAULT_SETTINGS };
  for (const r of rows.results) {
    if (r.key === "forward_to") out.forward_to = r.value;
    const limit = SEND_LIMITS.find((k) => k === r.key);
    if (limit && /^\d+$/.test(r.value)) out[limit] = Number(r.value);
  }
  return out;
}

export async function updateSettings(env: Env, userId: string, patch: SettingsPatch): Promise<Settings> {
  const stmts = Object.entries(patch)
    .filter(([k, v]) => k in DEFAULT_SETTINGS && v !== undefined)
    .map(([k, v]) =>
      v === null
        ? env.DB.prepare("DELETE FROM settings WHERE user_id = ? AND key = ?").bind(userId, k)
        : env.DB.prepare(
            "INSERT INTO settings (user_id, key, value) VALUES (?, ?, ?) ON CONFLICT (user_id, key) DO UPDATE SET value = excluded.value",
          ).bind(userId, k, String(v)),
    );
  if (stmts.length) await env.DB.batch(stmts);
  return getSettings(env, userId);
}

/** Whether any user forwards a copy of their mail to this address. */
export async function isForwardTarget(env: Env, email: string): Promise<boolean> {
  const row = await env.DB.prepare("SELECT 1 AS hit FROM settings WHERE key = 'forward_to' AND value = ? LIMIT 1")
    .bind(normalizeEmail(email))
    .first<{ hit: number }>();
  return !!row;
}
