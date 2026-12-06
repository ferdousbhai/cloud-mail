/**
 * The web client, served at the host `cloudmail web enable` gave it (WEB_HOST, e.g. mail.example.com) behind a
 * Cloudflare Access application. Every request there, page or API, must carry an Access token this Worker verifies
 * itself (access.ts); its email opens one user's mail (extras.ts, `userForLogin`), never the admin's powers. The page
 * runs only its own script, under a nonce-based Content-Security-Policy; nothing comes from anywhere else.
 */
import { verifyAccess } from "./access";
import { handleApi } from "./api";
import { sendOverdue, userForLogin } from "./extras";
import { error, json } from "./util";
import { openWatcher } from "./watchers";
import appCss from "../web/app.css?raw";
import appJs from "../web/app.js?raw";
import iconSvg from "../web/icon.svg?raw";
import indexHtml from "../web/index.html?raw";
import manifest from "../web/manifest.webmanifest?raw";
import serviceWorker from "../web/sw.js?raw";

/**
 * The web client's host and Access application: from cloudflare.config.ts (`cloudmail web enable` writes them to
 * install.json), or else from the WEB_ACCESS secret the browser's first-run setup sets (firstrun.ts). Null: off.
 */
export function webSettings(env: Env): { host: string; teamDomain: string; aud: string } | null {
  if (env.WEB_HOST) return { host: env.WEB_HOST.toLowerCase(), teamDomain: env.ACCESS_TEAM_DOMAIN, aud: env.ACCESS_AUD };
  try {
    const w = env.WEB_ACCESS ? JSON.parse(env.WEB_ACCESS) : null;
    return typeof w?.host === "string" && w.host ? { host: w.host.toLowerCase(), teamDomain: String(w.teamDomain ?? ""), aud: String(w.aud ?? "") } : null;
  } catch {
    return null;
  }
}

/** Whether a request is for the web client: it came to the web client's host. */
export function isWebRequest(req: Request, env: Env): boolean {
  const web = webSettings(env);
  return !!web && new URL(req.url).hostname === web.host;
}

const FILES: Record<string, { body: string; type: string }> = {
  "/app.js": { body: appJs, type: "text/javascript; charset=utf-8" },
  "/app.css": { body: appCss, type: "text/css; charset=utf-8" },
  "/sw.js": { body: serviceWorker, type: "text/javascript; charset=utf-8" },
  "/icon.svg": { body: iconSvg, type: "image/svg+xml" },
  "/manifest.webmanifest": { body: manifest, type: "application/manifest+json" },
};

const COMMON_HEADERS = {
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
  "cross-origin-opener-policy": "same-origin",
  "cross-origin-resource-policy": "same-origin",
  "permissions-policy": "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
};

/** The page's policy: its own nonce'd script (and what that script loads), its own styles, and nothing from elsewhere. */
export function pagePolicy(nonce: string): string {
  return [
    "default-src 'none'",
    `script-src 'nonce-${nonce}' 'strict-dynamic'`,
    "style-src 'self'",
    // https: only for a message's remote images, once the reader asks for them (its frame has its own, narrower rules).
    "img-src 'self' data: blob: https:",
    "connect-src 'self'",
    "frame-src 'self'",
    "worker-src 'self'",
    "manifest-src 'self'",
    "base-uri 'none'",
    "form-action 'none'",
    "frame-ancestors 'none'",
    "object-src 'none'",
  ].join("; ");
}

function page(): Response {
  const nonce = btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(16))));
  return new Response(indexHtml.replaceAll("{{nonce}}", nonce), {
    headers: { ...COMMON_HEADERS, "content-type": "text/html; charset=utf-8", "content-security-policy": pagePolicy(nonce), "cache-control": "no-store" },
  });
}

function denied(status: number, message: string): Response {
  return new Response(`${message}\n`, { status, headers: { ...COMMON_HEADERS, "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" } });
}

/** Paths the browser never reaches: signing machines in and managing people stay with the command line. */
const CLI_ONLY = /^\/api\/(connect|machines|users|web\/logins)(\/|$)/;

export async function handleWeb(req: Request, env: Env, ctx?: ExecutionContext): Promise<Response> {
  const web = webSettings(env);
  if (!web?.teamDomain || !web.aud) return denied(503, "The web client isn't set up: the admin runs `cloudmail web enable`.");
  const identity = await verifyAccess(req, { teamDomain: web.teamDomain, aud: web.aud });
  if (typeof identity === "string") return denied(403, `Sign in through Cloudflare Access first (${identity}).`);
  const caller = await userForLogin(env, identity.email);
  if (!caller) return denied(403, `${identity.email} has no mail here. The admin can let it in with \`cloudmail web allow ${identity.email} --user <name>\`.`);

  const url = new URL(req.url);
  const path = url.pathname;
  if (!path.startsWith("/api/")) {
    if (req.method !== "GET" && req.method !== "HEAD") return error("method not allowed", 405);
    const file = FILES[path];
    if (file) {
      return new Response(file.body, { headers: { ...COMMON_HEADERS, "content-type": file.type, "cache-control": "no-cache" } });
    }
    // Every other path is the app, which reads where it is from the URL.
    return page();
  }

  // A page elsewhere can make the browser send a request here with the Access cookie; it can't add a header without
  // asking first (CORS), and nothing here answers that question.
  if (req.method !== "GET" && req.method !== "HEAD") {
    const site = req.headers.get("sec-fetch-site");
    if (req.headers.get("x-cloudmail") !== "web" || (site && site !== "same-origin")) return error("cross-site request refused", 403);
  }
  // New-mail notices: the user's own Watchers object, as for `cloudmail watch`, its sockets tagged as the browser's.
  // A WebSocket is not held to CORS, so a page elsewhere could open one with the Access cookie: only this host's own
  // page may.
  if (path === "/api/watch") {
    if (req.headers.get("origin") !== url.origin) return error("cross-site request refused", 403);
    return openWatcher(env, caller.id, "web", req);
  }
  if (CLI_ONLY.test(path)) return error("this is done with the cloudmail command, not in the browser", 403);
  if (path === "/api/web/session") return json({ user: { name: caller.name }, email: identity.email });

  // Undo send hands a draft to a timer; this is the net under a timer the platform stopped.
  ctx?.waitUntil(sendOverdue(env, caller).catch((err) => console.error("overdue sends", err)));
  const res = await handleApi(req, env, ctx, caller);
  const headers = new Headers(res.headers);
  for (const [k, v] of Object.entries(COMMON_HEADERS)) if (!headers.has(k)) headers.set(k, v);
  if (!headers.has("cache-control")) headers.set("cache-control", "private, no-store");
  return new Response(res.body, { status: res.status, headers });
}

