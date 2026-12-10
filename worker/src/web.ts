/**
 * The web client, served at the hosts `cloudmail web enable` gave it (WEB_HOST, e.g. mail.example.com). The Worker signs
 * people in itself (signin.ts): every request there, page or API, needs a session, which opens one user's mail, never
 * the admin's powers; without one a page is the sign-in page and the API answers 401. The page runs only its own
 * script, under a nonce-based Content-Security-Policy; nothing comes from anywhere else.
 */
import { handleApi } from "./api";
import { sendOverdue, webBoot } from "./extras";
import { handleAuth, sessionFor, signInConfig, signInPage } from "./signin";
import { error, isWebRequest, json, webSettings } from "./util";
import { openWatcher } from "./watchers";
import appCss from "../web/app.css?raw";
import appJs from "../web/app.js?raw";
import iconSvg from "../web/icon.svg?raw";
import indexHtml from "../web/index.html?raw";
import manifest from "../web/manifest.webmanifest?raw";
import serviceWorker from "../web/sw.js?raw";

export { isWebRequest, webSettings };

/** Fast 64-bit FNV-1a pair as 16 hex chars for asset cache-busting and ETags. */
function assetHash(s: string): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193);
    h2 = Math.imul(h2 ^ (c + i), 0x01000193);
  }
  return (h1 >>> 0).toString(16).padStart(8, "0") + (h2 >>> 0).toString(16).padStart(8, "0");
}

function asset(body: string, type: string) {
  const hash = assetHash(body);
  return { body, type, hash, etag: `"${hash}"` };
}

const FILES: Record<string, ReturnType<typeof asset>> = {
  "/app.js": asset(appJs, "text/javascript; charset=utf-8"),
  "/app.css": asset(appCss, "text/css; charset=utf-8"),
  "/sw.js": asset(serviceWorker, "text/javascript; charset=utf-8"),
  "/icon.svg": asset(iconSvg, "image/svg+xml"),
  "/manifest.webmanifest": asset(manifest, "application/manifest+json"),
};

// Pre-inline CSS and versioned script hash once per isolate; only the per-request CSP nonce varies.
const PAGE_TEMPLATE = indexHtml
  .replace("{{css}}", () => appCss)
  .replace("{{jsVersion}}", () => FILES["/app.js"].hash);

const COMMON_HEADERS = {
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
  "cross-origin-opener-policy": "same-origin",
  "cross-origin-resource-policy": "same-origin",
  "permissions-policy": "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
};

/** The page's policy: its own nonce'd script and stylesheet (and what that script loads), and nothing from elsewhere. */
export function pagePolicy(nonce: string): string {
  return [
    "default-src 'none'",
    `script-src 'nonce-${nonce}' 'strict-dynamic'`,
    `style-src 'nonce-${nonce}' 'self'`,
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

const VIEW_BY_PATH: Record<string, string> = {
  "/": "inbox",
  "/screener": "screener",
  "/reply-later": "reply_later",
  "/set-aside": "set_aside",
  "/snoozed": "snoozed",
  "/starred": "starred",
  "/label": "label",
  "/drafts": "drafts",
  "/sent": "sent",
  "/archive": "archive",
  "/search": "search",
};

function bootPathFor(url: URL): string {
  const clean = url.pathname.replace(/\/+$/, "") || "/";
  const view = VIEW_BY_PATH[clean] ?? "inbox";
  const params = new URLSearchParams({ view });
  const label = url.searchParams.get("l") ?? "";
  if (view === "label" && label) params.set("label", label);
  return `/api/web/boot?${params}`;
}

function page(url: URL): Response {
  const nonce = btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(16))));
  return new Response(PAGE_TEMPLATE.replaceAll("{{nonce}}", nonce), {
    headers: {
      ...COMMON_HEADERS,
      "content-type": "text/html; charset=utf-8",
      "content-security-policy": pagePolicy(nonce),
      "cache-control": "no-store",
      // Start fetching the script and bootstrap data in parallel from packet 1 of the document response.
      link: `</app.js?v=${FILES["/app.js"].hash}>; rel=modulepreload, <${bootPathFor(url)}>; rel=preload; as=fetch; crossorigin=anonymous`,
    },
  });
}

function staticFile(req: Request, path: string, url: URL, file: ReturnType<typeof asset>): Response {
  const versioned = path !== "/sw.js" && url.searchParams.get("v") === file.hash;
  const cacheControl = versioned ? "private, max-age=31536000, immutable" : "private, no-cache";
  const inm = req.headers.get("if-none-match");
  if (inm && inm.split(",").some((t) => t.trim().replace(/^W\//, "") === file.etag)) {
    return new Response(null, { status: 304, headers: { ...COMMON_HEADERS, etag: file.etag, "cache-control": cacheControl } });
  }
  return new Response(file.body, {
    headers: { ...COMMON_HEADERS, "content-type": file.type, etag: file.etag, "cache-control": cacheControl },
  });
}

/** Paths the browser never reaches: signing machines in, managing people and setting up sign-in stay with the command line. */
const CLI_ONLY = /^\/api\/(connect|machines|users|web\/(logins|signin))(\/|$)/;

export async function handleWeb(req: Request, env: Env, ctx?: ExecutionContext): Promise<Response> {
  const url = new URL(req.url);
  const path = url.pathname;
  // Agents through MCP, and the OAuth that lets them in (mcp.ts, oauth.ts): they carry tokens, not this browser's session.
  if (path === "/mcp") {
    const { handleMcp } = await import("./mcp");
    return withHeaders(await handleMcp(req, env, url, ctx));
  }
  if (path.startsWith("/oauth/") || path.startsWith("/.well-known/")) {
    const oauth = await (await import("./oauth")).handleOAuth(req, env, url);
    if (oauth) return oauth;
  }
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
    if (file) return staticFile(req, path, url, file);
    // Every other path is the app, which reads where it is from the URL.
    return page(url);
  }

  // A page elsewhere can make the browser send a request here with the session cookie (on a top-level navigation);
  // it can't add a header without asking first (CORS), and nothing here answers that question.
  if (req.method !== "GET" && req.method !== "HEAD") {
    const site = req.headers.get("sec-fetch-site");
    if (req.headers.get("x-cloudmail") !== "web" || (site && site !== "same-origin")) return withHeaders(error("cross-site request refused", 403));
  }
  // New-mail notices: the user's own Watchers object, as for `cloudmail watch`, its sockets tagged as the browser's.
  // A WebSocket is not held to CORS: only this host's own page may open one.
  if (path === "/api/watch") {
    if (req.headers.get("origin") !== url.origin) return withHeaders(error("cross-site request refused", 403));
    return openWatcher(env, caller.id, "web", req);
  }
  if (CLI_ONLY.test(path)) return withHeaders(error("this is done with the cloudmail command, not in the browser", 403));
  if (path === "/api/web/session") {
    // A Cloudflare sign-in names a user id, which is no one's to read: the page shows the user's name.
    return withHeaders(json({ user: { name: caller.name }, signed_in_with: session.provider, email: session.provider === "google" ? session.identity : null }));
  }

  // Undo send hands a draft to a timer; this is the net under a timer the platform stopped.
  ctx?.waitUntil(sendOverdue(env, caller).catch((err) => console.error("overdue sends", err)));
  if (path === "/api/web/boot" && req.method === "GET") return withHeaders(await webBoot(env, caller, url));
  return withHeaders(await handleApi(req, env, ctx, caller));
}

function withHeaders(res: Response): Response {
  const headers = new Headers(res.headers);
  for (const [k, v] of Object.entries(COMMON_HEADERS)) if (!headers.has(k)) headers.set(k, v);
  if (!headers.has("cache-control")) headers.set("cache-control", "private, no-store");
  return new Response(res.body, { status: res.status, headers });
}
