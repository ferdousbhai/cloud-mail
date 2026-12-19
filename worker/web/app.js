// Cloudmail in the browser. One file, no dependencies, served by the Worker under a nonce'd CSP: the page builds
// itself from the JSON API (docs/API.md), and a message's HTML is only ever shown in a sandboxed frame the Worker
// serves with its own policy (no scripts, no remote loads until asked).
// @ts-check

/** Seconds a sent message waits, so it can be taken back. */
const UNDO_S = 10;
/** Without live notices, how often the window looks for new mail. */
const POLL_MS = 60_000;
/** Where the Worker says the moment mail changes: a WebSocket to the user's own Watchers object (`{"event":"changed"}`). */
const WATCH_PATH = "/api/watch";
/** A word on a quiet socket now and then, so nothing between here and Cloudflare closes it for idling. */
const PING_MS = 30_000;
/** How long a tab suppresses the Watchers echo of its own mutation before expiring it. */
const ECHO_TTL_MS = 3_000;
/** Maximum fetched threads kept in tab RAM for instant switches. */
const THREAD_CACHE_MAX = 48;
/** Maximum live thread panes kept mounted (hidden) so revisiting a thread reuses its iframes without re-fetching. */
const THREAD_PANE_MAX = 16;
/** Bounded per-account IndexedDB cache shared with sw.js (cleared on sign-out, 401, or account switch). */
const IDB_NAME = "cloudmail-cache";
const IDB_VER = 1;
const IDB_STORES = ["meta", "views", "threads", "bodies"];
const IDB_THREAD_MAX = 150;
const IDB_THREAD_BYTES = 25 * 1024 * 1024;
const IDB_SINGLE_MAX = 6 * 1024 * 1024;
/** Text attachment previews render this many characters first so multi-megabyte logs stay responsive; the rest can be expanded or downloaded. */
const PREVIEW_MAX_CHARS = 500_000;

// ---------- small things ----------

/**
 * An element: `h("div", {class: "x", onclick: f, title: "t"}, child, "text", [more])`.
 * @param {string} tag
 * @param {Record<string, any> | null} [props]
 * @param {...any} kids
 * @returns {any}
 */
function h(tag, props, ...kids) {
  const el = /** @type {any} */ (document.createElement(tag));
  for (const [k, v] of Object.entries(props ?? {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "class") el.className = v;
    else if (k === "value") el.value = v;
    else el.setAttribute(k, v === true ? "" : String(v));
  }
  append(el, kids);
  return el;
}
/** @param {Element} el @param {any[]} kids */
function append(el, kids) {
  for (const k of kids) {
    if (k === null || k === undefined || k === false) continue;
    if (Array.isArray(k)) append(el, k);
    else el.append(k instanceof Node ? k : String(k));
  }
}
/** @param {Element} el @param {...any} kids */
function fill(el, ...kids) {
  el.replaceChildren();
  append(el, kids);
  return el;
}

const PATHS = {
  logo: "M3 5h18v14H3z M3 6l9 7 9-7",
  inbox: "M3 13h5l2 3h4l2-3h5 M5 5h14l2 8v6H3v-6z",
  screener: "M3 4h18l-7 8v6l-4 2v-8z",
  later: "M9 14 4 9l5-5 M4 9h11a5 5 0 0 1 0 10h-3",
  aside: "M6 3h12v18l-6-4-6 4z",
  snooze: "M10 2h4 M12 2v3 M12 21a8 8 0 1 0 0-16 8 8 0 0 0 0 16z M12 10v3l2 2",
  drafts: "M4 20h4L20 8l-4-4L4 16z M14 6l4 4",
  sent: "M22 2 11 13 M22 2l-7 20-4-9-9-4z",
  archive: "M3 4h18v4H3z M5 8v12h14V8 M10 12h4",
  search: "M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14z M21 21l-5-5",
  compose: "M12 20h9 M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z",
  back: "M15 18l-6-6 6-6",
  reply: "M9 14 4 9l5-5 M4 9h11a5 5 0 0 1 5 5v4",
  replyAll: "M7 14 2 9l5-5 M12 14 7 9l5-5 M7 9h9a5 5 0 0 1 5 5v4",
  trash: "M3 6h18 M8 6V4h8v2 M6 6l1 14h10l1-14",
  unread: "M3 5h18v14H3z M3 6l9 7 9-7",
  image: "M3 5h18v14H3z M3 16l5-5 4 4 3-3 6 6 M15 9h.01",
  clip: "M21 11l-9 9a5 5 0 0 1-7-7l9-9a3.5 3.5 0 0 1 5 5l-9 9a2 2 0 0 1-3-3l8-8",
  menu: "M4 6h16 M4 12h16 M4 18h16",
  x: "M6 6l12 12 M18 6 6 18",
  download: "M12 3v12 M7 10l5 5 5-5 M5 21h14",
  eye: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z",
  keys: "M3 6h18v12H3z M7 10h.01 M11 10h.01 M15 10h.01 M8 14h8",
  star: "M12 3l2.8 5.7 6.2.9-4.5 4.4 1.1 6.2L12 17.3 6.4 20.2l1.1-6.2L3 9.6l6.2-.9z",
  label: "M2 11V4h7l8 8-7 7z M5.5 7.5h.01 M13 4l8 8-7 7",
  forward: "M15 14l5-5-5-5 M20 9H9a5 5 0 0 0-5 5v4",
  plus: "M12 5v14 M5 12h14",
  signout: "M9 21H5V3h4 M16 17l5-5-5-5 M21 12H9",
};
/** @type {Partial<Record<keyof typeof PATHS, SVGSVGElement>>} */
const ICON_CACHE = {};
/** @param {keyof typeof PATHS} name */
function icon(name) {
  let tpl = ICON_CACHE[name];
  if (!tpl) {
    tpl = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    tpl.setAttribute("viewBox", "0 0 24 24");
    tpl.setAttribute("class", `icon icon-${name}`);
    tpl.setAttribute("aria-hidden", "true");
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", PATHS[name]);
    tpl.append(path);
    ICON_CACHE[name] = tpl;
  }
  return /** @type {SVGSVGElement} */ (tpl.cloneNode(true));
}

const timeFmt = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const dayFmt = new Intl.DateTimeFormat(undefined, { weekday: "short" });
const dateFmt = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });
const yearFmt = new Intl.DateTimeFormat(undefined, { year: "numeric", month: "short", day: "numeric" });
const fullFmt = new Intl.DateTimeFormat(undefined, { weekday: "short", year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
let dayCacheAt = 0;
let dayStart = 0;
let dayEnd = 0;
let dayYear = 0;
/** @param {number} ms */
function when(ms) {
  const now = Date.now();
  if (now >= dayEnd || now - dayCacheAt > 60_000) {
    const d = new Date(now);
    dayCacheAt = now;
    dayYear = d.getFullYear();
    d.setHours(0, 0, 0, 0);
    dayStart = d.getTime();
    dayEnd = dayStart + 864e5;
  }
  if (ms >= dayStart && ms < dayEnd) return timeFmt.format(ms);
  if (now - ms < 6 * 864e5 && ms < now) return dayFmt.format(ms);
  return new Date(ms).getFullYear() === dayYear ? dateFmt.format(ms) : yearFmt.format(ms);
}
/** @param {number} n */
function size(n) {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}
/** @param {{name?: string, email: string}} a */
function addr(a) {
  if (!a.name) return a.email;
  return /[",;<>@]/.test(a.name) ? `"${a.name.replace(/"/g, "")}" <${a.email}>` : `${a.name} <${a.email}>`;
}
/** @param {{name?: string, email: string}} a */
const who = (a) => a.name || a.email;

// ---------- the API ----------

class ApiError extends Error {
  /** @param {string} message @param {number} status */
  constructor(message, status) {
    super(message);
    this.status = status;
  }
}

/** Expiring tokens for Watchers broadcasts triggered by this tab's own mutations. @type {{expiresAt: number}[]} */
const pendingEchoes = [];

/**
 * Whether a successful request to `path` with `method` broadcasts to the user's Watchers socket.
 * @param {string} method
 * @param {string} path
 * @param {any} body
 */
function notifiesWatchers(method, path, body) {
  if (method === "GET" || method === "HEAD") return false;
  const clean = path.split("?")[0];
  if (method === "DELETE") return /^\/api\/(threads|labels)\/[^/]+$/.test(clean);
  if (method === "PATCH") return /^\/api\/labels\/[^/]+$/.test(clean);
  if (method !== "POST") return false;
  if (clean === "/api/send" || clean === "/api/labels") return true;
  if (/^\/api\/senders\/[^/]+$/.test(clean)) return true;
  if (/^\/api\/drafts\/[\w-]+\/send$/.test(clean)) return true;
  if (/^\/api\/threads\/[\w-]+\/(move|read|star)$/.test(clean)) return true;
  if (/^\/api\/threads\/[\w-]+\/labels$/.test(clean)) return Boolean(body?.add?.length || body?.remove?.length);
  return false;
}

/**
 * Consumes one non-expired self-echo token if present.
 * @returns {boolean}
 */
function consumeSelfEcho() {
  const now = Date.now();
  while (pendingEchoes.length && pendingEchoes[0].expiresAt <= now) pendingEchoes.shift();
  if (!pendingEchoes.length) return false;
  pendingEchoes.shift();
  return true;
}

/**
 * @param {string} path
 * @param {{method?: string, body?: any}} [opts]
 * @returns {Promise<any>}
 */
async function api(path, { method = "GET", body } = {}) {
  // Register before fetch: waitUntil(notifyWatchers) can deliver the WS echo before the HTTP response resolves.
  const echo = S.live && notifiesWatchers(method, path, body) ? { expiresAt: Date.now() + ECHO_TTL_MS } : null;
  if (echo) pendingEchoes.push(echo);
  const cancelEcho = () => {
    if (!echo) return;
    const i = pendingEchoes.indexOf(echo);
    if (i !== -1) pendingEchoes.splice(i, 1);
  };
  /** @type {Response} */
  let res;
  try {
    /** @type {Record<string, string>} */
    const headers = {};
    if (method !== "GET" && method !== "HEAD") headers["x-cloudmail"] = "web";
    if (body !== undefined) headers["content-type"] = "application/json";
    res = await fetch(path, {
      method,
      credentials: "same-origin",
      // Nothing here redirects; should something, it is not this API's answer.
      redirect: "manual",
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    cancelEcho();
    throw new ApiError("Cloudmail can't be reached. Are you online?", 0);
  }
  if (res.type === "opaqueredirect" || res.status === 401) {
    cancelEcho();
    signedOut();
    throw new ApiError("Your sign-in has expired.", 401);
  }
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    cancelEcho();
    throw new ApiError(data.error || `${res.status} ${res.statusText}`, res.status);
  }
  return data;
}

// ---------- state ----------

/** @typedef {{id: string, name: string, color: string, threads?: number, unread?: number}} Label */
/** @typedef {{id: string, subject: string, folder: string, snippet: string, from: {name: string, email: string}, to_address: string, message_count: number, unread: boolean, has_attachments: boolean, last_at: number, starred?: boolean, has_draft?: boolean, labels?: Label[], reply_later?: boolean, set_aside?: boolean, snoozed_until?: number|null, sort_at?: number}} Thread */

const VIEWS = {
  inbox: { title: "Inbox", icon: "inbox", path: "/" },
  screener: { title: "The Screener", icon: "screener", path: "/screener" },
  reply_later: { title: "Reply Later", icon: "later", path: "/reply-later" },
  set_aside: { title: "Set Aside", icon: "aside", path: "/set-aside" },
  snoozed: { title: "Snoozed", icon: "snooze", path: "/snoozed" },
  starred: { title: "Starred", icon: "star", path: "/starred" },
  label: { title: "Label", icon: "label", path: "/label" },
  drafts: { title: "Drafts", icon: "drafts", path: "/drafts" },
  sent: { title: "Sent", icon: "sent", path: "/sent" },
  archive: { title: "Archive", icon: "archive", path: "/archive" },
  search: { title: "Search", icon: "search", path: "/search" },
};
/** @typedef {keyof typeof VIEWS} ViewName */
const PILES = ["inbox", "reply_later", "set_aside", "snoozed"];

const S = {
  /** @type {ViewName} */ view: "inbox",
  query: "",
  /** @type {Thread[]} */ threads: [],
  /** @type {any[]} */ screener: [],
  /** @type {any[]} */ drafts: [],
  /** Where the drafts after those in `drafts` begin; null when there are none. @type {string|null} */ draftsCursor: null,
  loading: true,
  hasMore: false,
  /** The thread or sender or draft picked in the list. @type {string|null} */ selected: null,
  /** @type {{thread: Thread, messages: any[], state?: any}|null} */ open: null,
  /** Threads whose remote images were asked for. */ images: new Set(),
  /** Messages unfolded by hand. */ unfolded: new Set(),
  /** @type {Record<string, number>} */ counts: {},
  /** @type {{name: string, email: string}[]} */ identities: [],
  /** The user's labels, with their counts. @type {Label[]} */ labels: [],
  /** The label whose threads are listed (its ID), in the view `label`. */ label: "",
  /** Whose mail this is: the signed-in user's name. */
  me: "",
  /** @type {(() => Promise<void>)|null} */ undo: null,
  listSeq: 0,
  threadSeq: 0,
  live: false,
};

const phone = () => matchMedia("(max-width: 820px)").matches;

// ---------- layout ----------

const els = /** @type {Record<string, any>} */ ({});

function layout() {
  const shell = document.getElementById("app");
  els.side = shell?.querySelector(".side") ?? h("nav", { class: "side", "aria-label": "Mailboxes" });
  els.search = h("input", {
    type: "search",
    placeholder: "Search all mail",
    "aria-label": "Search",
    autocomplete: "off",
    oninput: () => searchTyped(),
    onkeydown: (/** @type {KeyboardEvent} */ e) => {
      if (e.key === "Escape") {
        els.search.value = "";
        els.search.blur();
        if (S.view === "search") go("inbox");
      } else if (e.key === "Enter") {
        searchTyped(true);
        els.search.blur();
      }
    },
  });
  els.head = h("div", { class: "list-head" });
  els.rows = h("div", { class: "rows", role: "list" });
  els.list = shell?.querySelector(".list") ?? h("section", { class: "list" });
  fill(
    els.list,
    h(
      "div",
      { class: "list-top" },
      h("button", { class: "tool menu-btn", title: "Mailboxes", "aria-label": "Mailboxes", onclick: () => document.body.classList.toggle("drawer") }, icon("menu")),
      h("label", { class: "search" }, icon("search"), els.search, h("kbd", null, "/")),
    ),
    els.head,
    els.rows,
  );
  els.read = shell?.querySelector(".read") ?? h("main", { class: "read" });
  els.toasts = h("div", { class: "toasts", role: "status", "aria-live": "polite" });
  if (!shell) document.body.append(h("div", { class: "app", id: "app" }, els.side, els.list, els.read));
  document.body.append(
    h("div", { class: "drawer-scrim", onclick: () => document.body.classList.remove("drawer") }),
    h("button", { class: "fab", title: "Compose (c)", "aria-label": "Compose", onclick: () => openCompose({}) }, icon("compose")),
    els.toasts,
  );
}

function renderSide() {
  const c = S.counts;
  /** @param {ViewName} v @param {number} [n] @param {boolean} [badge] */
  const nav = (v, n, badge) =>
    h(
      "button",
      { class: `nav${S.view === v ? " on" : ""}`, onclick: () => go(v), "aria-current": S.view === v ? "page" : undefined },
      icon(/** @type {any} */ (VIEWS[v].icon)),
      VIEWS[v].title,
      n ? h("span", { class: `n${badge ? " badge" : ""}` }, n) : null,
    );
  fill(
    els.side,
    h("div", { class: "brand" }, icon("logo"), "cloudmail"),
    h("button", { class: "compose-btn", onclick: () => openCompose({}), title: "Compose (c)" }, icon("compose"), "Compose"),
    nav("inbox", c.inbox_unread, true),
    h("div", { class: "sep" }),
    nav("screener", c.screener, true),
    nav("reply_later", c.reply_later),
    nav("set_aside", c.set_aside),
    nav("snoozed", c.snoozed),
    nav("starred"),
    h("div", { class: "sep" }),
    nav("drafts", c.drafts),
    nav("sent"),
    nav("archive"),
    h("div", { class: "sep" }),
    h(
      "div",
      { class: "side-head" },
      "Labels",
      h("button", { class: "tool", title: "New label", "aria-label": "New label", onclick: () => labelDialog(null) }, icon("plus")),
    ),
    S.labels.map((l) =>
      h(
        "button",
        {
          class: `nav label-nav${S.view === "label" && S.label === l.id ? " on" : ""}`,
          onclick: () => go("label", { label: l.id }),
          oncontextmenu: (/** @type {MouseEvent} */ e) => {
            e.preventDefault();
            labelDialog(l);
          },
          title: `${l.name} (right-click to rename, recolour or delete)`,
        },
        dot(l.color),
        h("span", { class: "label-name" }, l.name),
        l.unread ? h("span", { class: "n" }, l.unread) : null,
      ),
    ),
    h(
      "div",
      { class: "who" },
      h("div", { class: "who-name" }, S.me ? `Signed in as ${S.me}` : ""),
      h("button", { class: "tool", onclick: showKeys, title: "Keyboard shortcuts (?)" }, icon("keys"), h("span", { class: "label" }, "Shortcuts")),
      h("button", { class: "tool", onclick: signOut, title: "Sign out of Cloudmail in this browser" }, icon("signout"), h("span", { class: "label" }, "Sign out")),
    ),
  );
  const unread = c.inbox_unread || 0;
  document.title = `${unread ? `(${unread}) ` : ""}${viewTitle()} · Cloudmail`;
}

// ---------- navigation ----------

/** The open view's title: a label's is its name. */
function viewTitle() {
  return S.view === "label" ? (S.labels.find((l) => l.id === S.label)?.name ?? "Label") : VIEWS[S.view].title;
}

/**
 * An element's colour, set through the CSSOM: the page's CSP lets no `style` attribute through.
 * @param {any} el @param {string} color
 */
function painted(el, color) {
  el.style.backgroundColor = /^#[0-9a-f]{6}$/i.test(color) ? color : "#888888";
  return el;
}

/** @param {string} color */
const dot = (color) => painted(h("span", { class: "dot" }), color);

/** @param {ViewName} view @param {{q?: string, thread?: string|null, replace?: boolean, label?: string}} [opts] */
function go(view, opts = {}) {
  const changed = view !== S.view || (view === "search" && opts.q !== S.query) || (view === "label" && opts.label !== undefined && opts.label !== S.label);
  S.view = view;
  if (view === "search") S.query = opts.q ?? S.query;
  if (view === "label" && opts.label !== undefined) S.label = opts.label;
  else if (document.activeElement !== els.search) els.search.value = "";
  document.body.classList.remove("drawer");
  const url = new URL(VIEWS[view].path, location.origin);
  if (view === "search") url.searchParams.set("q", S.query);
  if (view === "label") url.searchParams.set("l", S.label);
  if (opts.thread) url.searchParams.set("t", opts.thread);
  const next = url.pathname + url.search;
  if (next !== location.pathname + location.search) history[opts.replace ? "replaceState" : "pushState"](null, "", next);
  if (changed) {
    S.threads = [];
    S.loading = true;
    S.selected = opts.thread ?? null;
    if (!opts.thread) closeThread(false);
    renderList();
    renderSide();
    loadList();
  }
  if (opts.thread) openThread(opts.thread);
}

/** Parses the current location into its view and query params. */
function parseLocation() {
  const path = location.pathname.replace(/\/+$/, "") || "/";
  const view = /** @type {ViewName} */ (Object.keys(VIEWS).find((v) => VIEWS[/** @type {ViewName} */ (v)].path === path) ?? "inbox");
  const params = new URLSearchParams(location.search);
  return { view, q: params.get("q") ?? "", label: params.get("l") ?? "", thread: params.get("t") };
}

function fromLocation() {
  const loc = parseLocation();
  if (loc.view === "search") els.search.value = loc.q;
  S.view = /** @type {any} */ (null);
  go(loc.view, { ...loc, replace: true });
}

// ---------- local cache (IndexedDB) ----------

/** @type {Promise<IDBDatabase|null>|null} */
let idbPromise = null;
/** Incremented on every sign-out / account-switch wipe so in-flight writes never resurrect cleared data. */
let cacheEpoch = 0;
let lastTouchAt = 0;
const nextTouch = () => (lastTouchAt = Math.max(Date.now(), lastTouchAt + 1));

/** @returns {Promise<IDBDatabase|null>} */
function idbOpen() {
  if (typeof indexedDB === "undefined") return Promise.resolve(null);
  if (!idbPromise) {
    idbPromise = new Promise((resolve) => {
      try {
        const req = indexedDB.open(IDB_NAME, IDB_VER);
        req.onupgradeneeded = () => {
          const db = req.result;
          if (!db.objectStoreNames.contains("meta")) db.createObjectStore("meta", { keyPath: "key" });
          if (!db.objectStoreNames.contains("views")) db.createObjectStore("views", { keyPath: "key" });
          if (!db.objectStoreNames.contains("threads")) {
            db.createObjectStore("threads", { keyPath: "id" }).createIndex("by_access", "accessedAt");
          }
          if (!db.objectStoreNames.contains("bodies")) {
            db.createObjectStore("bodies", { keyPath: "key" }).createIndex("by_access", "accessedAt");
          }
        };
        req.onsuccess = () => {
          const db = req.result;
          db.onversionchange = () => {
            db.close();
            idbPromise = null;
          };
          resolve(db);
        };
        req.onerror = () => {
          idbPromise = null;
          resolve(null);
        };
      } catch {
        idbPromise = null;
        resolve(null);
      }
    });
  }
  return idbPromise;
}

/** @param {ViewName} view @param {string} label @returns {string|null} */
function idbViewKey(view, label) {
  if (view === "search") return null;
  if (view === "label") return label ? `label:${label}` : null;
  return view;
}

/** @param {string} store @param {string} key @returns {Promise<any>} */
async function idbGet(store, key) {
  const db = await idbOpen();
  if (!db) return null;
  return new Promise((resolve) => {
    try {
      const req = db.transaction(store, "readonly").objectStore(store).get(key);
      req.onsuccess = () => resolve(req.result ?? null);
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
}

/** @param {string} store @param {any} value @param {number} [epoch] */
async function idbPut(store, value, epoch = cacheEpoch) {
  if (epoch !== cacheEpoch || signedOutShown) return;
  const db = await idbOpen();
  if (!db || epoch !== cacheEpoch || signedOutShown) return;
  await new Promise((resolve) => {
    try {
      const tx = db.transaction(store, "readwrite");
      tx.objectStore(store).put(value);
      tx.oncomplete = () => resolve(undefined);
      tx.onerror = () => resolve(undefined);
      tx.onabort = () => resolve(undefined);
    } catch {
      resolve(undefined);
    }
  });
}

/** @param {string[]} stores */
async function idbClearStores(stores) {
  const db = await idbOpen();
  if (!db) return;
  await new Promise((resolve) => {
    try {
      const tx = db.transaction(stores, "readwrite");
      for (const name of stores) tx.objectStore(name).clear();
      tx.oncomplete = () => resolve(undefined);
      tx.onerror = () => resolve(undefined);
      tx.onabort = () => resolve(undefined);
    } catch {
      resolve(undefined);
    }
  });
}

/** @param {{view: ViewName, label: string}} loc */
async function idbReadBoot(loc) {
  const viewKey = idbViewKey(loc.view, loc.label);
  const [meta, view] = await Promise.all([idbGet("meta", "boot"), viewKey ? idbGet("views", viewKey) : Promise.resolve(null)]);
  return { meta, view };
}

/**
 * @param {string} account
 * @param {{name: string, email: string}[]} identities
 * @param {Record<string, number>} counts
 * @param {Label[]} labels
 * @param {number} [epoch]
 */
function idbSaveBootSnapshot(account, identities, counts, labels, epoch = cacheEpoch) {
  if (!account) return Promise.resolve();
  return idbPut("meta", { key: "boot", account, identities, counts, labels, updatedAt: Date.now() }, epoch);
}

/** @param {ViewName} view @param {string} label @param {any[]} items @param {boolean} hasMore @param {number} [epoch] */
function idbSaveView(view, label, items, hasMore, epoch = cacheEpoch) {
  const key = idbViewKey(view, label);
  if (!key) return Promise.resolve();
  return idbPut("views", { key, items, hasMore, updatedAt: Date.now() }, epoch);
}

/** @param {string} id @param {ThreadData} data @param {number} [epoch] */
async function idbSaveThread(id, data, epoch = cacheEpoch) {
  if (epoch !== cacheEpoch || signedOutShown) return;
  let size = 0;
  try {
    size = JSON.stringify(data).length;
  } catch {
    return;
  }
  if (size > IDB_SINGLE_MAX) return;
  const db = await idbOpen();
  if (!db || epoch !== cacheEpoch || signedOutShown) return;
  await new Promise((resolve) => {
    try {
      const tx = db.transaction("threads", "readwrite");
      const store = tx.objectStore("threads");
      store.put({ id, data, size, accessedAt: nextTouch() });
      const cursorReq = store.index("by_access").openCursor(null, "prev");
      let count = 0;
      let bytes = 0;
      cursorReq.onsuccess = () => {
        const cursor = cursorReq.result;
        if (!cursor) return;
        const entry = cursor.value;
        const entrySize = entry.size ?? 0;
        if (entry.id === id) {
          count++;
          bytes += entrySize;
        } else if (count + 1 > IDB_THREAD_MAX || bytes + entrySize > IDB_THREAD_BYTES) {
          cursor.delete();
        } else {
          count++;
          bytes += entrySize;
        }
        cursor.continue();
      };
      tx.oncomplete = () => resolve(undefined);
      tx.onerror = () => resolve(undefined);
      tx.onabort = () => resolve(undefined);
    } catch {
      resolve(undefined);
    }
  });
}

/** @param {any} entry @param {number} [epoch] */
function idbTouchThread(entry, epoch = cacheEpoch) {
  if (!entry?.id) return Promise.resolve();
  return idbPut("threads", { ...entry, accessedAt: nextTouch() }, epoch);
}

/** @param {string} id @param {string[]} [messageIds] */
async function idbDeleteThreadAndBodies(id, messageIds = []) {
  const db = await idbOpen();
  if (!db) return;
  await new Promise((resolve) => {
    try {
      const tx = db.transaction(["threads", "bodies"], "readwrite");
      const threads = tx.objectStore("threads");
      const bodies = tx.objectStore("bodies");
      const deleteBodies = (/** @type {string[]} */ mids) => {
        for (const mid of mids) {
          bodies.delete(`${mid}:0`);
          bodies.delete(`${mid}:1`);
        }
      };
      if (messageIds.length) {
        deleteBodies(messageIds);
        threads.delete(id);
      } else {
        const req = threads.get(id);
        req.onsuccess = () => {
          const mids = (req.result?.data?.messages ?? []).map((/** @type {any} */ m) => m.id).filter(Boolean);
          deleteBodies(mids);
          threads.delete(id);
        };
      }
      tx.oncomplete = () => resolve(undefined);
      tx.onerror = () => resolve(undefined);
      tx.onabort = () => resolve(undefined);
    } catch {
      resolve(undefined);
    }
  });
}

/** @param {string} lowEmail */
async function idbDeleteSenderThreads(lowEmail) {
  const db = await idbOpen();
  if (!db) return;
  await new Promise((resolve) => {
    try {
      const tx = db.transaction(["threads", "bodies"], "readwrite");
      const threads = tx.objectStore("threads");
      const bodies = tx.objectStore("bodies");
      const cursorReq = threads.openCursor();
      cursorReq.onsuccess = () => {
        const cursor = cursorReq.result;
        if (!cursor) return;
        const entry = cursor.value;
        if (entry?.data?.thread?.from?.email?.toLowerCase() === lowEmail) {
          for (const m of entry.data.messages ?? []) {
            if (m?.id) {
              bodies.delete(`${m.id}:0`);
              bodies.delete(`${m.id}:1`);
            }
          }
          cursor.delete();
        }
        cursor.continue();
      };
      tx.oncomplete = () => resolve(undefined);
      tx.onerror = () => resolve(undefined);
      tx.onabort = () => resolve(undefined);
    } catch {
      resolve(undefined);
    }
  });
}

function persistCurrentView() {
  if (S.view === "search") return;
  const items = S.view === "screener" ? S.screener : S.view === "drafts" ? S.drafts : S.threads;
  idbSaveView(S.view, S.label, items, S.hasMore);
}

/** Wipes RAM thread cache, mounted DOM panes, and every IndexedDB store immediately. */
function clearAllCaches() {
  cacheEpoch++;
  clearThreadCache();
  return idbClearStores(IDB_STORES);
}

// ---------- lists ----------

/** @param {Thread} t */
const sortKey = (t) => t.sort_at ?? t.last_at;

/** @param {ViewName} view @param {any[]} items @param {boolean} hasMore */
function applyViewItems(view, items, hasMore) {
  if (view === "screener") S.screener = items ?? [];
  else if (view === "drafts") {
    S.drafts = items ?? [];
    S.draftsCursor = null;
  } else {
    S.threads = items ?? [];
    S.hasMore = Boolean(hasMore);
  }
}

async function loadCounts() {
  const epoch = cacheEpoch;
  try {
    const [views, labels] = await Promise.all([api("/api/views"), api("/api/labels").catch(() => ({ labels: [] }))]);
    S.counts = views.counts;
    S.labels = labels.labels;
    renderSide();
    if (S.view === "label") renderList();
    if (epoch === cacheEpoch && S.me) idbSaveBootSnapshot(S.me, S.identities, S.counts, S.labels, epoch);
  } catch (e) {
    if (e.status !== 401) console.warn(e);
  }
}

/** @param {boolean} [more] */
async function loadList(more = false) {
  const seq = ++S.listSeq;
  const epoch = cacheEpoch;
  const view = S.view;
  const label = S.label;
  const viewKey = !more ? idbViewKey(view, label) : null;
  const limit = 50;
  const before = more && S.threads.length ? `&before=${sortKey(S.threads[S.threads.length - 1])}` : "";
  let liveDone = false;
  let hydrated = false;
  if (viewKey) {
    idbGet("views", viewKey).then((snap) => {
      if (liveDone || seq !== S.listSeq || epoch !== cacheEpoch || !snap) return;
      applyViewItems(view, snap.items, snap.hasMore);
      S.loading = false;
      hydrated = true;
      renderList();
    });
  }
  try {
    if (view === "screener") {
      S.screener = (await api("/api/screener")).senders;
    } else if (view === "drafts") {
      // Read again, the list keeps the pages it had, up to the 200 drafts the worker gives at once.
      const page = more ? `limit=${limit}&cursor=${S.draftsCursor}` : `limit=${Math.max(limit, S.drafts.length)}`;
      const got = await api(`/api/drafts?${page}`);
      liveDone = true;
      if (seq !== S.listSeq) return;
      S.drafts = more ? [...S.drafts, ...got.drafts] : got.drafts;
      S.draftsCursor = got.next_cursor ?? null;
    } else {
      let path;
      if (PILES.includes(view)) path = `/api/views/${view}?limit=${limit}${before}`;
      else if (view === "search") {
        const params = parseSearch(S.query).params;
        if (![...params.keys()].length) {
          liveDone = true;
          S.loading = false;
          S.threads = [];
          renderList();
          return;
        }
        path = `/api/threads?${params}&limit=${limit}${before}`;
      } else if (view === "starred") path = `/api/threads?starred=1&limit=${limit}${before}`;
      else if (view === "label") path = `/api/threads?label=${encodeURIComponent(label)}&limit=${limit}${before}`;
      else path = `/api/threads?folder=${view}&limit=${limit}${before}`;
      const got = /** @type {Thread[]} */ ((await api(path)).threads);
      liveDone = true;
      if (seq !== S.listSeq) return;
      S.threads = more ? [...S.threads, ...got] : got;
      S.hasMore = got.length === limit;
    }
    liveDone = true;
    if (seq !== S.listSeq) return;
    S.loading = false;
    renderList();
    if (viewKey && epoch === cacheEpoch) {
      const items = view === "screener" ? S.screener : view === "drafts" ? S.drafts : S.threads;
      idbSaveView(view, label, items, S.hasMore, epoch);
    }
  } catch (e) {
    liveDone = true;
    if (seq === S.listSeq) {
      S.loading = false;
      if (hydrated) toast(e.message, { bad: true });
      else fill(els.rows, h("div", { class: "empty" }, h("strong", null, "Couldn't load this."), e.message));
    }
  }
}

/** @param {Thread} t */
function threadRow(t) {
  const now = Date.now();
  const woke = t.snoozed_until && t.snoozed_until <= now && t.snoozed_until > t.last_at;
  const tags = [
    t.reply_later && S.view !== "reply_later" ? h("span", { class: "tag" }, "Reply later") : null,
    t.set_aside && S.view !== "set_aside" ? h("span", { class: "tag" }, "Set aside") : null,
    S.view === "snoozed" && t.snoozed_until ? h("span", { class: "tag" }, `until ${when(t.snoozed_until)}`) : null,
    woke ? h("span", { class: "tag warn" }, "back from snooze") : null,
    (S.view === "search" || S.view === "archive" || S.view === "starred" || S.view === "label") && t.folder === "screener" ? h("span", { class: "tag warn" }, "in the Screener") : null,
    ...(t.labels ?? []).filter((l) => !(S.view === "label" && l.id === S.label)).map(labelChip),
  ].filter(Boolean);
  return h(
    "div",
    {
      class: `row${t.unread ? " unread" : ""}${S.selected === t.id ? " sel" : ""}`,
      role: "listitem",
      "data-id": t.id,
      onclick: () => {
        S.selected = t.id;
        openThread(t.id);
      },
    },
    h("div", { class: "from" }, who(t.from), t.message_count > 1 ? ` (${t.message_count})` : ""),
    h(
      "div",
      { class: "when" },
      t.has_draft ? h("span", { class: "draft-mark", title: "A reply waits in Drafts" }, "Draft") : null,
      t.starred ? h("span", { class: "starred", title: "Starred" }, icon("star")) : null,
      t.has_attachments ? icon("clip") : null,
      when(S.view === "snoozed" && t.snoozed_until ? t.snoozed_until : sortKey(t)),
    ),
    h("div", { class: "subj" }, t.subject),
    h("div", { class: "snip" }, t.snippet),
    tags.length ? h("div", { class: "tags" }, tags) : null,
  );
}

function renderList() {
  const v = VIEWS[S.view];
  const c = S.counts;
  let subtitle = "";
  /** @type {any[]} */
  let rows = [];
  if (S.view === "screener") {
    subtitle = S.screener.length ? `${S.screener.length} new ${S.screener.length === 1 ? "sender" : "senders"} want in. You decide who gets through.` : "";
    rows = S.screener.map(screenRow);
    if (!rows.length && !S.loading) rows = [empty("Nobody waiting.", "Mail from someone new waits here until you let them in.")];
  } else if (S.view === "drafts") {
    rows = S.drafts.map((d) =>
      h(
        "div",
        { class: "row", role: "listitem", onclick: () => openDraft(d.id) },
        h("div", { class: "from" }, d.to.length ? d.to.map(who).join(", ") : "(no recipient)"),
        h("div", { class: "when" }, d.attachment_count ? icon("clip") : null, when(d.updated_at)),
        h("div", { class: "subj" }, d.subject || "(no subject)"),
        h("div", { class: "snip" }, d.snippet),
      ),
    );
    if (!rows.length && !S.loading) rows = [empty("No drafts.", "What you write and don't send waits here.")];
    if (S.draftsCursor) rows.push(h("button", { class: "more", onclick: () => loadList(true) }, "Show more"));
  } else {
    const threads = S.threads;
    if (S.view === "inbox") {
      const fresh = threads.filter((t) => t.unread);
      const seen = threads.filter((t) => !t.unread);
      subtitle = S.loading ? "" : `${fresh.length} new · ${seen.length}${S.hasMore ? "+" : ""} seen`;
      if (fresh.length) rows.push(h("div", { class: "section" }, "New for you"), fresh.map(threadRow));
      if (seen.length) rows.push(h("div", { class: "section" }, "Previously seen"), seen.map(threadRow));
      if (!threads.length && !S.loading) rows.push(empty("All caught up.", "New mail from people you've let in lands here."));
      const piles = [
        c.reply_later ? h("button", { class: "pile", onclick: () => go("reply_later") }, icon("later"), `Reply Later · ${c.reply_later}`) : null,
        c.set_aside ? h("button", { class: "pile", onclick: () => go("set_aside") }, icon("aside"), `Set Aside · ${c.set_aside}`) : null,
      ].filter(Boolean);
      if (piles.length) rows.push(h("div", { class: "piles" }, piles));
    } else {
      rows = threads.map(threadRow);
      if (S.view === "search") {
        const parsed = parseSearch(S.query);
        subtitle = parsed.summary.length ? parsed.summary.join(" · ") : "Type to search: from: to: subject: has:attachment before: after: is:unread is:starred label: in:";
      }
      if (!threads.length && !S.loading && (S.view !== "search" || S.query.trim())) rows.push(empty(...EMPTY[S.view]));
    }
    if (S.hasMore && S.view !== "inbox") rows.push(h("button", { class: "more", onclick: () => loadList(true) }, "Show more"));
    if (S.hasMore && S.view === "inbox") rows.push(h("button", { class: "more", onclick: () => loadList(true) }, "Show older"));
  }
  const current = S.view === "label" ? S.labels.find((l) => l.id === S.label) : null;
  fill(
    els.head,
    h(
      "h1",
      null,
      current ? dot(current.color) : icon(/** @type {any} */ (v.icon)),
      viewTitle(),
      current ? h("button", { class: "tool edit-label", title: "Rename, recolour or delete this label", onclick: () => labelDialog(current) }, "Edit") : null,
    ),
    h("p", null, subtitle),
  );
  fill(els.rows, rows);
}

/** @param {Label} l */
const labelChip = (l) => h("span", { class: "tag label-tag" }, dot(l.color), l.name);

/** @type {Record<string, [string, string]>} */
const EMPTY = {
  starred: ["Nothing starred.", "Star a thread (*) to keep it here, wherever it is."],
  label: ["Nothing with this label.", "Put labels on a thread with t."],
  reply_later: ["Nothing to reply to.", "Mark a thread Reply Later (l) to answer it when you're ready."],
  set_aside: ["Nothing set aside.", "Set something aside (s) to keep it at hand."],
  snoozed: ["Nothing snoozed.", "Snooze a thread (b) and it comes back when you said."],
  sent: ["Nothing sent yet.", ""],
  archive: ["The archive is empty.", ""],
  search: ["Nothing found.", "Try fewer words, or from:, to:, has:attachment, before:, after:, is:starred, label:."],
};
/** @param {string} title @param {string} text */
const empty = (title, text) => h("div", { class: "empty" }, h("strong", null, title), text);

/** @param {any} s */
function screenRow(s) {
  return h(
    "div",
    { class: `screen-row${S.selected === s.email ? " sel" : ""}`, "data-id": s.email, onclick: () => selectSender(s.email) },
    h("div", { class: "who-line" }, h("strong", null, s.name || s.email), h("span", { class: "addr" }, s.name ? s.email : ""), h("span", { class: "addr" }, `· ${when(s.last_at)}`)),
    h("div", { class: "subj" }, s.last_subject, s.thread_count > 1 ? ` (+${s.thread_count - 1} more)` : ""),
    decideButtons(s.email),
  );
}

/** @param {string} email */
function decideButtons(email) {
  /** @param {string} label @param {string} cls @param {() => void} f @param {string} [title] */
  const b = (label, cls, f, title) =>
    h(
      "button",
      {
        class: `chip ${cls}`,
        title,
        onclick: (/** @type {Event} */ e) => {
          e.stopPropagation();
          f();
        },
      },
      label,
    );
  return h(
    "div",
    { class: "decide" },
    b("Yes", "yes", () => decide(email, "approved"), "Let them in (y)"),
    b("No", "no", () => decide(email, "blocked"), "Block them (n)"),
  );
}

// ---------- search ----------

let searchTimer = 0;
/** @param {boolean} [now] */
function searchTyped(now = false) {
  clearTimeout(searchTimer);
  searchTimer = window.setTimeout(
    () => {
      const q = els.search.value.trim();
      if (!q) {
        if (S.view === "search") go("inbox", { replace: true });
        return;
      }
      go("search", { q, replace: S.view === "search" });
    },
    now ? 0 : 250,
  );
}

const ATTACHMENT_KINDS = { attachment: "any", image: "images", images: "images", pdf: "pdfs", document: "documents", spreadsheet: "spreadsheets", presentation: "presentations", calendar: "calendar_invites", invite: "calendar_invites", media: "media", zip: "zip_files" };

/**
 * Gmail's search words, as the API's refinements: from: to: subject: has: before: after: older_than: newer_than:
 * is:unread is:starred label: in: "a phrase" -word, and the rest as words to find.
 * @param {string} q
 */
function parseSearch(q) {
  const params = new URLSearchParams();
  /** @type {string[]} */ const words = [];
  /** @type {string[]} */ const none = [];
  /** @type {string[]} */ const subject = [];
  /** @type {string[]} */ const summary = [];
  /** @param {string} s */
  const day = (s) => {
    const t = Date.parse(s.replace(/\//g, "-") + "T00:00:00");
    return Number.isFinite(t) ? t : null;
  };
  /** @param {string} s */
  const ago = (s) => {
    const m = s.match(/^(\d+)([dmy])$/);
    if (!m) return null;
    const n = Number(m[1]) * { d: 864e5, m: 30 * 864e5, y: 365 * 864e5 }[/** @type {"d"|"m"|"y"} */ (m[2])];
    return Date.now() - n;
  };
  for (const m of q.matchAll(/(-?)(?:(\w+):)?("[^"]*"?|\S+)/g)) {
    const [, neg, op, raw] = m;
    const value = raw.replace(/^"|"$/g, "");
    if (!value) continue;
    const key = op?.toLowerCase();
    const lv = value.toLowerCase();
    if (key === "from" || key === "to") {
      params.set(key, value);
      summary.push(`${key} ${value}`);
    } else if (key === "subject") {
      subject.push(value);
    } else if (key === "has" && lv in ATTACHMENT_KINDS) {
      params.set("attachment", ATTACHMENT_KINDS[/** @type {keyof typeof ATTACHMENT_KINDS} */ (lv)]);
      summary.push(`has ${value}`);
    } else if ((key === "before" || key === "after") && day(value) !== null) {
      params.set(key === "before" ? "date_before" : "date_since", String(day(value)));
      summary.push(`${key} ${value}`);
    } else if ((key === "older_than" || key === "newer_than") && ago(value) !== null) {
      params.set(key === "older_than" ? "date_before" : "date_since", String(ago(value)));
      summary.push(`${key.replace("_", " ")} ${value}`);
    } else if (key === "is" && lv === "unread") {
      params.set("unread", "1");
      summary.push("unread");
    } else if (key === "is" && lv === "starred") {
      params.set("starred", "1");
      summary.push("starred");
    } else if (key === "label") {
      params.set("label", value);
      summary.push(`label ${value}`);
    } else if (key === "in" && ["inbox", "archive", "sent"].includes(lv)) {
      params.set("in", lv);
      summary.push(`in ${lv}`);
    } else if (!op && raw.startsWith('"')) {
      params.set("exact", value);
      summary.push(`"${value}"`);
    } else if (neg && !op) {
      none.push(value);
    } else {
      words.push(op ? `${op}:${value}` : value);
    }
  }
  if (subject.length) {
    params.set("subject", subject.join(" "));
    summary.push(`subject ${subject.join(" ")}`);
  }
  if (none.length) {
    params.set("none", none.join(" "));
    summary.push(`without ${none.join(", ")}`);
  }
  if (words.length) {
    params.set("q", words.join(" "));
    summary.unshift(`“${words.join(" ")}”`);
  }
  return { params, summary };
}

// ---------- reading ----------

const REMOTE_RE = /(?:src|background|srcset|poster)\s*=\s*["']?\s*(?:https?:)?\/\/|url\(\s*["']?\s*(?:https?:)?\/\//i;
const PREVIEWABLE = /^(image\/(png|jpeg|gif|webp|avif|bmp)|application\/pdf|text\/plain|text\/csv)$/;

/** @typedef {{thread: Thread, messages: any[], state?: any, reply_notes?: string}} ThreadData */
/** Bounded LRU of fetched thread payloads, strictly in tab RAM. @type {Map<string, ThreadData>} */
const threadCache = new Map();
/** Bounded LRU of live mounted `.thread-pane` DOM subtrees so revisiting a thread reuses its sandboxed iframes. @type {Map<string, HTMLElement>} */
const threadPanes = new Map();

/** @param {string} id @returns {ThreadData|null} */
function cacheGet(id) {
  const hit = threadCache.get(id);
  if (!hit) return null;
  threadCache.delete(id);
  threadCache.set(id, hit);
  return hit;
}

/** @param {string} id @param {ThreadData} data */
function cacheSet(id, data) {
  threadCache.delete(id);
  threadCache.set(id, data);
  while (threadCache.size > THREAD_CACHE_MAX) {
    const oldest = threadCache.keys().next().value;
    if (!oldest || oldest === S.open?.thread.id) break;
    evictThread(oldest);
  }
}

/** @param {string} id @param {{persist?: boolean}} [opts] */
function evictThread(id, { persist = false } = {}) {
  const prev = threadCache.get(id);
  const mids = prev ? (prev.messages ?? []).map((m) => m.id).filter(Boolean) : [];
  threadCache.delete(id);
  const pane = threadPanes.get(id);
  if (pane) {
    pane.remove();
    threadPanes.delete(id);
  }
  if (persist) idbDeleteThreadAndBodies(id, mids);
}

function clearThreadCache() {
  threadCache.clear();
  for (const pane of threadPanes.values()) pane.remove();
  threadPanes.clear();
  S.images.clear();
  S.unfolded.clear();
}

/**
 * Checks whether a cached thread payload still matches a refreshed list summary, syncing mutable summary flags in place.
 * @param {string} id
 * @param {Thread} row
 * @returns {boolean} false when structural fields (messages/timestamps/folder) changed and the cache entry must be refetched.
 */
function syncCachedRow(id, row) {
  const cached = threadCache.get(id);
  if (!cached) return false;
  if (cached.thread.last_at !== row.last_at || cached.thread.message_count !== row.message_count || cached.thread.folder !== row.folder) {
    return false;
  }
  cached.thread.unread = row.unread;
  if (row.starred !== undefined) cached.thread.starred = row.starred;
  if (row.labels !== undefined) cached.thread.labels = row.labels;
  if (row.has_draft !== undefined) cached.thread.has_draft = row.has_draft;
  if (row.reply_later !== undefined || row.set_aside !== undefined || row.snoozed_until !== undefined) {
    cached.state = {
      ...(cached.state ?? {}),
      ...(row.reply_later !== undefined ? { reply_later: row.reply_later } : {}),
      ...(row.set_aside !== undefined ? { set_aside: row.set_aside } : {}),
      ...(row.snoozed_until !== undefined ? { snoozed_until: row.snoozed_until } : {}),
    };
  }
  return true;
}

/** @param {...any} kids */
function showPlaceholder(...kids) {
  for (const pane of threadPanes.values()) pane.hidden = true;
  if (!els.placeholder || !els.placeholder.isConnected) {
    els.placeholder = h("div", { class: "placeholder" });
    els.read.append(els.placeholder);
  }
  els.placeholder.hidden = false;
  fill(els.placeholder, ...kids);
}

/** @param {string} id @param {ThreadData} data @param {{markRead: boolean}} opts */
function finishOpenThread(id, data, { markRead }) {
  S.open = data;
  const url = new URL(location.href);
  if (url.searchParams.get("t") !== id) {
    url.searchParams.set("t", id);
    history.replaceState(null, "", url.pathname + url.search);
  }
  renderThread();
  if (markRead && data.thread.unread) {
    const listRow = S.threads.find((t) => t.id === id);
    if (listRow) listRow.unread = false;
    S.open.thread.unread = false;
    idbSaveThread(id, S.open);
    persistCurrentView();
    if (S.view === "inbox" && S.counts.inbox_unread > 0) {
      S.counts.inbox_unread--;
      renderSide();
    }
    renderList();
    api(`/api/threads/${id}/read`, { method: "POST", body: { unread: false } })
      .catch(() => {})
      .finally(() => loadCounts());
  }
}

/** @param {string} id @param {{force?: boolean}} [opts] */
async function openThread(id, { force = false } = {}) {
  const seq = ++S.threadSeq;
  const epoch = cacheEpoch;
  S.selected = id;
  markSelected();
  if (phone()) document.body.classList.add("reading");
  const row = S.threads.find((t) => t.id === id);
  let cached = !force ? cacheGet(id) : null;
  if (cached && row && !syncCachedRow(id, row)) {
    evictThread(id, { persist: true });
    cached = null;
  }
  if (cached) {
    finishOpenThread(id, cached, { markRead: true });
    return;
  }
  // Cold miss in tab RAM: check per-account IndexedDB for 0 ms stale-while-revalidate rendering.
  if (!force) {
    const idbEntry = await idbGet("threads", id);
    if (seq !== S.threadSeq || epoch !== cacheEpoch) return;
    if (idbEntry?.data) {
      const local = /** @type {ThreadData} */ (idbEntry.data);
      cacheSet(id, local);
      const curRow = S.threads.find((t) => t.id === id);
      const fresh = Boolean(curRow && syncCachedRow(id, curRow));
      idbTouchThread(idbEntry, epoch);
      finishOpenThread(id, local, { markRead: fresh });
      if (fresh) return;
      try {
        const live = /** @type {ThreadData} */ (await api(`/api/threads/${id}?state=1`));
        if (epoch !== cacheEpoch) return;
        cacheSet(id, live);
        idbSaveThread(id, live, epoch);
        if (seq !== S.threadSeq) return;
        finishOpenThread(id, live, { markRead: true });
      } catch (e) {
        if (e.status === 404) {
          evictThread(id, { persist: true });
          if (seq === S.threadSeq) showPlaceholder("This conversation is gone.");
        } else if (seq === S.threadSeq && e.status !== 401) {
          toast(e.message, { bad: true });
        }
      }
      return;
    }
  }
  if (S.open?.thread.id !== id) showPlaceholder("Loading…");
  try {
    const data = /** @type {ThreadData} */ (await api(`/api/threads/${id}?state=1`));
    if (epoch !== cacheEpoch) return;
    cacheSet(id, data);
    idbSaveThread(id, data, epoch);
    if (seq !== S.threadSeq) return;
    finishOpenThread(id, data, { markRead: true });
  } catch (e) {
    if (seq === S.threadSeq) showPlaceholder(e.status === 404 ? "This conversation is gone." : e.message);
  }
}

/** @param {boolean} [render] */
function closeThread(render = true) {
  S.open = null;
  S.threadSeq++;
  document.body.classList.remove("reading");
  const url = new URL(location.href);
  if (url.searchParams.has("t")) {
    url.searchParams.delete("t");
    history.replaceState(null, "", url.pathname + url.search);
  }
  if (render) renderRead();
}

function markSelected() {
  els.rows.querySelector(".sel")?.classList.remove("sel");
  if (S.selected) els.rows.querySelector(`[data-id="${CSS.escape(S.selected)}"]`)?.classList.add("sel");
}

function renderRead() {
  if (S.open) return renderThread();
  showPlaceholder(
    h("div", null, icon("logo"), h("div", null, "Nothing selected"), h("p", null, h("kbd", null, "j"), h("kbd", null, "k"), " to move, ", h("kbd", null, "?"), " for every key")),
  );
}

function renderThread() {
  if (!S.open) return;
  const { thread, messages, state } = S.open;
  const t = { ...thread, ...(S.threads.find((x) => x.id === thread.id) ?? {}), ...(state ?? {}) };
  const allowed = S.images.has(thread.id);
  const remote = !allowed && messages.some((m) => m.html && REMOTE_RE.test(m.html));
  /** @param {keyof typeof PATHS} ic @param {string} label @param {(e?: any) => void} f @param {string} key @param {boolean} [on] @param {boolean} [labelled] */
  const tool = (ic, label, f, key, on, labelled) =>
    h(
      "button",
      { class: `tool${on ? " on" : ""}`, onclick: f, title: `${label} (${key})`, "aria-label": label, "aria-pressed": on === undefined ? undefined : String(on) },
      icon(ic),
      labelled ? h("span", { class: "label" }, label) : null,
    );
  const inScreener = thread.folder === "screener";
  const bar = h(
    "div",
    { class: "bar" },
    h("button", { class: "tool back-btn", onclick: () => closeThread(), title: "Back (Esc)", "aria-label": "Back" }, icon("back")),
    inScreener
      ? h("div", { class: "grow" }, decideButtons(thread.from.email))
      : [
          thread.folder === "archive" ? tool("inbox", "Move to Inbox", () => act("inbox"), "i", undefined, true) : tool("archive", "Done", () => act("archive"), "e", undefined, true),
          tool("later", "Reply later", () => act("later"), "l", !!t.reply_later),
          tool("aside", "Set aside", () => act("aside"), "s", !!t.set_aside),
          tool("snooze", "Snooze", (/** @type {any} */ e) => snoozeMenu(e?.currentTarget), "b", !!(t.snoozed_until && t.snoozed_until > Date.now())),
          tool("unread", "Unread", () => act("unread"), "u"),
          tool("trash", "Delete", () => act("delete"), "#"),
          tool("star", t.starred ? "Unstar" : "Star", () => act("star"), "*", !!t.starred),
          tool("label", "Labels", (/** @type {any} */ e) => labelMenu(e?.currentTarget), "t"),
          h("span", { class: "grow" }),
          tool("reply", "Reply", () => reply(false), "r", undefined, true),
          tool("replyAll", "Reply all", () => reply(true), "a"),
          tool("forward", "Forward", () => forward(false), "f"),
        ],
  );
  const metaLine = h(
    "div",
    { class: "meta-line" },
    `${messages.length} ${messages.length === 1 ? "message" : "messages"}`,
    thread.to_address ? ` · to ${thread.to_address}` : "",
    inScreener ? h("span", { class: "tag warn" }, "waiting in the Screener") : null,
    t.snoozed_until && t.snoozed_until > Date.now() ? h("span", { class: "tag" }, `snoozed until ${fullFmt.format(t.snoozed_until)}`) : null,
    t.starred ? h("span", { class: "tag star-tag" }, icon("star"), "Starred") : null,
    (thread.labels ?? []).map(labelChip),
  );

  for (const [pid, other] of threadPanes) {
    if (pid !== thread.id) other.hidden = true;
  }
  if (els.placeholder) els.placeholder.hidden = true;

  let pane = threadPanes.get(thread.id);
  let wasHidden = false;
  if (!pane) {
    pane = h(
      "div",
      { class: "thread-pane", "data-thread-id": thread.id },
      bar,
      h("div", { class: "thread" }, h("h2", null, thread.subject), metaLine, h("div", { class: "notice-slot" }), h("div", { class: "msgs" })),
    );
    els.read.append(pane);
    threadPanes.set(thread.id, pane);
    while (threadPanes.size > THREAD_PANE_MAX) {
      const oldest = threadPanes.keys().next().value;
      if (!oldest || oldest === thread.id) break;
      threadPanes.get(oldest)?.remove();
      threadPanes.delete(oldest);
    }
  } else {
    threadPanes.delete(thread.id);
    threadPanes.set(thread.id, pane);
    wasHidden = Boolean(pane.hidden);
    pane.hidden = false;
    pane.querySelector(".bar")?.replaceWith(bar);
    const heading = pane.querySelector(".thread > h2");
    if (heading && heading.textContent !== thread.subject) heading.textContent = thread.subject;
    pane.querySelector(".thread > .meta-line")?.replaceWith(metaLine);
  }

  const noticeSlot = pane.querySelector(".notice-slot");
  if (noticeSlot) {
    if (remote && !noticeSlot.firstChild) {
      noticeSlot.append(
        h(
          "div",
          { class: "notice" },
          icon("image"),
          "Remote images are blocked to stop tracking.",
          h("button", { onclick: () => loadImages() }, "Load them (L)"),
        ),
      );
    } else if (!remote && noticeSlot.firstChild) {
      noticeSlot.replaceChildren();
    }
  }

  // Patch messages incrementally so star/label/unfold/revisit never destroys unchanged iframes.
  const msgsEl = pane.querySelector(".msgs");
  if (msgsEl) {
    /** @type {Map<string, HTMLElement>} */
    const existing = new Map();
    for (const child of Array.from(msgsEl.children)) {
      const mid = /** @type {HTMLElement} */ (child).dataset?.msgId;
      if (mid) existing.set(mid, /** @type {HTMLElement} */ (child));
    }
    const keep = new Set();
    let cursor = msgsEl.firstChild;
    for (let i = 0; i < messages.length; i++) {
      const m = messages[i];
      keep.add(m.id);
      const unfolded = i === messages.length - 1 || S.unfolded.has(m.id);
      const wantUnfolded = unfolded ? "1" : "0";
      const wantImages = allowed ? "1" : "0";
      let node = existing.get(m.id);
      if (node && node.dataset?.unfolded === wantUnfolded) {
        if (unfolded && node.dataset?.images !== wantImages) {
          const frame = /** @type {HTMLIFrameElement|null} */ (node.querySelector("iframe.body-frame"));
          if (frame) frame.src = `/api/messages/${m.id}/body${allowed ? "?images=1" : ""}`;
          node.dataset.images = wantImages;
        }
      } else {
        const next = messageView(m, unfolded, allowed);
        if (node) node.replaceWith(next);
        else msgsEl.insertBefore(next, cursor);
        node = next;
      }
      cursor = node.nextSibling;
    }
    for (const [mid, node] of existing) {
      if (!keep.has(mid)) node.remove();
    }
  }

  if (wasHidden) {
    for (const frame of pane.querySelectorAll("iframe.body-frame")) {
      fitFrame(/** @type {HTMLIFrameElement} */ (frame));
    }
  }
}

/** @param {any} m @param {boolean} unfolded @param {boolean} images */
function messageView(m, unfolded, images) {
  const toLine = [m.to.length ? `to ${m.to.map(who).join(", ")}` : "", m.cc.length ? `cc ${m.cc.map(who).join(", ")}` : ""].filter(Boolean).join(" · ");
  const warn = m.auth && m.auth.verified === false ? h("div", { class: "warn-line" }, "Careful: this sender's domain didn't vouch for this message (it may be forged).") : null;
  if (!unfolded) {
    return h(
      "article",
      { class: "msg folded", "data-msg-id": m.id, "data-unfolded": "0", "data-images": "0" },
      h(
        "div",
        {
          class: "msg-head",
          onclick: () => {
            S.unfolded.add(m.id);
            renderThread();
          },
        },
        h("div", { class: "name" }, who(m.from)),
        h("div", { class: "date" }, when(m.date)),
        h("div", { class: "snip" }, (m.text ?? "").replace(/\s+/g, " ").slice(0, 200)),
      ),
    );
  }
  const frame = h("iframe", {
    class: "body-frame",
    title: `Message from ${who(m.from)}`,
    // Same origin so the window can fit the frame to its height; no scripts ever run inside.
    sandbox: "allow-same-origin allow-popups allow-popups-to-escape-sandbox",
    referrerpolicy: "no-referrer",
    src: `/api/messages/${m.id}/body${images ? "?images=1" : ""}`,
  });
  frame.addEventListener("load", () => {
    fitFrame(frame);
    try {
      const root = frame.contentDocument?.documentElement;
      if (root && typeof ResizeObserver !== "undefined") {
        const ro = new ResizeObserver(() => {
          if (!frame.isConnected) return ro.disconnect();
          fitFrame(frame);
        });
        ro.observe(root);
      }
    } catch {
      // Cross-origin frame: nothing to observe.
    }
  });
  const files = m.attachments.filter((/** @type {any} */ a) => !a.inline);
  return h(
    "article",
    { class: "msg", "data-msg-id": m.id, "data-unfolded": "1", "data-images": images ? "1" : "0" },
    h(
      "div",
      { class: "msg-head" },
      h("div", null, h("span", { class: "name" }, who(m.from)), " ", h("span", { class: "addr" }, m.from.name ? `<${m.from.email}>` : "")),
      h("div", { class: "date", title: fullFmt.format(m.date) }, fullFmt.format(m.date)),
      toLine ? h("div", { class: "to" }, toLine) : null,
      warn,
    ),
    frame,
    files.length ? h("div", { class: "atts" }, files.map(attachmentChip)) : null,
  );
}

/** @param {HTMLIFrameElement} frame */
function fitFrame(frame) {
  try {
    const doc = frame.contentDocument;
    if (!doc?.documentElement) return;
    // Measured at no height, the page's own height is its content's, not the frame's.
    frame.style.height = "0px";
    frame.style.height = `${Math.max(doc.documentElement.scrollHeight, 48)}px`;
  } catch {
    // A frame that isn't ours to measure keeps its size.
  }
}

/** @param {any} a */
function attachmentChip(a) {
  const previewable = PREVIEWABLE.test(a.mime_type);
  return h(
    "div",
    { class: "att" },
    a.mime_type.startsWith("image/") && previewable
      ? h("img", { class: "thumb", src: `/api/attachments/${a.id}/preview`, alt: "", width: 36, height: 36, loading: "lazy", decoding: "async" })
      : icon("clip"),
    h("span", { class: "fname", title: a.filename }, a.filename),
    h("span", { class: "size" }, size(a.size)),
    previewable ? h("button", { onclick: () => preview(a), title: "Preview" }, "View") : null,
    h("a", { href: `/api/attachments/${a.id}`, download: a.filename, title: "Download" }, "Download"),
  );
}

/** @param {any} a */
async function preview(a) {
  const src = `/api/attachments/${a.id}/preview`;
  if (a.mime_type === "application/pdf") {
    window.open(src, "_blank", "noopener");
    return;
  }
  /** @type {any[]} */
  let content;
  if (a.mime_type.startsWith("image/")) content = [h("img", { src, alt: a.filename, decoding: "async" })];
  else {
    const res = await fetch(src, { credentials: "same-origin", headers: { "x-cloudmail": "web" } });
    if (!res.ok) content = [h("pre", null, "Couldn't open it.")];
    else {
      const text = await res.text();
      if (text.length > PREVIEW_MAX_CHARS) {
        const pre = h("pre", null, text.slice(0, PREVIEW_MAX_CHARS));
        const notice = h(
          "div",
          { class: "notice" },
          `Showing the first ${PREVIEW_MAX_CHARS.toLocaleString()} of ${text.length.toLocaleString()} characters. Download the file for all of it.`,
          h(
            "button",
            {
              onclick: () => {
                pre.textContent = text;
                notice.remove();
              },
            },
            "Show all",
          ),
        );
        content = [notice, pre];
      } else {
        content = [h("pre", null, text)];
      }
    }
  }
  const close = () => scrim.remove();
  const scrim = h(
    "div",
    { class: "scrim viewer", onclick: (/** @type {Event} */ e) => e.target === scrim && close() },
    h(
      "div",
      { class: "dialog", role: "dialog", "aria-label": a.filename },
      h(
        "div",
        { class: "viewer-head" },
        h("strong", { class: "grow" }, a.filename),
        h("a", { href: `/api/attachments/${a.id}`, download: a.filename }, "Download"),
        h("button", { class: "tool", onclick: close, title: "Close (Esc)", "aria-label": "Close" }, icon("x")),
      ),
      content,
    ),
  );
  document.body.append(scrim);
}

function loadImages() {
  if (!S.open) return;
  S.images.add(S.open.thread.id);
  renderThread();
}

// ---------- acting on mail ----------

/** @param {string} id */
function dropFromList(id) {
  const i = S.threads.findIndex((t) => t.id === id);
  if (i < 0) return;
  S.threads.splice(i, 1);
  persistCurrentView();
  const next = S.threads[Math.min(i, S.threads.length - 1)];
  renderList();
  if (S.open?.thread.id === id) {
    if (next && !phone()) openThread(next.id);
    else closeThread();
  }
}

/** @param {string} label @param {() => Promise<void>} undo */
function undoable(label, undo) {
  S.undo = undo;
  toast(label, {
    action: "Undo",
    onAction: async () => {
      S.undo = null;
      await undo();
    },
  });
}

/** @param {"archive"|"inbox"|"later"|"aside"|"unread"|"delete"|"star"} kind */
async function act(kind) {
  const open = S.open;
  if (!open) return;
  const id = open.thread.id;
  const t = { ...open.thread, ...(S.threads.find((x) => x.id === id) ?? {}), ...(open.state ?? {}) };
  try {
    if (kind === "archive" || kind === "inbox") {
      if (open.thread.folder === "screener") return toast("Decide on the sender first: y lets them in, n blocks them.");
      const folder = kind === "archive" ? "archive" : "inbox";
      await api(`/api/threads/${id}/move`, { method: "POST", body: { folder } });
      open.thread.folder = folder;
      idbSaveThread(id, open);
      if (kind === "archive" && ["inbox", "reply_later", "set_aside"].includes(S.view)) dropFromList(id);
      else renderThread();
      if (kind === "archive") {
        undoable("Marked done.", async () => {
          await api(`/api/threads/${id}/move`, { method: "POST", body: { folder: "inbox" } });
          evictThread(id, { persist: true });
          refresh();
        });
      } else toast("Back in the Inbox.");
    } else if (kind === "later" || kind === "aside") {
      const field = kind === "later" ? "reply_later" : "set_aside";
      const on = !t[field];
      await api(`/api/threads/${id}/${kind}`, { method: "POST", body: { on } });
      open.state = { ...(open.state ?? {}), [field]: on };
      idbSaveThread(id, open);
      const row = S.threads.find((x) => x.id === id);
      if (row) row[field] = on;
      const leaves = (on && S.view === "inbox") || (!on && S.view === field);
      if (leaves) dropFromList(id);
      else {
        persistCurrentView();
        renderThread();
      }
      toast(on ? (kind === "later" ? "Moved to Reply Later." : "Set aside.") : kind === "later" ? "Removed from Reply Later." : "No longer set aside.");
    } else if (kind === "star") {
      const starred = !t.starred;
      await api(`/api/threads/${id}/star`, { method: "POST", body: { starred } });
      open.thread.starred = starred;
      idbSaveThread(id, open);
      const row = S.threads.find((x) => x.id === id);
      if (row) row.starred = starred;
      if (!starred && S.view === "starred") dropFromList(id);
      else {
        persistCurrentView();
        renderList();
        renderThread();
      }
      toast(starred ? "Starred." : "Star taken off.");
    } else if (kind === "unread") {
      const unread = !t.unread;
      await api(`/api/threads/${id}/read`, { method: "POST", body: { unread } });
      const row = S.threads.find((x) => x.id === id);
      if (row) row.unread = unread;
      open.thread.unread = unread;
      idbSaveThread(id, open);
      persistCurrentView();
      if (unread) closeThread();
      renderList();
    } else if (kind === "delete") {
      if (!confirm(`Delete “${open.thread.subject}” for good? This can't be undone.`)) return;
      await api(`/api/threads/${id}`, { method: "DELETE" });
      evictThread(id, { persist: true });
      dropFromList(id);
      if (S.open?.thread.id === id) closeThread();
      toast("Deleted.");
    }
    loadCounts();
  } catch (e) {
    toast(e.message, { bad: true });
  }
}

/**
 * @param {string} email
 * @param {"approved"|"blocked"} status
 */
async function decide(email, status) {
  try {
    await api(`/api/senders/${encodeURIComponent(email)}`, { method: "POST", body: { status } });
    const low = email.toLowerCase();
    for (const [cid, cached] of [...threadCache.entries()]) {
      if (cached.thread.from.email.toLowerCase() === low) evictThread(cid, { persist: true });
    }
    idbDeleteSenderThreads(low);
    const i = S.screener.findIndex((s) => s.email === email);
    if (i >= 0) S.screener.splice(i, 1);
    if (S.view === "screener") persistCurrentView();
    toast(status === "blocked" ? `Blocked ${email}.` : `${email} is in.`);
    if (S.view === "screener") {
      const next = S.screener[Math.min(Math.max(i, 0), S.screener.length - 1)];
      renderList();
      if (next && !phone()) selectSender(next.email);
      else closeThread();
    } else if (S.open?.thread.from.email === email) openThread(S.open.thread.id, { force: true });
    loadCounts();
  } catch (e) {
    toast(e.message, { bad: true });
  }
}

/** @param {string} email */
async function selectSender(email) {
  S.selected = email;
  markSelected();
  const sender = S.screener.find((s) => s.email === email);
  if (sender?.last_thread_id) {
    openThread(sender.last_thread_id);
    return;
  }
  try {
    const got = /** @type {Thread[]} */ ((await api(`/api/threads?from=${encodeURIComponent(email)}&limit=50`)).threads);
    if (S.selected !== email) return;
    const theirs = got.find((t) => t.folder === "screener" && t.from.email.toLowerCase() === email.toLowerCase());
    if (theirs) openThread(theirs.id);
  } catch (e) {
    toast(e.message, { bad: true });
  }
}

/** @param {HTMLElement|null} anchor */
function snoozeMenu(anchor) {
  if (!S.open) return;
  const id = S.open.thread.id;
  const at = (/** @type {number} */ days, /** @type {number} */ hour) => {
    const d = new Date();
    d.setDate(d.getDate() + days);
    d.setHours(hour, 0, 0, 0);
    return d.getTime();
  };
  const now = new Date();
  const laterToday = new Date(now.getTime() + 3 * 3600e3);
  laterToday.setMinutes(0, 0, 0);
  const toSaturday = (6 - now.getDay() + 7) % 7 || 7;
  // A week away, not tomorrow: on a Sunday, the Monday after next.
  const toMonday = ((8 - now.getDay()) % 7 || 7) + (now.getDay() === 0 ? 7 : 0);
  const choices = [
    laterToday.getDate() === now.getDate() ? { label: "Later today", at: laterToday.getTime() } : null,
    { label: "Tomorrow", at: at(1, 8) },
    now.getDay() >= 1 && now.getDay() <= 4 ? { label: "This weekend", at: at(toSaturday, 9) } : null,
    { label: "Next week", at: at(toMonday, 8) },
  ].filter((c) => c !== null);
  /** @param {number} until */
  const snooze = async (until) => {
    try {
      await api(`/api/threads/${id}/snooze`, { method: "POST", body: { until } });
      if (S.open?.thread.id === id) {
        S.open.state = { ...(S.open.state ?? {}), snoozed_until: until };
        idbSaveThread(id, S.open);
      }
      if (S.view !== "snoozed") dropFromList(id);
      else renderThread();
      undoable(`Snoozed until ${fullFmt.format(until)}.`, async () => {
        await api(`/api/threads/${id}/snooze`, { method: "POST", body: { until: null } });
        evictThread(id, { persist: true });
        refresh();
      });
      loadCounts();
    } catch (e) {
      toast(e.message, { bad: true });
    }
  };
  const snoozed = S.open.state?.snoozed_until && S.open.state.snoozed_until > Date.now();
  const picker = h("input", {
    type: "datetime-local",
    "aria-label": "Pick a date and time",
    onchange: (/** @type {any} */ e) => {
      const t = new Date(e.target.value).getTime();
      if (t > Date.now()) {
        closeMenus();
        snooze(t);
      }
    },
  });
  menu(
    anchor,
    "Snooze until",
    [
      ...choices.map((c) => ({ label: c.label, hint: new Date(c.at).toDateString() === now.toDateString() ? timeFmt.format(c.at) : `${dayFmt.format(c.at)} ${dateFmt.format(c.at)}, ${timeFmt.format(c.at)}`, run: () => snooze(c.at) })),
      snoozed
        ? {
            label: "Unsnooze",
            hint: "",
            run: async () => {
              await api(`/api/threads/${id}/snooze`, { method: "POST", body: { until: null } }).catch((e) => toast(e.message, { bad: true }));
              evictThread(id, { persist: true });
              refresh();
              if (S.open) openThread(S.open.thread.id, { force: true });
            },
          }
        : null,
    ].filter((x) => x !== null),
    picker,
  );
}

// ---------- labels ----------

/** The open thread's labels, ticked on and off; a new one is made from what is typed. @param {HTMLElement|null} anchor */
function labelMenu(anchor) {
  if (!S.open) return;
  const id = S.open.thread.id;
  /** @param {{add?: string[], remove?: string[]}} change */
  const set = async (change) => {
    try {
      const r = await api(`/api/threads/${id}/labels`, { method: "POST", body: { add: change.add ?? [], remove: change.remove ?? [] } });
      if (S.open?.thread.id === id) {
        S.open.thread.labels = r.labels;
        idbSaveThread(id, S.open);
      }
      const row = S.threads.find((x) => x.id === id);
      if (row) row.labels = r.labels;
      if (S.view === "label" && !r.labels.some((/** @type {Label} */ l) => l.id === S.label)) dropFromList(id);
      else {
        persistCurrentView();
        renderList();
        renderThread();
      }
      loadCounts();
    } catch (e) {
      toast(e.message, { bad: true });
    }
  };
  const on = new Set((S.open.thread.labels ?? []).map((/** @type {Label} */ l) => l.id));
  const input = h("input", {
    type: "text",
    placeholder: "New label…",
    "aria-label": "New label",
    onkeydown: async (/** @type {KeyboardEvent} */ e) => {
      if (e.key !== "Enter") return;
      e.preventDefault();
      const name = input.value.trim();
      if (!name) return;
      closeMenus();
      try {
        const made = S.labels.find((l) => l.name.toLowerCase() === name.toLowerCase()) ?? (await api("/api/labels", { method: "POST", body: { name } })).label;
        await set({ add: [made.id] });
        toast(`Labelled ${made.name}.`);
      } catch (err) {
        toast(err.message, { bad: true });
      }
    },
  });
  menu(
    anchor,
    "Labels",
    S.labels.map((l) => ({
      label: `${on.has(l.id) ? "✓ " : "\u2003"}${l.name}`,
      hint: "",
      color: l.color,
      run: () => set(on.has(l.id) ? { remove: [l.id] } : { add: [l.id] }),
    })),
    h("div", { class: "menu-new" }, input),
  );
  if (!S.labels.length) input.focus();
}

const SWATCHES = ["#d93f0b", "#0e8a16", "#1d76db", "#b60205", "#5319e7", "#fbca04", "#006b75", "#e99695"];

/** Makes a label, or renames, recolours or deletes one. @param {Label|null} label */
function labelDialog(label) {
  closeMenus();
  let color = label?.color ?? SWATCHES[S.labels.length % SWATCHES.length];
  const name = h("input", { type: "text", value: label?.name ?? "", "aria-label": "Name", placeholder: "Name" });
  const swatches = h("div", { class: "swatches" });
  const paint = () =>
    fill(
      swatches,
      SWATCHES.map((c) =>
        painted(
          h("button", {
            class: `swatch${c === color ? " on" : ""}`,
            title: c,
            "aria-label": c,
            "aria-pressed": String(c === color),
            onclick: () => ((color = c), paint()),
          }),
          c,
        ),
      ),
    );
  paint();
  const close = () => scrim.remove();
  const save = async () => {
    const n = name.value.trim();
    if (!n) return name.focus();
    try {
      if (label) await api(`/api/labels/${encodeURIComponent(label.id)}`, { method: "PATCH", body: { name: n, color } });
      else await api("/api/labels", { method: "POST", body: { name: n, color } });
      clearThreadCache();
      await idbClearStores(["threads", "views"]);
      close();
      await loadCounts();
      refresh();
    } catch (e) {
      toast(e.message, { bad: true });
    }
  };
  const remove = async () => {
    if (!label || !confirm(`Delete the label “${label.name}”? Its threads stay where they are.`)) return;
    try {
      await api(`/api/labels/${encodeURIComponent(label.id)}`, { method: "DELETE" });
      clearThreadCache();
      await idbClearStores(["threads", "views"]);
      close();
      if (S.view === "label" && S.label === label.id) go("inbox");
      await loadCounts();
      refresh();
      toast(`Deleted ${label.name}.`);
    } catch (e) {
      toast(e.message, { bad: true });
    }
  };
  const scrim = h(
    "div",
    { class: "scrim", onclick: (/** @type {Event} */ e) => e.target === scrim && close() },
    h(
      "div",
      {
        class: "dialog label-dialog",
        role: "dialog",
        "aria-label": label ? "Edit label" : "New label",
        onkeydown: (/** @type {KeyboardEvent} */ e) => {
          if (e.key === "Enter") save();
          else if (e.key === "Escape") close();
        },
      },
      h("h3", null, label ? "Edit label" : "New label"),
      name,
      swatches,
      h(
        "div",
        { class: "dialog-foot" },
        label ? h("button", { class: "tool danger", onclick: remove }, icon("trash"), h("span", { class: "label" }, "Delete")) : null,
        h("span", { class: "grow" }),
        h("button", { class: "tool", onclick: close }, "Cancel"),
        h("button", { class: "send", onclick: save }, label ? "Save" : "Create"),
      ),
    ),
  );
  document.body.append(scrim);
  name.focus();
}

// ---------- menus, dialogs, toasts ----------

function closeMenus() {
  for (const m of document.querySelectorAll(".menu, .scrim")) m.remove();
}

/**
 * @param {HTMLElement|null} anchor
 * @param {string} title
 * @param {{label: string, hint: string, run: () => void, color?: string}[]} items
 * @param {any} [extra]
 */
function menu(anchor, title, items, extra) {
  closeMenus();
  const el = h(
    "div",
    { class: "menu", role: "menu", "aria-label": title },
    items.map((it) =>
      h(
        "button",
        {
          role: "menuitem",
          class: it.color ? "with-dot" : undefined,
          onclick: () => {
            closeMenus();
            it.run();
          },
        },
        it.color ? dot(it.color) : null,
        it.color ? h("span", { class: "grow" }, it.label) : it.label,
        h("span", { class: "when" }, it.hint),
      ),
    ),
    extra,
  );
  document.body.append(el);
  const r = anchor?.getBoundingClientRect() ?? { left: innerWidth / 2 - 120, bottom: innerHeight / 3, right: 0 };
  el.style.left = `${Math.max(8, Math.min(r.left, innerWidth - el.offsetWidth - 8))}px`;
  el.style.top = `${Math.min(r.bottom + 4, innerHeight - el.offsetHeight - 8)}px`;
  el.querySelector("button")?.focus();
  const dismiss = (/** @type {MouseEvent} */ e) => {
    if (!el.isConnected || !el.contains(/** @type {Node} */ (e.target))) {
      el.remove();
      document.removeEventListener("click", dismiss);
    }
  };
  setTimeout(() => document.addEventListener("click", dismiss), 0);
}

/**
 * @param {string} text
 * @param {{action?: string, onAction?: () => void, bad?: boolean, ms?: number}} [opts]
 */
function toast(text, opts = {}) {
  const el = h(
    "div",
    { class: `toast${opts.bad ? " bad" : ""}` },
    h("span", null, text),
    opts.action
      ? h(
          "button",
          {
            onclick: () => {
              el.remove();
              opts.onAction?.();
            },
          },
          opts.action,
        )
      : null,
  );
  els.toasts.append(el);
  while (els.toasts.children.length > 3) els.toasts.firstChild.remove();
  setTimeout(() => el.remove(), opts.ms ?? (opts.action ? 8000 : 4000));
  return el;
}

const KEYS = [
  ["Reading", [["j / k", "Next / previous"], ["Enter / o", "Open"], ["e", "Done (archive)"], ["i", "Move to Inbox"], ["#", "Delete"], ["u", "Toggle unread"], ["r", "Reply"], ["a", "Reply all"], ["c", "Compose"], ["y / n", "Screener: let in / block"], ["L", "Load remote images"], ["R", "Refresh"]]],
  ["HEY and Gmail", [["l", "Reply Later"], ["s", "Set Aside"], ["b", "Snooze"], ["*", "Star"], ["t", "Labels"], ["f", "Forward"], ["F", "Forward the whole thread"], ["z", "Undo"]]],
  ["Boxes and search", [["1 2 3 4 5 6", "Screener · Inbox · Archive · Sent · Drafts · Starred"], ["/", "Search"], ["Esc", "Clear search, close"]]],
  ["Writing", [["Ctrl+Enter", "Send (you have 10 s to undo)"], ["Esc", "Close the draft (it's kept in Drafts)"]]],
];
function showKeys() {
  closeMenus();
  const scrim = h(
    "div",
    { class: "scrim", onclick: (/** @type {Event} */ e) => e.target === scrim && scrim.remove() },
    h(
      "div",
      { class: "dialog", role: "dialog", "aria-label": "Keyboard shortcuts" },
      h("h3", null, "Keyboard shortcuts"),
      h(
        "div",
        { class: "keys" },
        KEYS.map(([group, rows]) => [h("h4", null, group), /** @type {string[][]} */ (rows).map(([k, d]) => h("div", null, h("kbd", null, k), d))]),
      ),
    ),
  );
  document.body.append(scrim);
}

let signedOutShown = false;
/** Ends this browser's session (the Worker forgets it), then shows the sign-in page. */
async function signOut() {
  if (C) {
    // What is being written is kept first, while the session still lets it be.
    try {
      if (C.dirty) await save(C);
    } catch (e) {
      toast(`The draft couldn't be saved: ${e.message}`, { bad: true });
      return;
    }
    closeCompose();
  }
  try {
    await fetch("/auth/logout", { method: "POST", credentials: "same-origin", headers: { "x-cloudmail": "web" } });
  } catch {
    toast("Cloudmail can't be reached. Are you online?", { bad: true });
    return;
  }
  await clearAllCaches();
  closeThread(false);
  location.assign("/");
}

function signedOut() {
  if (signedOutShown) return;
  signedOutShown = true;
  clearAllCaches();
  closeThread();
  document.body.append(h("div", { class: "banner" }, "Your sign-in has expired. ", h("button", { onclick: () => location.reload() }, "Sign in again")));
}

// ---------- writing ----------

/**
 * The open draft. Everything typed is kept in the Worker as a draft (a second or two later), so closing the window
 * loses nothing; sending is the draft's.
 * A forward's draft is made by the Worker as it opens; closed untouched, it is taken back.
 * @type {null | {id: string|null, from: string, to: string, cc: string, bcc: string, subject: string, text: string, reply_to_message_id: string|null, files: any[], pending: any[], dirty: boolean, saving: Promise<void>|null, el: any, status: any, filesEl: any, timer: number, showCc: boolean, forward: boolean, edited: boolean}}
 */
let C = null;

/** @param {any} init */
function openCompose(init) {
  if (C) closeCompose();
  const fallback = S.identities[0] ? addr(S.identities[0]) : "";
  /** @param {any} v */
  const list = (v) => (Array.isArray(v) ? v.map((/** @type {any} */ a) => (typeof a === "string" ? a : addr(a))).join(", ") : (v ?? ""));
  const c = {
    id: init.id ?? null,
    from: init.from || fallback,
    to: list(init.to),
    cc: list(init.cc),
    bcc: list(init.bcc),
    subject: init.subject ?? "",
    text: init.text ?? "",
    reply_to_message_id: init.reply_to_message_id ?? null,
    files: init.attachments ?? [],
    pending: [],
    dirty: !init.id && !!(init.to || init.subject || init.text),
    saving: null,
    el: null,
    status: h("span", { class: "status" }, init.id ? "Draft" : ""),
    filesEl: h("div", { class: "files" }),
    timer: 0,
    showCc: !!(list(init.cc) || list(init.bcc)),
    forward: !!init.forward,
    edited: false,
  };
  C = c;
  /** @param {"to"|"cc"|"bcc"|"subject"} name @param {string} label */
  const field = (name, label) =>
    h(
      "div",
      { class: "field" },
      h("label", { for: `c-${name}` }, label),
      h("input", {
        id: `c-${name}`,
        value: c[name],
        autocomplete: name === "subject" ? "off" : "email",
        oninput: (/** @type {any} */ e) => {
          c[name] = e.target.value;
          changed();
        },
      }),
      name === "to" ? h("button", { class: "link", onclick: () => ((c.showCc = !c.showCc), (ccRows.hidden = !c.showCc)) }, "Cc Bcc") : null,
    );
  const ccRows = h("div", { hidden: !c.showCc }, field("cc", "Cc"), field("bcc", "Bcc"));
  const fromField = h(
    "div",
    { class: "field" },
    h("label", { for: "c-from" }, "From"),
    h(
      "select",
      {
        id: "c-from",
        onchange: (/** @type {any} */ e) => {
          c.from = e.target.value;
          changed();
        },
      },
      S.identities.map((i) => h("option", { value: addr(i), selected: addr(i) === c.from || i.email === c.from || c.from.includes(`<${i.email}>`) }, addr(i))),
    ),
  );
  const text = h("textarea", {
    "aria-label": "Message",
    placeholder: "Write…",
    oninput: (/** @type {any} */ e) => {
      c.text = e.target.value;
      changed();
    },
  });
  text.value = c.text;
  const picker = h("input", { type: "file", multiple: true, hidden: true, onchange: (/** @type {any} */ e) => addFiles(e.target.files) });
  c.el = h(
    "section",
    {
      class: "compose",
      role: "dialog",
      "aria-label": "Compose",
      ondragover: (/** @type {DragEvent} */ e) => {
        e.preventDefault();
        c.el.classList.add("drop");
      },
      ondragleave: () => c.el.classList.remove("drop"),
      ondrop: (/** @type {DragEvent} */ e) => {
        e.preventDefault();
        c.el.classList.remove("drop");
        if (e.dataTransfer?.files.length) addFiles(e.dataTransfer.files);
      },
      onkeydown: (/** @type {KeyboardEvent} */ e) => {
        if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
          e.preventDefault();
          send();
        } else if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          closeCompose();
        }
      },
    },
    h(
      "div",
      { class: "compose-head" },
      init.forward ? "Forward" : c.reply_to_message_id ? "Reply" : "New message",
      c.status,
      h("button", { class: "tool", onclick: () => closeCompose(), title: "Close, keeping the draft (Esc)", "aria-label": "Close" }, icon("x")),
    ),
    S.identities.length > 1 ? fromField : null,
    field("to", "To"),
    ccRows,
    field("subject", "Subject"),
    text,
    c.filesEl,
    h(
      "div",
      { class: "compose-foot" },
      h("button", { class: "send", onclick: () => send(), title: "Send (Ctrl+Enter)" }, icon("sent"), "Send"),
      h("button", { class: "tool", onclick: () => picker.click(), title: "Attach files" }, icon("clip"), h("span", { class: "label" }, "Attach")),
      picker,
      h("button", { class: "tool", onclick: () => discard(), title: "Discard this draft" }, icon("trash"), h("span", { class: "label" }, "Discard")),
      h("span", { class: "hint" }, "Ctrl+Enter sends"),
    ),
  );
  document.body.append(c.el);
  renderFiles();
  (c.reply_to_message_id ? text : c.el.querySelector("#c-to"))?.focus();
  if (c.reply_to_message_id || init.forward) text.setSelectionRange(0, 0);
  if (c.dirty) changed();

  function changed() {
    c.dirty = true;
    c.status.textContent = "";
    clearTimeout(c.timer);
    c.timer = window.setTimeout(() => save(c).catch(() => {}), 1500);
  }
}

function renderFiles() {
  if (!C) return;
  const c = C;
  fill(
    c.filesEl,
    [...c.files, ...c.pending].map((f) =>
      h(
        "div",
        { class: "att" },
        icon("clip"),
        h("span", { class: "fname" }, f.filename),
        h("span", { class: "size" }, size(f.size)),
        h(
          "button",
          {
            title: "Remove",
            "aria-label": "Remove",
            onclick: () => {
              c.files = c.files.filter((x) => x !== f);
              c.pending = c.pending.filter((x) => x !== f);
              c.dirty = true;
              renderFiles();
              save(c).catch(() => {});
            },
          },
          icon("x"),
        ),
      ),
    ),
  );
}

/** @param {FileList} list */
async function addFiles(list) {
  if (!C) return;
  const c = C;
  for (const file of [...list]) {
    const b64 = await new Promise((resolve, reject) => {
      const r = new FileReader();
      r.onload = () => resolve(String(r.result).replace(/^data:[^,]*,/, ""));
      r.onerror = () => reject(r.error);
      r.readAsDataURL(file);
    });
    c.pending.push({ filename: file.name, mime_type: file.type || "application/octet-stream", size: file.size, content: b64 });
  }
  const total = [...c.files, ...c.pending].reduce((n, f) => n + f.size, 0);
  if (total > 3.5 * 1024 * 1024) toast(`Attachments total ${size(total)}: a message can carry about 3.6 MB.`, { bad: true });
  c.dirty = true;
  renderFiles();
  save(c).catch(() => {});
}

/** @param {any} c */
async function save(c) {
  while (c.saving) await c.saving.catch(() => {});
  if (!c.dirty) return;
  c.dirty = false;
  c.edited = true;
  const pending = [...c.pending];
  const body = {
    from: c.from,
    to: c.to.trim() ? [c.to] : [],
    cc: c.cc.trim() ? [c.cc] : [],
    bcc: c.bcc.trim() ? [c.bcc] : [],
    subject: c.subject,
    text: c.text,
    ...(pending.length ? { attachments: pending.map(({ filename, mime_type, content }) => ({ filename, mime_type, content })) } : {}),
  };
  c.status.textContent = "Saving…";
  c.saving = (async () => {
    try {
      const r = c.id
        ? await api(`/api/drafts/${c.id}`, { method: "PATCH", body: { ...body, keep_attachments: c.files.map((/** @type {any} */ f) => f.id) } })
        : await api("/api/drafts", { method: "POST", body: { ...body, reply_to_message_id: c.reply_to_message_id ?? undefined } });
      c.id = r.draft.id;
      c.files = r.draft.attachments;
      c.pending = c.pending.filter((/** @type {any} */ p) => !pending.includes(p));
      c.status.textContent = "Saved";
      if (C === c) renderFiles();
    } catch (e) {
      c.dirty = true;
      c.status.textContent = `Not saved: ${e.message}`;
      throw e;
    } finally {
      c.saving = null;
    }
  })();
  return c.saving;
}

function closeCompose() {
  if (!C) return;
  const c = C;
  C = null;
  clearTimeout(c.timer);
  c.el.remove();
  const something = c.to || c.subject || c.text.trim() || c.files.length || c.pending.length;
  if (c.dirty && something) {
    save(c)
      .then(() => {
        toast("Kept in Drafts.");
        loadCounts();
        // A reply kept marks its conversation in the list.
        if (S.view === "drafts" || c.reply_to_message_id) loadList();
      })
      .catch((e) => toast(`The draft couldn't be saved: ${e.message}`, { bad: true }));
  } else if (c.forward && !c.edited && c.id) {
    // Opened and closed without a change: nobody meant to keep it.
    api(`/api/drafts/${c.id}`, { method: "DELETE" })
      .catch(() => {})
      .then(() => {
        loadCounts();
        if (S.view === "drafts") loadList();
      });
  } else if (c.id && S.view === "drafts") loadList();
}

async function discard() {
  if (!C) return;
  const c = C;
  C = null;
  clearTimeout(c.timer);
  c.el.remove();
  while (c.saving) await c.saving.catch(() => {});
  if (c.id) await api(`/api/drafts/${c.id}`, { method: "DELETE" }).catch(() => {});
  toast("Draft discarded.");
  loadCounts();
  if (S.view === "drafts" || c.reply_to_message_id) loadList();
}

async function send() {
  if (!C) return;
  const c = C;
  if (!c.to.trim() && !c.cc.trim() && !c.bcc.trim()) {
    c.status.textContent = "Who is it to?";
    c.el.querySelector("#c-to")?.focus();
    return;
  }
  clearTimeout(c.timer);
  c.dirty = true;
  try {
    await save(c);
  } catch {
    return;
  }
  const id = /** @type {string} */ (c.id);
  try {
    await api(`/api/drafts/${id}/schedule`, { method: "POST", body: { delay: UNDO_S } });
  } catch (e) {
    c.status.textContent = e.message;
    return;
  }
  C = null;
  c.el.remove();
  toast(`Sending in ${UNDO_S} seconds…`, {
    action: "Undo",
    ms: UNDO_S * 1000,
    onAction: async () => {
      try {
        await api(`/api/drafts/${id}/schedule`, { method: "DELETE" });
        openDraft(id);
      } catch (e) {
        toast(e.status === 409 ? "Too late: it's on its way." : e.message, { bad: true });
      }
    },
  });
  setTimeout(() => watchSend(id), UNDO_S * 1000 + 1200);
}

/** @param {string} id @param {number} [tries] */
async function watchSend(id, tries = 0) {
  try {
    const r = await api(`/api/drafts/${id}/schedule`);
    if (r.state === "sent") {
      toast("Sent.");
      refresh();
    } else if (r.state === "failed") toast(`Couldn't send it: ${r.error}. It's in Drafts.`, { bad: true, ms: 10000 });
    else if ((r.state === "scheduled" || r.state === "sending") && tries < 15) setTimeout(() => watchSend(id, tries + 1), 1500);
  } catch {
    if (tries < 15) setTimeout(() => watchSend(id, tries + 1), 3000);
  }
}

/** @param {string} id */
async function openDraft(id) {
  try {
    const { draft } = await api(`/api/drafts/${id}`);
    openCompose(draft);
  } catch (e) {
    toast(e.message, { bad: true });
  }
}

/** @param {boolean} all */
function reply(all) {
  if (!S.open) return;
  const { thread, messages } = S.open;
  const mine = new Set(S.identities.map((i) => i.email));
  const m = [...messages].reverse().find((x) => !x.outgoing) ?? messages[messages.length - 1];
  /** @type {{name: string, email: string}[]} */
  const to = m.outgoing ? m.to : m.reply_to.length ? m.reply_to : [m.from];
  const seen = new Set(to.map((a) => a.email));
  const cc = all ? [...m.to, ...m.cc].filter((a) => !mine.has(a.email) && !seen.has(a.email) && (seen.add(a.email), true)) : [];
  // From the address it was sent to.
  const id =
    S.identities.find((i) => [...m.to, ...m.cc].some((a) => a.email === i.email)) ?? S.identities.find((i) => i.email === thread.to_address) ?? S.identities[0];
  const quoted = (m.text ?? "").trimEnd().split("\n").map((/** @type {string} */ l) => `> ${l}`).join("\n");
  openCompose({
    from: id ? addr(id) : "",
    to,
    cc,
    subject: /^re:/i.test(m.subject) ? m.subject : `Re: ${m.subject}`,
    text: `\n\nOn ${fullFmt.format(m.date)}, ${who(m.from)} wrote:\n${quoted}\n`,
    reply_to_message_id: m.id,
  });
}

/**
 * Gmail's Forward: the open thread's latest message (or, `all`, every message in it) quoted in a new draft with its
 * files, which the Worker makes; then it is a draft like any other, sent with the same undo.
 * @param {boolean} all
 */
async function forward(all) {
  if (!S.open) return;
  const { thread, messages } = S.open;
  const last = messages[messages.length - 1];
  if (!last) return;
  const id = S.identities.find((i) => i.email === thread.to_address) ?? S.identities[0];
  try {
    const { draft } = await api("/api/drafts", {
      method: "POST",
      body: {
        ...(all ? { forward_thread_id: thread.id } : { forward_message_id: last.id }),
        from: id ? addr(id) : "",
        time_zone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      },
    });
    openCompose({ ...draft, forward: true });
    loadCounts();
  } catch (e) {
    toast(e.message, { bad: true });
  }
}

// ---------- keys ----------

/** @param {number} step */
function move(step) {
  if (S.view === "screener") {
    const i = S.screener.findIndex((s) => s.email === S.selected);
    const next = S.screener[Math.max(0, Math.min(S.screener.length - 1, i + step))];
    if (next) selectSender(next.email);
    return;
  }
  if (S.view === "drafts") return;
  const i = S.threads.findIndex((t) => t.id === S.selected);
  const next = S.threads[Math.max(0, Math.min(S.threads.length - 1, i < 0 ? 0 : i + step))];
  if (!next) return;
  S.selected = next.id;
  markSelected();
  els.rows.querySelector(".row.sel")?.scrollIntoView({ block: "nearest" });
  if (!phone()) openThread(next.id);
}

/** @type {Record<string, ViewName>} */
const VIEWS_BY_KEY = { 1: "screener", 2: "inbox", 3: "archive", 4: "sent", 5: "drafts", 6: "starred" };
/** @type {Record<string, () => void>} */
const KEY_ACTIONS = {
  j: () => move(1),
  k: () => move(-1),
  Enter: () => S.selected && S.view !== "screener" && openThread(S.selected),
  o: () => S.selected && S.view !== "screener" && openThread(S.selected),
  e: () => act("archive"),
  i: () => act("inbox"),
  "#": () => act("delete"),
  u: () => act("unread"),
  l: () => act("later"),
  s: () => act("aside"),
  b: () => snoozeMenu(null),
  "*": () => act("star"),
  t: () => labelMenu(null),
  f: () => forward(false),
  F: () => forward(true),
  r: () => reply(false),
  a: () => reply(true),
  c: () => openCompose({}),
  y: () => {
    const email = S.view === "screener" ? S.selected : S.open?.thread.folder === "screener" ? S.open.thread.from.email : null;
    if (email) decide(email, "approved");
  },
  n: () => {
    const email = S.view === "screener" ? S.selected : S.open?.thread.folder === "screener" ? S.open.thread.from.email : null;
    if (email) decide(email, "blocked");
  },
  L: () => loadImages(),
  R: () => refresh(),
  z: () => {
    const f = S.undo;
    S.undo = null;
    f?.();
  },
  "/": () => els.search.focus(),
  "?": () => showKeys(),
};

/** @param {KeyboardEvent} e */
function onKey(e) {
  const target = /** @type {HTMLElement} */ (e.target);
  if (e.key === "Escape") {
    if (document.querySelector(".menu, .scrim")) return closeMenus();
    if (document.body.classList.contains("drawer")) return document.body.classList.remove("drawer");
    if (S.open && phone()) return closeThread();
  }
  if ((target instanceof Element && target.closest("input, textarea, select, [contenteditable]")) || e.ctrlKey || e.metaKey || e.altKey) return;
  if (document.querySelector(".scrim")) return;
  const run = KEY_ACTIONS[e.key] ?? (e.key in VIEWS_BY_KEY ? () => go(VIEWS_BY_KEY[e.key]) : null);
  if (!run) return;
  e.preventDefault();
  run();
}

// ---------- staying current ----------

function reconcileCachedThreads() {
  const openId = S.open?.thread.id ?? null;
  const rowsById = new Map(S.threads.map((t) => [t.id, t]));
  let reopenOpen = false;
  let repatchOpen = false;
  for (const [cid, cached] of [...threadCache.entries()]) {
    const row = rowsById.get(cid);
    if (row) {
      if (!syncCachedRow(cid, row)) {
        evictThread(cid, { persist: true });
        if (cid === openId) reopenOpen = true;
      } else {
        idbSaveThread(cid, cached);
        if (cid === openId) repatchOpen = true;
      }
    } else if (cid !== openId) {
      evictThread(cid);
    }
  }
  if (openId && reopenOpen) openThread(openId, { force: true });
  else if (openId && repatchOpen) renderThread();
}

let refreshing = false;
async function refresh() {
  if (refreshing) return;
  refreshing = true;
  try {
    await Promise.all([loadCounts(), loadList()]);
    reconcileCachedThreads();
  } finally {
    refreshing = false;
  }
}

/** Listens for the Worker's new-mail notices; while the socket is down, the window polls, and looks again on focus. */
function listen() {
  let delay = 5000;
  let everOpened = false;
  const connect = () => {
    let opened = false;
    let socket;
    try {
      socket = new WebSocket(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}${WATCH_PATH}`);
    } catch {
      return;
    }
    let ping = 0;
    socket.onopen = () => {
      opened = true;
      S.live = true;
      delay = 5000;
      ping = window.setInterval(() => socket.readyState === WebSocket.OPEN && socket.send("ping"), PING_MS);
      // Catch up on whatever arrived while the socket was down (not right after initial boot).
      if (everOpened) refresh();
      everOpened = true;
    };
    socket.onmessage = (/** @type {MessageEvent} */ m) => {
      if (m.data !== "pong" && !consumeSelfEcho()) refresh();
    };
    socket.onclose = () => {
      clearInterval(ping);
      S.live = false;
      pendingEchoes.length = 0;
      // A Worker without the channel refuses at once: ask again much later.
      delay = opened ? 5000 : Math.min(delay * 4, 30 * 60_000);
      setTimeout(connect, delay);
    };
  };
  connect();
  setInterval(() => !S.live && !document.hidden && refresh(), POLL_MS);
  addEventListener("focus", () => !S.live && refresh());
  document.addEventListener("visibilitychange", () => !document.hidden && !S.live && refresh());
}

// ---------- start ----------

async function start() {
  const loc = parseLocation();
  S.view = loc.view;
  S.query = loc.q;
  S.label = loc.label;
  S.selected = loc.thread;
  S.loading = true;
  const bootParams = new URLSearchParams({ view: loc.view });
  if (loc.view === "label" && loc.label) bootParams.set("label", loc.label);
  const bootSeq = ++S.listSeq;
  const startEpoch = cacheEpoch;
  // Fire live bootstrap and local IndexedDB read in parallel before constructing the DOM.
  const bootPromise = api(`/api/web/boot?${bootParams}`);
  const cacheReadPromise = idbReadBoot(loc);

  layout();
  if (loc.view === "search") els.search.value = loc.q;
  renderSide();
  renderList();
  renderRead();
  document.addEventListener("keydown", onKey);
  addEventListener("popstate", fromLocation);

  let bootDone = false;
  let cachedAccount = "";
  let hydratedBoot = false;
  const cacheHydrate = cacheReadPromise
    .then((snap) => {
      cachedAccount = snap?.meta?.account ?? "";
      if (bootDone || startEpoch !== cacheEpoch || !cachedAccount) return snap;
      S.me = cachedAccount;
      S.identities = snap.meta.identities ?? [];
      S.counts = snap.meta.counts ?? {};
      S.labels = snap.meta.labels ?? [];
      renderSide();
      if (bootSeq === S.listSeq && loc.view !== "search" && snap.view) {
        applyViewItems(loc.view, snap.view.items, snap.view.hasMore);
        S.loading = false;
        hydratedBoot = true;
        renderList();
      }
      return snap;
    })
    .catch(() => null);

  if (loc.thread) openThread(loc.thread);
  if (loc.view === "search") loadList();
  listen();
  if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js").catch(() => {});

  try {
    const boot = await bootPromise;
    bootDone = true;
    const snap = await cacheHydrate;
    const prevAccount = snap?.meta?.account || cachedAccount;
    if (prevAccount && prevAccount !== boot.user.name) {
      await clearAllCaches();
      closeThread(false);
      renderRead();
    }
    const epoch = cacheEpoch;
    S.me = boot.user.name;
    S.identities = boot.identities;
    S.counts = boot.counts;
    S.labels = boot.labels;
    renderSide();
    idbSaveBootSnapshot(S.me, S.identities, S.counts, S.labels, epoch);
    if (bootSeq === S.listSeq && loc.view !== "search") {
      if (loc.view === "screener") {
        S.screener = boot.senders ?? [];
        idbSaveView(loc.view, loc.label, S.screener, false, epoch);
      } else if (loc.view === "drafts") {
        S.drafts = boot.drafts ?? [];
        S.draftsCursor = boot.next_cursor ?? null;
        idbSaveView(loc.view, loc.label, S.drafts, false, epoch);
      } else {
        S.threads = boot.threads ?? [];
        S.hasMore = S.threads.length === 50;
        idbSaveView(loc.view, loc.label, S.threads, S.hasMore, epoch);
        reconcileCachedThreads();
      }
      S.loading = false;
      renderList();
    }
  } catch (e) {
    bootDone = true;
    await cacheHydrate;
    if (bootSeq === S.listSeq) S.loading = false;
    toast(e.message, { bad: true });
    if (bootSeq === S.listSeq && loc.view !== "search" && !hydratedBoot) renderList();
  }
}

start();
