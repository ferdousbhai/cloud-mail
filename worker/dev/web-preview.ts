/**
 * The web client on this machine, with made-up mail: `bun --preload ./test/runtime.ts dev/web-preview.ts [port]`
 * (default 8788), then open
 * http://localhost:<port>/. The Worker's own code answers, over an in-memory D1 and R2 (test/support.ts) holding
 * the made-up mail, signed in as the admin, whose mailbox is CLOUDMAIL_PREVIEW_AS (default alex@example.org). Signing
 * out shows the real sign-in page; its Cloudflare button signs straight back in here, where no Cloudflare is asked.
 * Nothing is sent: the Email Service is a stand-in that keeps what it is given. Nothing here touches a Cloudflare
 * account.
 */
import { Database } from "bun:sqlite";
import { deflateSync } from "node:zlib";
import { handleEmail } from "../src/ingest";
import worker from "../src/index";
import { createSession } from "../src/signin";
import { addMailbox, d1, migrate, r2, request, watchers } from "../test/support";

const port = Number(process.argv[2] ?? 8788);
const me = process.env.CLOUDMAIL_PREVIEW_AS ?? "alex@example.org";
const db = new Database(":memory:");
migrate(db);
addMailbox(db, me, { name: "Alex Rivera" });
addMailbox(db, "support@example.org", { name: "Example Support", screen: false, position: 1 });

// The admin's sign-in, as set up by `cloudmail web cloudflare`; the preview stands in for Cloudflare itself.
db.run("UPDATE web_signin SET cloudflare_client_id = 'preview-client', admin_cloudflare_id = 'preview-admin'");
// The Durable Object's stand-in (test/runtime.ts, preloaded): notices go nowhere a browser can hear, so the page polls.
const ns = watchers();
const env = {
  WATCHERS: ns,
  DB: d1(db),
  BUCKET: r2(),
  API_TOKEN: "preview-token",
  EMAIL: { send: async () => ({ messageId: `${crypto.randomUUID()}@preview.invalid` }) },
  WEB_HOST: "localhost",
} as unknown as Env;

const HOUR = 3_600_000;
const pixel = png(96, 64);

/** A small picture (a green-to-blue wash), as a PNG in base64: the trail map. */
function png(w: number, h: number): string {
  const crcTable = Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  const crc = (b: Uint8Array) => {
    let c = 0xffffffff;
    for (const x of b) c = crcTable[(c ^ x) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (type: string, data: Uint8Array) => {
    const out = new Uint8Array(12 + data.length);
    const v = new DataView(out.buffer);
    v.setUint32(0, data.length);
    out.set(new TextEncoder().encode(type), 4);
    out.set(data, 8);
    v.setUint32(8 + data.length, crc(out.subarray(4, 8 + data.length)));
    return out;
  };
  const header = new Uint8Array(13);
  const hv = new DataView(header.buffer);
  hv.setUint32(0, w);
  hv.setUint32(4, h);
  header.set([8, 2, 0, 0, 0], 8);
  const rows = new Uint8Array(h * (1 + w * 3));
  for (let y = 0; y < h; y++)
    for (let x = 0; x < w; x++) rows.set([60 + (x * 80) / w, 140 + (y * 60) / h, 120 + (x * 100) / w], y * (1 + w * 3) + 1 + x * 3);
  const parts = [new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", header), chunk("IDAT", new Uint8Array(deflateSync(rows))), chunk("IEND", new Uint8Array())];
  return Buffer.concat(parts).toString("base64");
}

/** A message as Email Routing hands it over, `hoursAgo` before now. */
async function mail(o: { from: string; to?: string; subject: string; text?: string; html?: string; hoursAgo: number; replyTo?: string; attach?: { name: string; type: string; b64: string } }) {
  const id = `<${crypto.randomUUID()}@preview.invalid>`;
  const date = new Date(Date.now() - o.hoursAgo * HOUR).toUTCString();
  const head = [`From: ${o.from}`, `To: ${o.to ?? me}`, `Subject: ${o.subject}`, `Message-ID: ${id}`, `Date: ${date}`, "MIME-Version: 1.0"];
  if (o.replyTo) head.push(`In-Reply-To: ${o.replyTo}`, `References: ${o.replyTo}`);
  const body = o.html
    ? `--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n${o.text ?? ""}\r\n--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n${o.html}\r\n`
    : `--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n${o.text ?? ""}\r\n`;
  const file = o.attach ? `--b\r\nContent-Type: ${o.attach.type}; name="${o.attach.name}"\r\nContent-Disposition: attachment; filename="${o.attach.name}"\r\nContent-Transfer-Encoding: base64\r\n\r\n${o.attach.b64}\r\n` : "";
  const raw = `${head.join("\r\n")}\r\nContent-Type: multipart/mixed; boundary="b"\r\n\r\n${body}${file}--b--\r\n`;
  const from = o.from.match(/<(.+)>/)![1];
  await handleEmail({ from, to: o.to ?? me, raw: new Response(raw).body, forward: async () => {} } as unknown as ForwardableEmailMessage, env);
  // Stored with the time it came, not the time this script ran.
  db.run("UPDATE messages SET date = ? WHERE message_id = ?", [Date.now() - o.hoursAgo * HOUR, id]);
  db.run("UPDATE threads SET last_at = (SELECT MAX(date) FROM messages WHERE thread_id = threads.id)");
  return id;
}

const owner = (method: string, path: string, body?: unknown) => request(env, "preview-token", method, path, body);
async function approve(email: string, category = "imbox") {
  await owner("POST", `/api/senders/${encodeURIComponent(email)}`, { status: "approved" });
  if (category !== "imbox") await owner("POST", `/api/senders/${encodeURIComponent(email)}/category`, { category });
}

// Senders let in before.
for (const [email, category] of [
  ["maya@chen.example", "imbox"],
  ["sam@okafor.example", "imbox"],
  ["ines@duarte.example", "imbox"],
  ["news@fernhill.example", "feed"],
  ["digest@rustweekly.example", "feed"],
  ["billing@acme.example", "paper_trail"],
  ["noreply@trains.example", "paper_trail"],
] as const)
  await approve(email, category);

const dinner = await mail({ from: "Maya Chen <maya@chen.example>", subject: "Dinner on Friday?", text: "Hey! Are you free Friday? Thinking that new Lebanese place on Dale Street, around 7.\n\nMaya", hoursAgo: 30 });
await owner("POST", "/api/send", { to: ["Maya Chen <maya@chen.example>"], subject: "Re: Dinner on Friday?", text: "Yes please! 7 works. Shall I book?", reply_to_message_id: (db.query("SELECT id FROM messages WHERE message_id = ?").get(dinner) as { id: string }).id });
db.run("UPDATE messages SET date = ? WHERE outgoing = 1", [Date.now() - 29 * HOUR]);
await mail({ from: "Maya Chen <maya@chen.example>", subject: "Re: Dinner on Friday?", text: "Booked for 4 under Chen. See you there!\n\n> Yes please! 7 works. Shall I book?", hoursAgo: 0.4, replyTo: dinner });
db.run("UPDATE threads SET last_at = ? WHERE subject = 'Dinner on Friday?'", [Date.now() - 0.4 * HOUR]);
await mail({
  from: "Sam Okafor <sam@okafor.example>",
  subject: "Trail map for Saturday",
  text: "Here's the route we talked about, with the two water stops marked. Meet at the car park at 8?",
  hoursAgo: 2,
  attach: { name: "trail-map.png", type: "image/png", b64: pixel },
});
await mail({ from: "Ines Duarte <ines@duarte.example>", subject: "Re: invoice 2291", text: "Paid this morning, thank you. Let me know if anything is missing.", hoursAgo: 26, to: "support@example.org" });
await mail({ from: "Sam Okafor <sam@okafor.example>", subject: "Book club: next pick", text: "I vote for The Overstory. Thoughts?", hoursAgo: 75 });
db.run("UPDATE threads SET unread = 0 WHERE subject IN ('Re: invoice 2291', 'invoice 2291', 'Book club: next pick')");
// Reply Later and Set Aside.
await mail({ from: "Ines Duarte <ines@duarte.example>", subject: "Quote for the kitchen", text: "Attached is the quote we discussed. Could you confirm by next week?", hoursAgo: 50 });
db.run("UPDATE threads SET reply_later = 1, unread = 0 WHERE subject = 'Quote for the kitchen'");

// The Feed and the Paper Trail.
await mail({
  from: "Fernhill Press <news@fernhill.example>",
  subject: "Autumn catalogue",
  text: "New titles this season, and a reading at the shop on the 14th.",
  html: `<div style="max-width:560px;margin:auto;font-family:Georgia,serif"><h1 style="color:#7a3e1d">Autumn at Fernhill</h1><img src="https://images.fernhill.example/hero.jpg" width="560" height="200" alt="Autumn books"><p>New titles this season, and a reading at the shop on the 14th.</p><p><a href="https://fernhill.example/catalogue">Browse the catalogue</a></p></div>`,
  hoursAgo: 5,
});
await mail({ from: "Rust Weekly <digest@rustweekly.example>", subject: "This Week in Rust 612", text: "Systems programming news: a deep dive into async drop, and what's new in Cargo.", hoursAgo: 28 });
await mail({
  from: "Acme Billing <billing@acme.example>",
  subject: "Your receipt",
  text: "Thanks for your payment of $20.00 to Acme.",
  html: `<div style="font-family:Helvetica,Arial,sans-serif;padding:24px"><h2 style="color:#5b4fe0">Receipt from Acme</h2><p>Amount paid: <b>$20.00</b></p><p><a href="https://acme.example/r/1" style="background:#5b4fe0;color:#fff;padding:10px 16px;border-radius:6px;text-decoration:none">View receipt</a></p></div>`,
  hoursAgo: 8,
});
await mail({ from: "Northern Trains <noreply@trains.example>", subject: "Your e-ticket: Leeds to York", text: "Coach C, seat 42. Show this at the gate.", hoursAgo: 52 });

// Waiting in the Screener.
await mail({ from: "Jordan Pike <jordan@pike-design.example>", subject: "Portfolio review", text: "Hi Alex, a friend passed on your address. Would you have 20 minutes next week to look at my portfolio?", hoursAgo: 3 });
await mail({ from: "Deals Daily <offers@dealsdaily.example>", subject: "48 hours only: 70% off", text: "Don't miss out!", hoursAgo: 9 });

// Labels and stars.
const threadOf = (subject: string) => (db.query("SELECT id FROM threads WHERE subject = ?").get(subject) as { id: string }).id;
for (const [name, color] of [["Travel", "#1d76db"], ["Home", "#0e8a16"], ["Friends", "#d93f0b"]]) await owner("POST", "/api/labels", { name, color });
for (const [subject, labels] of [
  ["Trail map for Saturday", ["Travel", "Friends"]],
  ["Your e-ticket: Leeds to York", ["Travel"]],
  ["Quote for the kitchen", ["Home"]],
  ["Dinner on Friday?", ["Friends"]],
] as const)
  await owner("POST", `/api/threads/${threadOf(subject)}/labels`, { add: labels });
for (const subject of ["Trail map for Saturday", "Quote for the kitchen"]) await owner("POST", `/api/threads/${threadOf(subject)}/star`, { starred: true });

// A draft, and a reply waiting in Drafts, which marks its conversation.
await owner("POST", "/api/drafts", { to: ["Sam Okafor <sam@okafor.example>"], subject: "Gear list", text: "Headlamp, two litres of water, the good map…" });
const club = db.query("SELECT id, from_email FROM messages WHERE thread_id = ? ORDER BY date DESC LIMIT 1").get(threadOf("Book club: next pick")) as { id: string; from_email: string };
await owner("POST", "/api/drafts", { to: [club.from_email], subject: "Re: Book club: next pick", text: "Count me in. I'll bring the second copy.", reply_to_message_id: club.id });

/** The preview's one browser session, as the cookie the Worker set (http://localhost can't keep a __Host- cookie). */
let session: string | null = (await createSession(env, "owner", "cloudflare", "preview-admin")).split(";")[0];

Bun.serve({
  port,
  hostname: "127.0.0.1",
  async fetch(req) {
    const url = new URL(req.url);
    // Cloudflare's sign-in, stood in for: the admin is back at once.
    if (url.pathname === "/auth/login" && url.searchParams.get("with") === "cloudflare") {
      session = (await createSession(env, "owner", "cloudflare", "preview-admin")).split(";")[0];
      return new Response(null, { status: 303, headers: { location: "/" } });
    }
    const signed = new Request(req, { headers: new Headers(req.headers) });
    if (session) signed.headers.set("cookie", session);
    const waits: Promise<unknown>[] = [];
    const ctx = { waitUntil: (p: Promise<unknown>) => void waits.push(p), passThroughOnException() {}, exports: { Watchers: ns } } as unknown as ExecutionContext;
    const res = await worker.fetch(signed, env, ctx);
    if (url.pathname === "/auth/logout" && res.ok) session = null;
    return res;
  },
});
console.log(`Cloudmail web preview: http://localhost:${port}/ (signed in as ${me})`);
