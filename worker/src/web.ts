/**
 * The web client, served at the hosts `cloudmail web enable` gave it (WEB_HOST, e.g. mail.example.com). The Worker signs
 * people in itself (signin.ts): every request there, page or API, needs a session, which opens one user's mail, never
 * the admin's powers; without one a page is the sign-in page and the API answers 401. The page runs only its own
 * script, under a nonce-based Content-Security-Policy; nothing comes from anywhere else.
 */
import { handleApi } from "./api";
import { sendOverdue } from "./extras";
import { handleMcp, MCP_PATH } from "./mcp";
import { handleOAuth } from "./oauth";
import { handleAuth, sessionFor, signInConfig, signInPage } from "./signin";
import { error, json } from "./util";
import { openWatcher } from "./watchers";
import appCss from "../web/app.css?raw";
import appJs from "../web/app.js?raw";
import iconSvg from "../web/icon.svg?raw";
import indexHtml from "../web/index.html?raw";
import manifest from "../web/manifest.webmanifest?raw";
import serviceWorker from "../web/sw.js?raw";

/**
 * The web client's hosts: from cloudflare.config.ts (`cloudmail web enable` writes them to install.json; WEB_HOST, the
 * first and then any others, comma-separated), or else from the WEB_ACCESS secret the browser's first-run setup sets
 * (firstrun.ts; JSON, `{host}`, named when Cloudflare Access stood in front of the web client). `host` is the first.
 * Null: off.
 */
export function webSettings(env: Env): { host: string; hosts: string[] } | null {
  const hosts = (env.WEB_HOST ?? "")
    .split(",")
    .map((h) => h.trim().toLowerCase())
    .filter(Boolean);
  if (hosts.length) return { host: hosts[0], hosts };
  try {
    const w = env.WEB_ACCESS ? JSON.parse(env.WEB_ACCESS) : null;
    if (typeof w?.host === "string" && w.host) {
      const host = w.host.toLowerCase();
      return { host, hosts: [host] };
    }
    return null;
  } catch {
    return null;
  }
}

/** Whether a request is for the web client: it came to one of the web client's hosts. */
export function isWebRequest(req: Request, env: Env): boolean {
  const web = webSettings(env);
  return !!web && web.hosts.includes(new URL(req.url).hostname);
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

/** Paths the browser never reaches: signing machines in, managing people and setting up sign-in stay with the command line. */
const CLI_ONLY = /^\/api\/(connect|machines|users|web\/(logins|signin))(\/|$)/;

export async function handleWeb(req: Request, env: Env, ctx?: ExecutionContext): Promise<Response> {
  const url = new URL(req.url);
  const path = url.pathname;
  // Agents through MCP, and the OAuth that lets them in (mcp.ts, oauth.ts): they carry tokens, not this browser's session.
  if (path === MCP_PATH) return withHeaders(await handleMcp(req, env, url, ctx));
  const oauth = await handleOAuth(req, env, url);
  if (oauth) return oauth;
  const auth = await handleAuth(req, env, url, ctx);
  if (auth) return auth;
  const session = await sessionFor(req, env);
  if (!session) {
    if (path.startsWith("/api/")) return withHeaders(error("sign in first", 401));
    if (req.method !== "GET" && req.method !== "HEAD") return error("method not allowed", 405);
    return signInPage(env, { config: await signInConfig(env) });
  }
  const caller = session.caller;

  if (!path.startsWith("/api/")) {
    if (req.method !== "GET" && req.method !== "HEAD") return error("method not allowed", 405);
    const file = FILES[path];
    if (file) {
      return new Response(file.body, { headers: { ...COMMON_HEADERS, "content-type": file.type, "cache-control": "no-cache" } });
    }
    // Every other path is the app, which reads where it is from the URL.
    return page();
  }

  // A page elsewhere can make the browser send a request here with the session cookie (on a top-level navigation);
  // it can't add a header without asking first (CORS), and nothing here answers that question.
  if (req.method !== "GET" && req.method !== "HEAD") {
    const site = req.headers.get("sec-fetch-site");
    if (req.headers.get("x-cloudmail") !== "web" || (site && site !== "same-origin")) return error("cross-site request refused", 403);
  }
  // New-mail notices: the user's own Watchers object, as for `cloudmail watch`, its sockets tagged as the browser's.
  // A WebSocket is not held to CORS: only this host's own page may open one.
  if (path === "/api/watch") {
    if (req.headers.get("origin") !== url.origin) return error("cross-site request refused", 403);
    return openWatcher(env, caller.id, "web", req);
  }
  if (CLI_ONLY.test(path)) return error("this is done with the cloudmail command, not in the browser", 403);
  if (path === "/api/web/session") {
    // A Cloudflare sign-in names a user id, which is no one's to read: the page shows the user's name.
    return json({ user: { name: caller.name }, signed_in_with: session.provider, email: session.provider === "google" ? session.identity : null });
  }

  // Undo send hands a draft to a timer; this is the net under a timer the platform stopped.
  ctx?.waitUntil(sendOverdue(env, caller).catch((err) => console.error("overdue sends", err)));
  return withHeaders(await handleApi(req, env, ctx, caller));
}

function withHeaders(res: Response): Response {
  const headers = new Headers(res.headers);
  for (const [k, v] of Object.entries(COMMON_HEADERS)) if (!headers.has(k)) headers.set(k, v);
  if (!headers.has("cache-control")) headers.set("cache-control", "private, no-store");
  return new Response(res.body, { status: res.status, headers });
}
