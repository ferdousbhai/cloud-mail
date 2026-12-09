/**
 * Sending limits: how many messages a user may send in an hour and in a day (their `send_per_hour` and
 * `send_per_day` settings, which only the admin sets). A runaway script or agent, or a leaked token, can then send
 * only so much from the domain before someone notices. Every send goes through deliver() in api.ts, which asks here
 * first: `POST /api/send`, a draft sent, and a draft sent when its undo window closes.
 */
import { getSettings } from "./mailboxes";
import { error } from "./util";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;

/** How long until a time `ms` from now, in words. */
function wait(ms: number): string {
  const minutes = Math.max(1, Math.ceil(ms / 60_000));
  if (minutes < 120) return `in ${minutes} minute${minutes === 1 ? "" : "s"}`;
  return `in about ${Math.ceil(minutes / 60)} hours`;
}

/**
 * The 429 for a user who has sent as many messages as a limit allows, in the last hour or the last day; null when
 * they may send. Counts what they sent (messages with `outgoing = 1`, by `date`, the Unix ms it went).
 */
export async function sendLimited(env: Env, userId: string, now = Date.now()): Promise<Response | null> {
  const settings = await getSettings(env, userId);
  const sent = await env.DB.prepare(
    "SELECT COUNT(*) AS day, COALESCE(SUM(date > ?3), 0) AS hour FROM messages WHERE user_id = ?1 AND outgoing = 1 AND date > ?2",
  )
    .bind(userId, now - DAY, now - HOUR)
    .first<{ day: number; hour: number }>();
  const windows = [
    { name: "hour", span: HOUR, limit: settings.send_per_hour, count: sent?.hour ?? 0 },
    { name: "day", span: DAY, limit: settings.send_per_day, count: sent?.day ?? 0 },
  ].filter((w) => w.count >= w.limit);
  if (!windows.length) return null;

  const off = windows.find((w) => w.limit === 0);
  if (off) return error(`sending limit reached: your limit is 0 messages a ${off.name}, so nothing can be sent until the admin raises it`, 429);
  // A window has room again once the oldest messages over its limit are older than the window.
  let until = 0;
  let worst = windows[0];
  for (const w of windows) {
    const row = await env.DB.prepare("SELECT date FROM messages WHERE user_id = ? AND outgoing = 1 AND date > ? ORDER BY date LIMIT 1 OFFSET ?")
      .bind(userId, now - w.span, w.count - w.limit)
      .first<{ date: number }>();
    const at = (row?.date ?? now) + w.span;
    if (at > until) [until, worst] = [at, w];
  }
  const res = error(
    `sending limit reached: you have sent ${worst.count} message${worst.count === 1 ? "" : "s"} in the last ${worst.name}, and your limit is ${worst.limit}; you can send again ${wait(until - now)}`,
    429,
  );
  res.headers.set("retry-after", String(Math.max(1, Math.ceil((until - now) / 1000))));
  return res;
}
