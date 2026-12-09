/**
 * Sending limits: how many messages a user may send in an hour and in a day (their `send_per_hour` and
 * `send_per_day` settings, which only the admin sets). A runaway script or agent, or a leaked token, can then send
 * only so much from the domain before someone notices. Every send goes through deliver() in api.ts, which takes a
 * place here first (reserveSend) and gives it back only when the Email Service refused the message outright
 * (releaseSend): `POST /api/send`, a draft sent, and a draft sent when its undo window closes.
 */
import { getSettings, type Settings } from "./mailboxes";
import { error, newId } from "./util";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;

/** How long until a time `ms` from now, in words. */
function wait(ms: number): string {
  const minutes = Math.max(1, Math.ceil(ms / 60_000));
  if (minutes < 120) return `in ${minutes} minute${minutes === 1 ? "" : "s"}`;
  return `in about ${Math.ceil(minutes / 60)} hours`;
}

/**
 * A place for one message in the user's last hour and last day: its ID, to give back with releaseSend, or the 429
 * that says when sending works again. The count and the taking are one statement, so sends at the same moment take
 * the last places one at a time.
 */
export async function reserveSend(env: Env, userId: string, now = Date.now()): Promise<string | Response> {
  const settings = await getSettings(env, userId);
  const id = newId("s");
  const [, taken] = await env.DB.batch([
    env.DB.prepare("DELETE FROM sends WHERE user_id = ? AND at <= ?").bind(userId, now - DAY),
    env.DB.prepare(
      `INSERT INTO sends (id, user_id, at) SELECT ?1, ?2, ?3
       WHERE (SELECT COUNT(*) FROM sends WHERE user_id = ?2 AND at > ?4) < ?5 AND (SELECT COUNT(*) FROM sends WHERE user_id = ?2 AND at > ?6) < ?7`,
    ).bind(id, userId, now, now - HOUR, settings.send_per_hour, now - DAY, settings.send_per_day),
  ]);
  if (taken.meta.changes) return id;
  return limited(env, userId, settings, now);
}

/** Gives back a place reserveSend took, for a message that never went. */
export async function releaseSend(env: Env, id: string): Promise<void> {
  await env.DB.prepare("DELETE FROM sends WHERE id = ?").bind(id).run();
}

/** The 429 for a user who has no place left in the last hour or the last day. */
async function limited(env: Env, userId: string, settings: Settings, now: number): Promise<Response> {
  const sent = await env.DB.prepare("SELECT COUNT(*) AS day, COALESCE(SUM(at > ?3), 0) AS hour FROM sends WHERE user_id = ?1 AND at > ?2")
    .bind(userId, now - DAY, now - HOUR)
    .first<{ day: number; hour: number }>();
  const full = [
    { name: "hour", span: HOUR, limit: settings.send_per_hour, count: sent?.hour ?? 0 },
    { name: "day", span: DAY, limit: settings.send_per_day, count: sent?.day ?? 0 },
  ].filter((w) => w.count >= w.limit);
  // A place given back since the count was taken: try again in a moment.
  if (!full.length) return retryAfter(error("sending limit reached; try again in a moment", 429), 1);

  const off = full.find((w) => w.limit === 0);
  if (off) return error(`sending limit reached: your limit is 0 messages a ${off.name}, so nothing can be sent until the admin raises it`, 429);
  // A window has room again once the oldest sends over its limit are older than the window.
  let until = 0;
  let worst = full[0];
  for (const w of full) {
    const row = await env.DB.prepare("SELECT at FROM sends WHERE user_id = ? AND at > ? ORDER BY at LIMIT 1 OFFSET ?")
      .bind(userId, now - w.span, w.count - w.limit)
      .first<{ at: number }>();
    const at = (row?.at ?? now) + w.span;
    if (at > until) [until, worst] = [at, w];
  }
  const res = error(
    `sending limit reached: you have sent ${worst.count} message${worst.count === 1 ? "" : "s"} in the last ${worst.name}, and your limit is ${worst.limit}; you can send again ${wait(until - now)}`,
    429,
  );
  return retryAfter(res, (until - now) / 1000);
}

function retryAfter(res: Response, seconds: number): Response {
  res.headers.set("retry-after", String(Math.max(1, Math.ceil(seconds))));
  return res;
}
