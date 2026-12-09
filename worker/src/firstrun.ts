/**
 * First-run setup in the browser, for a Worker deployed with the Deploy to Cloudflare button rather than `cloudmail
 * setup`. It is served at /setup on this Worker's workers.dev address, and only while the Worker has no admin (no
 * API_TOKEN secret); once setup gives it one, these paths answer nothing.
 *
 * The person signs in to Cloudflare with OAuth (Cloudflare's authorization code flow with PKCE, for a public client:
 * developers.cloudflare.com/fundamentals/oauth/). A registered client takes fixed redirect URLs, and every Worker has
 * its own address, so Cloudflare sends the code to one static page (OAUTH.redirectUri, site/cloudmail-oauth.html in
 * this repository), which only forwards it here: the code arrives there in the URL fragment, which no server sees, and
 * is worth nothing without the PKCE verifier, which never leaves this Worker and the person's own browser (an HttpOnly
 * cookie on this host). The token it is traded for is used for this one request, which does all of setup
 * (provision.ts), and is revoked at its end: nothing keeps it. What the Worker keeps are its own two secrets, the web
 * client's host (WEB_ACCESS) and the admin's key (API_TOKEN), set on itself through Cloudflare's API, and in D1 the
 * web client's sign-in: the OAuth client the person made in their Cloudflare account and their Cloudflare user id.
 *
 * Setup acts only on the Cloudflare account whose workers.dev subdomain this Worker answers at, so a stranger who
 * finds the page before its owner does can sign in to their own account and change nothing here.
 */
import { upsertMailbox } from "./mailboxes";
import { migrated } from "./migrate";
import { type CfApi, cfApi, domainOf, type Outcome, type Plan, provision, putSecret, type Step } from "./provision";
import { CLIENT_ID_RE, clientSteps } from "./signin";
import { OWNER } from "./users";
import { normalizeEmail, toHex } from "./util";

export const OAUTH = {
  /** The OAuth client registered on the maintainer's Cloudflare account (public, PKCE, no secret). Empty: not yet. */
  clientId: "487c2240b342130f7d9e8537f395fb10",
  /** The static page that hands the code on to the Worker that asked for it (site/cloudmail-oauth.html). */
  redirectUri: "https://ferdousbhai.com/cloudmail-oauth",
  authorize: "https://dash.cloudflare.com/oauth2/auth",
  token: "https://dash.cloudflare.com/oauth2/token",
  revoke: "https://dash.cloudflare.com/oauth2/revoke",
  /**
   * What setup does, as OAuth scopes (named as Cloudflare's API token permissions): find the account and this Worker,
   * set its secrets and its custom domain, read the domain, turn on Email Routing (which writes DNS records) and add
   * a rule, turn on sending, and read who the person is (their user id, the web client's admin). No offline_access:
   * no refresh token.
   */
  scopes: [
    "account-settings.read",
    "workers-scripts.write",
    "workers-routes.write",
    "zone.read",
    "zone-settings.write",
    "dns.write",
    "email-routing-rule.write",
    "email-sending.write",
    "user-details.read",
  ],
};

const COOKIE = "__Host-cloudmail-setup";
const COOKIE_TTL_S = 15 * 60;
const EMAIL_RE = /^[^@\s]+@[^@\s]+\.[^@\s]+$/;

/** What the setup page remembers between sending someone to Cloudflare and their coming back: in their own browser. */
interface Pending {
  /** The PKCE code verifier. */
  verifier: string;
  /** The state sent to Cloudflare, which must come back unchanged. */
  state: string;
  address: string;
  /** The OAuth client the person made for signing in to the web client. */
  clientId: string;
}

/** This Worker's name and subdomain, when the request came to its workers.dev address. */
export function workersDev(url: URL): { worker: string; subdomain: string } | null {
  const m = url.hostname.toLowerCase().match(/^([a-z0-9-]+)\.([a-z0-9-]+)\.workers\.dev$/);
  return m ? { worker: m[1], subdomain: m[2] } : null;
}

/** The first-run setup's answer, or null when the request isn't one of its. */
export async function handleFirstRun(req: Request, env: Env, ctx?: ExecutionContext, fetcher: typeof fetch = fetch): Promise<Response | null> {
  if (env.API_TOKEN) return null;
  const url = new URL(req.url);
  const at = workersDev(url);
  if (!at) return null;
  const { pathname: path } = url;
  if (path === "/" && req.method === "GET") return redirect("/setup");
  if (path === "/setup" && req.method === "GET") return setupPage({});
  if (path === "/setup" && req.method === "POST") return start(req, url, fetcher);
  if (path === "/setup/callback" && req.method === "GET") return callback(req, url, env, at, ctx, fetcher);
  return null;
}

// ---------- signing in ----------

async function start(req: Request, url: URL, fetcher: typeof fetch): Promise<Response> {
  const form = await req.formData().catch(() => null);
  const address = normalizeEmail(String(form?.get("address") ?? ""));
  const clientId = String(form?.get("client") ?? "").trim();
  const moveMail = form?.get("move") === "yes";
  const filled = { address, clientId };
  if (!EMAIL_RE.test(address)) return setupPage({ ...filled, error: "Enter the address you want mail at, such as you@yourdomain.com." });
  if (!CLIENT_ID_RE.test(clientId)) return setupPage({ ...filled, error: "Enter the client ID of the OAuth client you made, as the steps above say." });
  if (!OAUTH.clientId) return setupPage({ ...filled, error: "This version of Cloudmail can't sign in to Cloudflare yet. Update your copy, then try again." });

  // Email Routing replaces the domain's MX records: ask first when mail goes somewhere else today.
  if (!moveMail) {
    const elsewhere = await mxElsewhere(domainOf(address), fetcher);
    if (elsewhere) return setupPage({ ...filled, moveFrom: elsewhere });
  }

  const verifier = b64url(crypto.getRandomValues(new Uint8Array(32)));
  const challenge = b64url(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier))));
  const state = `${b64url(crypto.getRandomValues(new Uint8Array(16)))}.${b64url(new TextEncoder().encode(url.origin))}`;
  const pending: Pending = { verifier, state, address, clientId };
  const to = new URL(OAUTH.authorize);
  for (const [k, v] of Object.entries({
    response_type: "code",
    response_mode: "fragment",
    client_id: OAUTH.clientId,
    redirect_uri: OAUTH.redirectUri,
    scope: OAUTH.scopes.join(" "),
    state,
    code_challenge: challenge,
    code_challenge_method: "S256",
  }))
    to.searchParams.set(k, v);
  const res = redirect(to.toString());
  res.headers.append("set-cookie", `${COOKIE}=${b64url(new TextEncoder().encode(JSON.stringify(pending)))}; Path=/; Max-Age=${COOKIE_TTL_S}; HttpOnly; Secure; SameSite=Lax`);
  return res;
}

/**
 * The hosts the domain's mail goes to that aren't Cloudflare's, or a word on the lookup that failed; null when it
 * has no mail or Cloudflare's already. Asked of Cloudflare's DNS over HTTPS.
 */
export async function mxElsewhere(domain: string, fetcher: typeof fetch = fetch): Promise<string | null> {
  try {
    const res = await fetcher(`https://cloudflare-dns.com/dns-query?name=${encodeURIComponent(domain)}&type=MX`, { headers: { accept: "application/dns-json" } });
    if (!res.ok) return "a mail server we couldn't look up";
    const body = (await res.json()) as { Answer?: { type: number; data: string }[] };
    const hosts = (body.Answer ?? []).filter((a) => a.type === 15).map((a) => a.data.trim().split(/\s+/).pop()?.replace(/\.$/, "").toLowerCase() ?? "");
    const other = hosts.filter((h) => h && !h.endsWith(".mx.cloudflare.net"));
    return other.length ? other.join(", ") : null;
  } catch {
    return "a mail server we couldn't look up";
  }
}

function readPending(req: Request): Pending | null {
  const cookie = (req.headers.get("cookie") ?? "").split(/;\s*/).find((c) => c.startsWith(`${COOKIE}=`));
  if (!cookie) return null;
  try {
    const p = JSON.parse(new TextDecoder().decode(unb64url(cookie.slice(COOKIE.length + 1)))) as Pending;
    return typeof p.verifier === "string" && typeof p.state === "string" && typeof p.address === "string" && typeof p.clientId === "string" ? p : null;
  } catch {
    return null;
  }
}

async function callback(req: Request, url: URL, env: Env, at: { worker: string; subdomain: string }, ctx: ExecutionContext | undefined, fetcher: typeof fetch) {
  const pending = readPending(req);
  const state = url.searchParams.get("state") ?? "";
  if (!pending || !state || state !== pending.state) return messagePage("This sign-in has expired", "Start setup again.", 400);
  if (url.searchParams.get("error")) return setupPage({ address: pending.address, clientId: pending.clientId, error: "Cloudflare sign-in was cancelled. Sign in again to continue." });
  const code = url.searchParams.get("code") ?? "";
  if (!code) return messagePage("This sign-in has expired", "Start setup again.", 400);

  const tokenRes = await fetcher(OAUTH.token, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded", accept: "application/json" },
    body: new URLSearchParams({ grant_type: "authorization_code", code, redirect_uri: OAUTH.redirectUri, client_id: OAUTH.clientId, code_verifier: pending.verifier }),
  }).catch(() => null);
  const token = tokenRes?.ok ? String(((await tokenRes.json().catch(() => ({}))) as { access_token?: string }).access_token ?? "") : "";
  if (!token) return setupPage({ address: pending.address, clientId: pending.clientId, error: "Cloudflare didn't accept that sign-in. Sign in again to continue." });

  try {
    const plan: Plan = { address: pending.address, clientId: pending.clientId, host: `mail.${domainOf(pending.address)}`, ...at };
    const outcome = await runSetup(cfApi(token, fetcher), plan, env);
    const res = resultPage(plan, outcome);
    if (outcome.adminKey) res.headers.append("set-cookie", `${COOKIE}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax`);
    return res;
  } finally {
    // The token did its work in this request; nothing keeps it.
    const revoke = fetcher(OAUTH.revoke, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ token, token_type_hint: "access_token", client_id: OAUTH.clientId }),
    }).catch((err) => console.error("revoke", err));
    if (ctx) ctx.waitUntil(revoke);
    else await revoke;
  }
}

// ---------- setting up ----------

export interface SetupOutcome extends Outcome {
  /** The admin's key, set as API_TOKEN: shown to the person once. */
  adminKey?: string;
}

/** Everything on Cloudflare (provision.ts), then this Worker's own: its database, the mailbox, its sign-in and its two secrets. */
export async function runSetup(api: CfApi, plan: Plan, env: Env): Promise<SetupOutcome> {
  const outcome: SetupOutcome = await provision(api, plan);
  if (!outcome.complete || !outcome.accountId || !outcome.web) return outcome;
  const fail = (step: string, detail: string): SetupOutcome => {
    outcome.steps.push({ step, status: "blocked", detail });
    outcome.complete = false;
    return outcome;
  };

  await migrated(env);
  await upsertMailbox(env, { email: plan.address, userId: OWNER, screen: true });
  outcome.steps.push({ step: `mailbox ${plan.address}`, status: "done" });
  // The web client lets in the person who set it up, signed in to Cloudflare through their own OAuth client.
  await env.DB.prepare("UPDATE web_signin SET cloudflare_client_id = ?, admin_cloudflare_id = ?, updated_at = ? WHERE id = 1")
    .bind(plan.clientId, outcome.web.adminId, Date.now())
    .run();
  outcome.steps.push({ step: "web sign-in", status: "done", detail: `your Cloudflare account, through OAuth client ${plan.clientId}` });

  const web = await putSecret(api, outcome.accountId, plan.worker, "WEB_ACCESS", JSON.stringify({ host: outcome.web.host }));
  if (!web.ok) return fail("web client settings", `Cloudflare said: ${web.errors}. Run setup again.`);
  // Last: with it, the Worker has its admin and this page is gone.
  const key = toHex(crypto.getRandomValues(new Uint8Array(32)));
  const admin = await putSecret(api, outcome.accountId, plan.worker, "API_TOKEN", key);
  if (!admin.ok) return fail("admin key", `Cloudflare said: ${admin.errors}. Run setup again.`);
  outcome.steps.push({ step: "admin key", status: "done" });
  outcome.adminKey = key;
  return outcome;
}

// ---------- pages ----------

function b64url(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function unb64url(s: string): Uint8Array {
  return Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/") + "===".slice((s.length + 3) % 4)), (c) => c.charCodeAt(0));
}

function esc(s: string): string {
  return s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}

function redirect(to: string): Response {
  return new Response(null, { status: 303, headers: { location: to, "cache-control": "no-store", "referrer-policy": "no-referrer" } });
}

/** The pages' policy: their own nonce'd styles, no script at all, forms only to here and on to Cloudflare's sign-in. */
export function setupPolicy(nonce: string): string {
  return [
    "default-src 'none'",
    `style-src 'nonce-${nonce}'`,
    "img-src data:",
    `form-action 'self' ${new URL(OAUTH.authorize).origin}`,
    "base-uri 'none'",
    "frame-ancestors 'none'",
  ].join("; ");
}

const STYLE = `
:root{--bg:#1a1b26;--raised:#1f2335;--line:#2a2e42;--fg:#c0caf5;--muted:#737aa2;--accent:#7aa2f7;--accent-fg:#16161e;--good:#9ece6a;--warn:#e0af68;--bad:#f7768e;color-scheme:dark}
@media (prefers-color-scheme:light){:root{--bg:#f6f6f8;--raised:#fff;--line:#d9dbe4;--fg:#343b58;--muted:#6b7091;--accent:#3d59a1;--accent-fg:#fff;--good:#485e30;--warn:#8f5e15;--bad:#b0384b;color-scheme:light}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.5 system-ui,sans-serif}
main{max-width:34rem;margin:0 auto;padding:3rem 1.25rem}h1{font-size:1.5rem;margin:0 0 .5rem}p{margin:.5rem 0 1rem}
.muted{color:var(--muted)}label{display:block;font-weight:600;margin:1.25rem 0 .25rem}
input[type=email],input[type=text]{width:100%;padding:.6rem .75rem;border:1px solid var(--line);border-radius:6px;background:var(--raised);color:inherit;font:inherit}
.check{display:flex;gap:.5rem;align-items:flex-start;font-weight:400}
button,.button{display:inline-block;margin-top:1.5rem;padding:.65rem 1.1rem;border:0;border-radius:6px;background:var(--accent);color:var(--accent-fg);font:inherit;font-weight:600;text-decoration:none;cursor:pointer}
.note{border:1px solid var(--line);border-left:3px solid var(--warn);border-radius:6px;padding:.75rem 1rem;background:var(--raised)}
.error{border-left-color:var(--bad)}ol{padding:0;list-style:none}li{padding:.5rem 0;border-bottom:1px solid var(--line)}
ol.how{list-style:decimal;padding-left:1.4rem}ol.how li{border:0;padding:.15rem 0}
.status{display:inline-block;min-width:4.5rem;font-size:.8rem;font-weight:700;text-transform:uppercase}
.done,.exists{color:var(--good)}.blocked{color:var(--bad)}.warning{color:var(--warn)}
a{color:var(--accent)}a.button{color:var(--accent-fg)}code{display:block;padding:.75rem;border-radius:6px;background:var(--raised);border:1px solid var(--line);word-break:break-all;font:14px ui-monospace,monospace}`;

function page(title: string, body: string, status = 200): Response {
  const nonce = b64url(crypto.getRandomValues(new Uint8Array(16)));
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex"><title>${esc(title)} · Cloudmail</title><style nonce="${nonce}">${STYLE}</style></head><body><main>${body}</main></body></html>`;
  return new Response(html, {
    status,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "content-security-policy": setupPolicy(nonce),
      "cache-control": "no-store",
      "referrer-policy": "no-referrer",
      "x-content-type-options": "nosniff",
    },
  });
}

export interface SetupForm {
  address?: string;
  clientId?: string;
  error?: string;
  /** Where the domain's mail goes today, when that isn't Cloudflare: asked before moving it. */
  moveFrom?: string;
}

export function setupPage(f: SetupForm): Response {
  const domain = f.address?.includes("@") ? domainOf(f.address) : "";
  const move = f.moveFrom
    ? `<p class="note">${esc(domain)} gets its mail at ${esc(f.moveFrom)} today. Setting up Cloudmail replaces the domain's MX records, so all of its mail moves to Cloudflare.</p>
<label class="check"><input type="checkbox" name="move" value="yes" required> Move ${esc(domain)}'s mail to Cloudflare</label>`
    : "";
  return page(
    "Set up",
    `<h1>Set up Cloudmail</h1>
<p class="muted">Sign in to the Cloudflare account this Worker runs on. Cloudmail then sets up mail for your domain, and your mail on the web${domain ? ` at mail.${esc(domain)}` : ""}.</p>
${f.error ? `<p class="note error">${esc(f.error)}</p>` : ""}
<form method="post" action="/setup">
<label for="address">Your email address</label>
<input id="address" name="address" type="email" required placeholder="you@yourdomain.com" value="${esc(f.address ?? "")}">
<label for="client">Your OAuth client's ID</label>
<p class="muted">You sign in to your mail on the web with your Cloudflare account, through an OAuth client of your own. Make it first:</p>
<ol class="how">${clientSteps(domain ? `mail.${domain}` : "mail.<your domain>", "then enter its client ID here.").map((l) => `<li>${esc(l)}</li>`).join("")}</ol>
<input id="client" name="client" type="text" required autocomplete="off" spellcheck="false" value="${esc(f.clientId ?? "")}">
${move}
<button type="submit">Sign in with Cloudflare</button>
</form>`,
  );
}

function messagePage(title: string, text: string, status: number): Response {
  return page(title, `<h1>${esc(title)}</h1><p>${esc(text)}</p><a class="button" href="/setup">Set up</a>`, status);
}

function stepLine(s: Step): string {
  const link = s.link ? ` <a href="${esc(s.link)}" rel="noreferrer" target="_blank">Open</a>` : "";
  return `<li><span class="status ${s.status}">${s.status}</span> ${esc(s.step)}${s.detail ? `<br><span class="muted">${esc(s.detail)}</span>${link}` : link}</li>`;
}

export function resultPage(plan: Plan, outcome: SetupOutcome): Response {
  const steps = `<ol>${outcome.steps.map(stepLine).join("")}</ol>`;
  if (!outcome.adminKey) {
    return page(
      "Set up",
      `<h1>Almost there</h1><p>Setup stopped at the step marked blocked. Do what it says, then run setup again: it picks up where it left off.</p>${steps}<a class="button" href="/setup">Run setup again</a>`,
    );
  }
  return page(
    "Ready",
    `<h1>Cloudmail is ready</h1>
<p>Mail to ${esc(plan.address)} comes to your Cloudmail. Read it at <a href="https://${esc(plan.host)}/">${esc(plan.host)}</a>, signing in with your Cloudflare account. The address can take a few minutes to start working.</p>
<p><a class="button" href="https://${esc(plan.host)}/">Open ${esc(plan.host)}</a></p>
<h2>Your admin key</h2>
<p>Save it in your password manager now; it won't be shown again. The <a href="https://github.com/ferdousbhai/cloud-mail#readme">cloudmail</a> command signs in with it to invite people and manage the Worker.</p>
<code>${esc(outcome.adminKey)}</code>
${steps}`,
  );
}
