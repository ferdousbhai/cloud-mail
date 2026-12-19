import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const APP_JS = readFileSync(join(import.meta.dir, "..", "web", "app.js"), "utf8");
const SW_JS = readFileSync(join(import.meta.dir, "..", "web", "sw.js"), "utf8");

/** Minimal in-memory IndexedDB matching the subset used by app.js and sw.js (stores, indexes, prev/next cursors). */
class FakeIndexedDB {
  /** @type {Map<string, {keyPath: string, indexes: Map<string, string>, rows: Map<string, any>}>} */
  stores = new Map();

  open(_name: string, _ver: number) {
    const req: any = { result: null, onupgradeneeded: null, onsuccess: null, onerror: null };
    const db = this.makeDb();
    queueMicrotask(() => {
      req.result = db;
      if (this.stores.size === 0) req.onupgradeneeded?.();
      req.onsuccess?.();
    });
    return req;
  }

  private makeDb() {
    const self = this;
    return {
      objectStoreNames: {
        contains: (name: string) => self.stores.has(name),
      },
      createObjectStore: (name: string, opts: { keyPath: string }) => {
        const s = { keyPath: opts.keyPath, indexes: new Map<string, string>(), rows: new Map<string, any>() };
        self.stores.set(name, s);
        return {
          createIndex: (idxName: string, field: string) => {
            s.indexes.set(idxName, field);
          },
        };
      },
      transaction: (names: string | string[], _mode: string) => {
        const list = Array.isArray(names) ? names : [names];
        const tx: any = { oncomplete: null, onerror: null, onabort: null };
        let pending = 0;
        let doneScheduled = false;
        const finishIfIdle = () => {
          if (pending === 0 && !doneScheduled) {
            doneScheduled = true;
            queueMicrotask(() => tx.oncomplete?.());
          }
        };
        const runOp = (fn: () => any) => {
          pending++;
          const opReq: any = { result: undefined, onsuccess: null, onerror: null };
          queueMicrotask(() => {
            try {
              opReq.result = fn();
              opReq.onsuccess?.();
            } catch (e) {
              opReq.error = e;
              opReq.onerror?.();
            } finally {
              pending--;
              finishIfIdle();
            }
          });
          return opReq;
        };
        const openCursor = (store: { keyPath: string; rows: Map<string, any> }, sortField?: string, dir = "next") => {
          pending++;
          const cReq: any = { result: null, onsuccess: null, onerror: null };
          queueMicrotask(() => {
            const entries = [...store.rows.entries()];
            if (sortField) {
              entries.sort((a, b) => (a[1][sortField] ?? 0) - (b[1][sortField] ?? 0));
              if (dir === "prev") entries.reverse();
            }
            let idx = 0;
            const step = () => {
              if (idx >= entries.length) {
                cReq.result = null;
                cReq.onsuccess?.();
                pending--;
                finishIfIdle();
                return;
              }
              const [k, v] = entries[idx++];
              cReq.result = {
                key: k,
                value: structuredClone(v),
                delete: () => {
                  store.rows.delete(k);
                },
                continue: () => queueMicrotask(step),
              };
              cReq.onsuccess?.();
            };
            step();
          });
          return cReq;
        };
        tx.objectStore = (name: string) => {
          if (!list.includes(name)) throw new Error(`store ${name} not in tx`);
          const store = self.stores.get(name);
          if (!store) throw new Error(`missing store ${name}`);
          return {
            get: (key: string) => runOp(() => (store.rows.has(key) ? structuredClone(store.rows.get(key)) : undefined)),
            put: (val: any) =>
              runOp(() => {
                store.rows.set(val[store.keyPath], structuredClone(val));
                return val[store.keyPath];
              }),
            delete: (key: string) => runOp(() => store.rows.delete(key)),
            clear: () => runOp(() => store.rows.clear()),
            openCursor: () => openCursor(store),
            index: (idxName: string) => {
              const field = store.indexes.get(idxName);
              if (!field) throw new Error(`missing index ${idxName}`);
              return {
                openCursor: (_range: any, dir = "next") => openCursor(store, field, dir),
              };
            },
          };
        };
        queueMicrotask(finishIfIdle);
        return tx;
      },
      close() {},
      onversionchange: null,
    };
  }
}

/** Minimal in-memory DOM sufficient to execute worker/web/app.js and inspect live DOM node identity. */
class FakeNode {
  /** @type {FakeNode | null} */
  parentNode = null;
  /** @type {FakeNode[]} */
  childNodes = [];
  get isConnected() {
    let cur = /** @type {FakeNode | null} */ (this);
    while (cur) {
      if (cur instanceof FakeElement && cur.tagName === "BODY") return true;
      cur = cur.parentNode;
    }
    return false;
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get nextSibling() {
    if (!this.parentNode) return null;
    const i = this.parentNode.childNodes.indexOf(this);
    return i >= 0 ? (this.parentNode.childNodes[i + 1] ?? null) : null;
  }
  remove() {
    if (!this.parentNode) return;
    const i = this.parentNode.childNodes.indexOf(this);
    if (i >= 0) this.parentNode.childNodes.splice(i, 1);
    this.parentNode = null;
  }
  /** @param {FakeNode} next */
  replaceWith(next) {
    if (!this.parentNode) return;
    const parent = this.parentNode;
    const i = parent.childNodes.indexOf(this);
    if (i < 0) return;
    next.remove();
    parent.childNodes[i] = next;
    next.parentNode = parent;
    this.parentNode = null;
  }
}

class FakeText extends FakeNode {
  /** @param {string} data */
  constructor(data) {
    super();
    this.data = data;
  }
  get textContent() {
    return this.data;
  }
  set textContent(v) {
    this.data = String(v);
  }
}

class FakeClassList {
  /** @param {FakeElement} el */
  constructor(el) {
    this.el = el;
  }
  /** @returns {string[]} */
  tokens() {
    return (this.el.className || "").split(/\s+/).filter(Boolean);
  }
  /** @param {string} c */
  contains(c) {
    return this.tokens().includes(c);
  }
  /** @param {string} c */
  add(c) {
    const t = this.tokens();
    if (!t.includes(c)) this.el.className = [...t, c].join(" ");
  }
  /** @param {string} c */
  remove(c) {
    this.el.className = this.tokens()
      .filter((x) => x !== c)
      .join(" ");
  }
  /** @param {string} c @param {boolean} [force] */
  toggle(c, force) {
    const on = force === undefined ? !this.contains(c) : force;
    if (on) this.add(c);
    else this.remove(c);
  }
}

class FakeElement extends FakeNode {
  /** @param {string} tag */
  constructor(tag) {
    super();
    this.tagName = tag.toUpperCase();
    /** @type {Record<string, string>} */
    this.attrs = {};
    /** @type {Record<string, string>} */
    this.dataset = {};
    /** @type {Record<string, ((e: any) => void)[]>} */
    this.listeners = {};
    this.className = "";
    this.classList = new FakeClassList(this);
    this.hidden = false;
    this.value = "";
    this.style = /** @type {Record<string, string>} */ ({});
    this.contentDocument = { documentElement: { scrollHeight: 120 } };
  }
  get children() {
    return this.childNodes.filter((c) => c instanceof FakeElement);
  }
  get src() {
    return this.attrs.src ?? "";
  }
  set src(v) {
    this.attrs.src = String(v);
  }
  get textContent() {
    return this.childNodes.map((c) => c.textContent).join("");
  }
  set textContent(v) {
    this.replaceChildren(String(v));
  }
  /** @param {string} k @param {string} v */
  setAttribute(k, v) {
    this.attrs[k] = v;
    if (k === "class") this.className = v;
    if (k.startsWith("data-")) {
      const camel = k.slice(5).replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
      this.dataset[camel] = v;
    }
  }
  /** @param {string} k */
  getAttribute(k) {
    return this.attrs[k] ?? null;
  }
  /** @param {string} type @param {(e: any) => void} fn */
  addEventListener(type, fn) {
    (this.listeners[type] ??= []).push(fn);
  }
  /** @param {...(FakeNode | string)} kids */
  append(...kids) {
    for (const k of kids) {
      const node = typeof k === "string" ? new FakeText(k) : k;
      node.remove();
      node.parentNode = this;
      this.childNodes.push(node);
    }
  }
  /** @param {FakeNode} node @param {FakeNode | null} before */
  insertBefore(node, before) {
    node.remove();
    const i = before ? this.childNodes.indexOf(before) : -1;
    node.parentNode = this;
    if (i < 0) this.childNodes.push(node);
    else this.childNodes.splice(i, 0, node);
    return node;
  }
  /** @param {...(FakeNode | string)} kids */
  replaceChildren(...kids) {
    for (const c of this.childNodes) c.parentNode = null;
    this.childNodes = [];
    this.append(...kids);
  }
  /** @param {boolean} [deep] */
  cloneNode(deep = false) {
    const copy = new FakeElement(this.tagName);
    copy.className = this.className;
    copy.attrs = { ...this.attrs };
    copy.dataset = { ...this.dataset };
    if (deep) {
      for (const c of this.childNodes) {
        copy.append(c instanceof FakeElement ? c.cloneNode(true) : new FakeText((/** @type {FakeText} */ (c)).data));
      }
    }
    return copy;
  }
  focus() {}
  blur() {}
  scrollIntoView() {}
  closest() {
    return null;
  }
  /** @param {string} sel @returns {boolean} */
  matchesSelector(sel) {
    const parts = sel.trim().split(/(?=[.#\[])|(?<=\])/);
    let tag = "";
    /** @type {string[]} */
    const classes = [];
    /** @type {[string, string][]} */
    const attrs = [];
    for (const p of parts) {
      if (!p) continue;
      if (p.startsWith(".")) classes.push(p.slice(1));
      else if (p.startsWith("[")) {
        const m = p.match(/^\[([^=\]]+)(?:="([^"]*)")?\]$/);
        if (m) attrs.push([m[1], m[2] ?? ""]);
      } else tag = p.toUpperCase();
    }
    if (tag && this.tagName !== tag) return false;
    for (const c of classes) if (!this.classList.contains(c)) return false;
    for (const [k, v] of attrs) if ((this.attrs[k] ?? null) !== v) return false;
    return true;
  }
  /** @param {string} selector @returns {FakeElement[]} */
  querySelectorAll(selector) {
    /** @type {FakeElement[]} */
    const out = [];
    const direct = selector.includes(">");
    const segs = selector.split(/\s*>\s*/).map((s) => s.trim());
    /** @param {FakeElement} root */
    const walk = (root) => {
      for (const child of root.children) {
        if (direct) {
          if (segs.length === 2 && root.matchesSelector(segs[0]) && child.matchesSelector(segs[1])) out.push(child);
        } else if (child.matchesSelector(selector)) {
          out.push(child);
        }
        walk(child);
      }
    };
    walk(this);
    return out;
  }
  /** @param {string} selector */
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] ?? null;
  }
}

const flush = () => new Promise((r) => setTimeout(r, 0));

test("PWA RAM cache reuses threads and mounted iframes, patches incrementally, suppresses self-echo, and wipes on sign-out", async () => {
  const body = new FakeElement("body");
  const appEl = new FakeElement("div");
  appEl.attrs.id = "app";
  body.append(appEl);

  /** @type {Record<string, ((e?: any) => void)[]>} */
  const winListeners = {};
  /** @type {Record<string, ((e?: any) => void)[]>} */
  const docListeners = {};
  let wsInstance = /** @type {any} */ (null);

  const threadRows = [
    {
      id: "tA",
      subject: "Thread A",
      folder: "inbox",
      snippet: "Latest A",
      from: { name: "Ann", email: "ann@example.com" },
      to_address: "me@example.org",
      message_count: 2,
      unread: false,
      has_attachments: false,
      last_at: 2000,
      starred: false,
      labels: [],
      reply_later: false,
      set_aside: false,
      snoozed_until: null,
    },
    {
      id: "tB",
      subject: "Thread B",
      folder: "inbox",
      snippet: "Latest B",
      from: { name: "Bo", email: "bo@example.com" },
      to_address: "me@example.org",
      message_count: 1,
      unread: false,
      has_attachments: false,
      last_at: 1000,
      starred: false,
      labels: [],
      reply_later: false,
      set_aside: false,
      snoozed_until: null,
    },
  ];
  /** @type {Record<string, any>} */
  const threadDetails = {
    tA: {
      thread: { ...threadRows[0] },
      state: { reply_later: false, set_aside: false, snoozed_until: null },
      messages: [
        { id: "mA1", from: { name: "Ann", email: "ann@example.com" }, to: [{ name: "Me", email: "me@example.org" }], cc: [], date: 1500, text: "First A", html: "<p>First A</p>", attachments: [] },
        { id: "mA2", from: { name: "Ann", email: "ann@example.com" }, to: [{ name: "Me", email: "me@example.org" }], cc: [], date: 2000, text: "Second A", html: "<p>Second A</p>", attachments: [] },
      ],
    },
    tB: {
      thread: { ...threadRows[1] },
      state: { reply_later: false, set_aside: false, snoozed_until: null },
      messages: [
        { id: "mB1", from: { name: "Bo", email: "bo@example.com" }, to: [{ name: "Me", email: "me@example.org" }], cc: [], date: 1000, text: "Only B", html: "<p>Only B</p>", attachments: [] },
      ],
    },
  };

  /** @type {string[]} */
  const fetches = [];
  const fakeFetch = async (/** @type {string} */ url, /** @type {any} */ init = {}) => {
    const method = init.method ?? "GET";
    fetches.push(`${method} ${url}`);
    const respond = (data: unknown) => ({ ok: true, status: 200, statusText: "OK", type: "basic", json: async () => data });
    if (url.startsWith("/api/web/boot")) {
      return respond({
        user: { name: "owner" },
        identities: [{ name: "Me", email: "me@example.org" }],
        counts: { inbox_unread: 0, screener: 0, drafts: 0, reply_later: 0, set_aside: 0, snoozed: 0 },
        labels: [],
        threads: threadRows.map((r) => ({ ...r })),
      });
    }
    if (url.startsWith("/api/views/inbox")) return respond({ threads: threadRows.map((r) => ({ ...r })) });
    if (url === "/api/views") return respond({ counts: { inbox_unread: 0, screener: 0, drafts: 0, reply_later: 0, set_aside: 0, snoozed: 0 } });
    if (url === "/api/labels") return respond({ labels: [] });
    if (url === "/api/threads/tA?state=1") return respond(structuredClone(threadDetails.tA));
    if (url === "/api/threads/tB?state=1") return respond(structuredClone(threadDetails.tB));
    if (url === "/api/threads/tA/star" && method === "POST") {
      threadRows[0].starred = !threadRows[0].starred;
      return respond({ ok: true, starred: threadRows[0].starred });
    }
    return respond({ ok: true });
  };

  class FakeWebSocket {
    static OPEN = 1;
    readyState = 1;
    constructor() {
      wsInstance = this;
    }
    send() {}
    close() {
      this.readyState = 3;
      this.onclose?.();
    }
  }

  const loc = { href: "https://mail.example.com/", pathname: "/", search: "", protocol: "https:", host: "mail.example.com", assign: () => {}, reload: () => {} };
  const sandbox = {
    window: /** @type {any} */ (null),
    document: {
      body,
      hidden: false,
      getElementById: (/** @type {string} */ id) => (id === "app" ? appEl : null),
      createElement: (/** @type {string} */ tag) => new FakeElement(tag),
      createElementNS: (_ns: string, tag: string) => new FakeElement(tag),
      querySelector: (/** @type {string} */ sel) => body.querySelector(sel),
      querySelectorAll: (/** @type {string} */ sel) => body.querySelectorAll(sel),
      addEventListener: (/** @type {string} */ type, /** @type {(e?: any) => void} */ fn) => (docListeners[type] ??= []).push(fn),
    },
    Node: FakeNode,
    Element: FakeElement,
    location: loc,
    history: {
      pushState: (_s: unknown, _t: string, next: string) => {
        const u = new URL(next, "https://mail.example.com");
        loc.href = u.href;
        loc.pathname = u.pathname;
        loc.search = u.search;
      },
      replaceState: (_s: unknown, _t: string, next: string) => {
        const u = new URL(next, "https://mail.example.com");
        loc.href = u.href;
        loc.pathname = u.pathname;
        loc.search = u.search;
      },
    },
    navigator: {},
    fetch: fakeFetch,
    WebSocket: FakeWebSocket,
    CSS: { escape: (/** @type {string} */ s) => s },
    matchMedia: () => ({ matches: false }),
    addEventListener: (/** @type {string} */ type, /** @type {(e?: any) => void} */ fn) => (winListeners[type] ??= []).push(fn),
    setInterval: () => 1,
    clearInterval: () => {},
    setTimeout,
    clearTimeout,
    URL,
    URLSearchParams,
    Intl,
    Date,
    Math,
    Map,
    Set,
    Array,
    Object,
    Promise,
    JSON,
    Boolean,
    Number,
    String,
    RegExp,
    Error,
    confirm: () => true,
  };
  sandbox.window = sandbox;

  const ctx = vm.createContext(sandbox);
  vm.runInContext(`${APP_JS}\n;globalThis.__test = { S, els, openThread, act, renderThread, signedOut, threadCache, threadPanes };`, ctx);
  await flush();

  const api = /** @type {any} */ (sandbox).__test;
  wsInstance.onopen();
  expect(api.S.live).toBe(true);

  // Focus & visibilitychange while S.live === true must NOT trigger refresh().
  fetches.length = 0;
  for (const fn of winListeners.focus ?? []) fn();
  for (const fn of docListeners.visibilitychange ?? []) fn();
  await flush();
  expect(fetches).toEqual([]);

  // Open Thread A -> 1 fetch, iframe mA2 mounted, mA1 folded.
  await api.openThread("tA");
  expect(fetches).toEqual(["GET /api/threads/tA?state=1"]);
  const paneA = api.threadPanes.get("tA");
  const frameA2 = paneA.querySelector("iframe.body-frame");
  expect(frameA2).toBeTruthy();
  expect(frameA2.src).toBe("/api/messages/mA2/body");

  // Star Thread A: patches incrementally without replacing frameA2, and suppresses own WS echo.
  fetches.length = 0;
  await api.act("star");
  wsInstance.onmessage({ data: JSON.stringify({ event: "changed" }) });
  await flush();
  expect(paneA.querySelector("iframe.body-frame")).toBe(frameA2);
  expect(fetches.filter((f) => f.startsWith("GET /api/views/inbox"))).toEqual([]);

  // Unfold earlier message mA1: adds mA1 iframe while keeping mA2 iframe reference identical.
  api.S.unfolded.add("mA1");
  api.renderThread();
  const framesAfterUnfold = paneA.querySelectorAll("iframe.body-frame");
  expect(framesAfterUnfold).toHaveLength(2);
  expect(framesAfterUnfold[1]).toBe(frameA2);

  // Switch Thread A -> Thread B -> Thread A: zero re-fetch for tA, exact same mounted pane & iframe reused!
  fetches.length = 0;
  await api.openThread("tB");
  expect(fetches).toEqual(["GET /api/threads/tB?state=1"]);
  expect(paneA.hidden).toBe(true);
  fetches.length = 0;
  await api.openThread("tA");
  expect(fetches).toEqual([]);
  expect(paneA.hidden).toBe(false);
  expect(paneA.querySelectorAll("iframe.body-frame")[1]).toBe(frameA2);

  // External WS notice with a newly arrived message on tA evicts stale cache and refetches tA.
  fetches.length = 0;
  threadRows[0].message_count = 3;
  threadRows[0].last_at = 3000;
  threadDetails.tA.thread.message_count = 3;
  threadDetails.tA.thread.last_at = 3000;
  threadDetails.tA.messages.push({
    id: "mA3",
    from: { name: "Ann", email: "ann@example.com" },
    to: [{ name: "Me", email: "me@example.org" }],
    cc: [],
    date: 3000,
    text: "Third A",
    html: "<p>Third A</p>",
    attachments: [],
  });
  wsInstance.onmessage({ data: JSON.stringify({ event: "changed" }) });
  await flush();
  await flush();
  expect(fetches).toContain("GET /api/threads/tA?state=1");
  expect(api.S.open.messages).toHaveLength(3);

  // Sign-out / session expiry wipes RAM cache and removes every mounted thread pane from DOM.
  api.signedOut();
  expect(api.threadCache.size).toBe(0);
  expect(api.threadPanes.size).toBe(0);
  expect(api.els.read.querySelectorAll(".thread-pane")).toHaveLength(0);
});

/** Helper to mount app.js in a fresh fake browser tab with optional shared FakeIndexedDB and custom fetch. */
function bootAppTab(opts: { idb: FakeIndexedDB; fetch: (url: string, init?: any) => Promise<any>; location?: string }) {
  const body = new FakeElement("body");
  const appEl = new FakeElement("div");
  appEl.attrs.id = "app";
  body.append(appEl);
  const startUrl = new URL(opts.location ?? "https://mail.example.com/");
  const assigned: string[] = [];
  const loc = {
    href: startUrl.href,
    pathname: startUrl.pathname,
    search: startUrl.search,
    protocol: startUrl.protocol,
    host: startUrl.host,
    assign: (next: string) => assigned.push(next),
    reload: () => {},
  };
  class FakeWebSocket {
    static OPEN = 1;
    readyState = 1;
    send() {}
    close() {}
  }
  const sandbox: any = {
    window: null,
    document: {
      body,
      hidden: false,
      getElementById: (id: string) => (id === "app" ? appEl : null),
      createElement: (tag: string) => new FakeElement(tag),
      createElementNS: (_ns: string, tag: string) => new FakeElement(tag),
      querySelector: (sel: string) => body.querySelector(sel),
      querySelectorAll: (sel: string) => body.querySelectorAll(sel),
      addEventListener: () => {},
    },
    Node: FakeNode,
    Element: FakeElement,
    location: loc,
    history: {
      pushState: (_s: unknown, _t: string, next: string) => {
        const u = new URL(next, "https://mail.example.com");
        loc.href = u.href;
        loc.pathname = u.pathname;
        loc.search = u.search;
      },
      replaceState: (_s: unknown, _t: string, next: string) => {
        const u = new URL(next, "https://mail.example.com");
        loc.href = u.href;
        loc.pathname = u.pathname;
        loc.search = u.search;
      },
    },
    navigator: {},
    indexedDB: opts.idb,
    fetch: opts.fetch,
    WebSocket: FakeWebSocket,
    CSS: { escape: (s: string) => s },
    matchMedia: () => ({ matches: false }),
    addEventListener: () => {},
    setInterval: () => 1,
    clearInterval: () => {},
    setTimeout,
    clearTimeout,
    URL,
    URLSearchParams,
    Intl,
    Date,
    Math,
    Map,
    Set,
    Array,
    Object,
    Promise,
    JSON,
    Boolean,
    Number,
    String,
    RegExp,
    Error,
    confirm: () => true,
  };
  sandbox.window = sandbox;
  const ctx = vm.createContext(sandbox);
  vm.runInContext(`${APP_JS}\n;globalThis.__test = { S, els, go, openThread, act, signOut, signedOut, threadCache, threadPanes, loadList, C: () => C };`, ctx);
  return { api: sandbox.__test, assigned };
}

test("PWA IndexedDB stale-while-revalidate hydrates cold boot/views/threads at 0ms and wipes on account switch or sign-out", async () => {
  const idb = new FakeIndexedDB();
  const rowA = {
    id: "tA",
    subject: "Cached A",
    folder: "inbox",
    snippet: "Hello A",
    from: { name: "Ann", email: "ann@example.com" },
    to_address: "me@example.org",
    message_count: 1,
    unread: false,
    has_attachments: false,
    last_at: 2000,
    starred: false,
    labels: [],
  };
  const rowB = {
    id: "tB",
    subject: "Stale B",
    folder: "inbox",
    snippet: "Old B",
    from: { name: "Bo", email: "bo@example.com" },
    to_address: "me@example.org",
    message_count: 1,
    unread: false,
    has_attachments: false,
    last_at: 1000,
    starred: false,
    labels: [],
  };
  const detailA = {
    thread: { ...rowA },
    state: { reply_later: false, set_aside: false, snoozed_until: null },
    messages: [{ id: "mA1", from: rowA.from, to: [{ name: "Me", email: "me@example.org" }], cc: [], date: 2000, text: "Body A", html: "<p>Body A</p>", attachments: [] }],
  };
  const detailBOld = {
    thread: { ...rowB },
    state: { reply_later: false, set_aside: false, snoozed_until: null },
    messages: [{ id: "mB1", from: rowB.from, to: [{ name: "Me", email: "me@example.org" }], cc: [], date: 1000, text: "Old B", html: "<p>Old B</p>", attachments: [] }],
  };
  const detailBNew = {
    thread: { ...rowB, message_count: 2, last_at: 2500 },
    state: { reply_later: false, set_aside: false, snoozed_until: null },
    messages: [
      ...detailBOld.messages,
      { id: "mB2", from: rowB.from, to: [{ name: "Me", email: "me@example.org" }], cc: [], date: 2500, text: "New B", html: "<p>New B</p>", attachments: [] },
    ],
  };

  // Seed IndexedDB as if from a previous browser session for "owner".
  idb.stores.set("meta", {
    keyPath: "key",
    indexes: new Map(),
    rows: new Map([
      ["boot", { key: "boot", account: "owner", identities: [{ name: "Me", email: "me@example.org" }], counts: { inbox_unread: 0 }, labels: [], updatedAt: 1000 }],
    ]),
  });
  idb.stores.set("views", {
    keyPath: "key",
    indexes: new Map(),
    rows: new Map([["inbox", { key: "inbox", items: [rowA, rowB], hasMore: false, updatedAt: 1000 }]]),
  });
  idb.stores.set("threads", {
    keyPath: "id",
    indexes: new Map([["by_access", "accessedAt"]]),
    rows: new Map([
      ["tA", { id: "tA", data: detailA, size: 300, accessedAt: 1001 }],
      ["tB", { id: "tB", data: detailBOld, size: 300, accessedAt: 1000 }],
    ]),
  });
  idb.stores.set("bodies", {
    keyPath: "key",
    indexes: new Map([["by_access", "accessedAt"]]),
    rows: new Map([["mA1:0", { key: "mA1:0", html: "<p>Body A</p>", csp: "default-src 'none'; sandbox", size: 13, accessedAt: 1001 }]]),
  });

  // Hold /api/web/boot pending while verifying 0ms IndexedDB hydration!
  let resolveBoot!: (v: any) => void;
  const bootGate = new Promise((r) => (resolveBoot = r));
  let resolveThreadB!: (v: any) => void;
  const threadBGate = new Promise((r) => (resolveThreadB = r));
  const fetches: string[] = [];
  const respond = (data: unknown) => ({ ok: true, status: 200, statusText: "OK", type: "basic", json: async () => data });

  const tab1 = bootAppTab({
    idb,
    fetch: async (url, init = {}) => {
      fetches.push(`${init.method ?? "GET"} ${url}`);
      if (url.startsWith("/api/web/boot")) return bootGate;
      if (url === "/api/threads/tB?state=1") return threadBGate;
      return respond({ ok: true });
    },
  });
  await flush();

  // Before /api/web/boot resolves, cold start already painted sidebar + inbox from IndexedDB!
  expect(tab1.api.S.me).toBe("owner");
  expect(tab1.api.S.loading).toBe(false);
  expect(tab1.api.S.threads.map((t: any) => t.id)).toEqual(["tA", "tB"]);
  expect(tab1.api.els.rows.querySelectorAll(".row")).toHaveLength(2);

  // Opening fresh cached thread tA renders from IndexedDB with ZERO network fetch!
  await tab1.api.openThread("tA");
  expect(tab1.api.S.open.thread.id).toBe("tA");
  expect(fetches.filter((f) => f.includes("/api/threads/tA"))).toEqual([]);

  // Resolve live boot where tB now has a newer message (message_count: 2).
  resolveBoot(
    respond({
      user: { name: "owner" },
      identities: [{ name: "Me", email: "me@example.org" }],
      counts: { inbox_unread: 1 },
      labels: [],
      threads: [rowA, { ...rowB, message_count: 2, last_at: 2500 }],
    }),
  );
  await flush();
  await flush();

  // Opening stale tB paints cached 1-message body IMMEDIATELY (no "Loading…") and revalidates in background.
  const openBP = tab1.api.openThread("tB");
  await flush();
  expect(tab1.api.S.open.thread.id).toBe("tB");
  expect(tab1.api.S.open.messages).toHaveLength(1);
  expect(tab1.api.els.placeholder?.hidden).toBe(true);
  resolveThreadB(respond(structuredClone(detailBNew)));
  await openBP;
  expect(tab1.api.S.open.messages).toHaveLength(2);
  expect(fetches).toContain("GET /api/threads/tB?state=1");

  // Account switch in a new tab ("sara" signs in on the same browser) wipes all of "owner"'s IndexedDB stores!
  const tab2 = bootAppTab({
    idb,
    fetch: async (url) => {
      if (url.startsWith("/api/web/boot")) {
        return respond({
          user: { name: "sara" },
          identities: [{ name: "Sara", email: "sara@example.net" }],
          counts: { inbox_unread: 0 },
          labels: [],
          threads: [],
        });
      }
      return respond({ ok: true });
    },
  });
  await flush();
  await flush();
  expect(tab2.api.S.me).toBe("sara");
  expect(idb.stores.get("meta")!.rows.get("boot").account).toBe("sara");
  expect(idb.stores.get("threads")!.rows.size).toBe(0);
  expect(idb.stores.get("bodies")!.rows.size).toBe(0);

  // Explicit signOut() wipes all IndexedDB stores, RAM cache, and DOM panes before redirecting.
  await tab2.api.signOut();
  expect(idb.stores.get("meta")!.rows.size).toBe(0);
  expect(idb.stores.get("views")!.rows.size).toBe(0);
  expect(idb.stores.get("threads")!.rows.size).toBe(0);
  expect(idb.stores.get("bodies")!.rows.size).toBe(0);
  expect(tab2.assigned).toEqual(["/"]);
});

test("sw.js caches sanitized /api/messages/:id/body with exact CSP, separates images=1, passes through other API calls, and wipes on 401", async () => {
  const idb = new FakeIndexedDB();
  const listeners: Record<string, ((e: any) => void)[]> = {};
  const networkCalls: string[] = [];
  const cspBlocked =
    "default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox";
  const cspRemote =
    "default-src 'none'; img-src data: https: http:; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox";

  const fakeFetch = async (req: Request) => {
    const u = new URL(req.url);
    networkCalls.push(u.pathname + u.search);
    if (u.pathname === "/api/messages/m1/body") {
      const remote = u.searchParams.get("images") === "1";
      return new Response(remote ? "<p>Remote OK</p>" : "<p>Blocked</p>", {
        status: 200,
        headers: {
          "content-type": "text/html; charset=utf-8",
          "content-security-policy": remote ? cspRemote : cspBlocked,
          "x-content-type-options": "nosniff",
          "referrer-policy": "no-referrer",
          "cache-control": "private, no-store",
        },
      });
    }
    if (u.pathname === "/api/messages/m401/body") {
      return new Response("unauthorized", { status: 401 });
    }
    return new Response("ok", { status: 200 });
  };

  const sandbox: any = {
    self: null,
    location: { origin: "https://mail.example.com" },
    indexedDB: idb,
    fetch: fakeFetch,
    caches: {
      open: async () => ({ addAll: async () => {}, match: async () => null, put: async () => {} }),
      keys: async () => [],
      delete: async () => true,
      match: async () => null,
    },
    addEventListener: (type: string, fn: (e: any) => void) => (listeners[type] ??= []).push(fn),
    Response,
    Request,
    URL,
    Promise,
    Date,
    Math,
    RegExp,
    Error,
  };
  sandbox.self = sandbox;
  vm.runInContext(SW_JS, vm.createContext(sandbox));

  const dispatchFetch = async (url: string, method = "GET") => {
    let responded: Promise<Response> | null = null;
    const waits: Promise<unknown>[] = [];
    const ev = {
      request: new Request(url, { method }),
      respondWith: (p: Promise<Response>) => (responded = p),
      waitUntil: (p: Promise<unknown>) => waits.push(p),
    };
    for (const fn of listeners.fetch ?? []) fn(ev);
    const res = responded ? await responded : null;
    await Promise.all(waits);
    return res;
  };

  // Non-body /api/* and /auth/* requests pass straight through untouched.
  expect(await dispatchFetch("https://mail.example.com/api/threads")).toBeNull();
  expect(await dispatchFetch("https://mail.example.com/auth/logout", "POST")).toBeNull();

  // First load of m1 body hits network and caches HTML + exact Worker CSP in IndexedDB.
  const first = (await dispatchFetch("https://mail.example.com/api/messages/m1/body"))!;
  expect(first.status).toBe(200);
  expect(await first.text()).toBe("<p>Blocked</p>");
  expect(first.headers.get("content-security-policy")).toBe(cspBlocked);
  expect(networkCalls).toEqual(["/api/messages/m1/body"]);

  // Second load of m1 body hits IndexedDB with ZERO network fetch and identical security headers!
  const second = (await dispatchFetch("https://mail.example.com/api/messages/m1/body"))!;
  expect(second.status).toBe(200);
  expect(await second.text()).toBe("<p>Blocked</p>");
  expect(second.headers.get("content-security-policy")).toBe(cspBlocked);
  expect(second.headers.get("cache-control")).toBe("private, no-store");
  expect(second.headers.get("x-content-type-options")).toBe("nosniff");
  expect(second.headers.get("referrer-policy")).toBe("no-referrer");
  expect(networkCalls).toEqual(["/api/messages/m1/body"]);

  // images=1 uses a separate cache key and preserves remote-images CSP.
  const remoteRes = (await dispatchFetch("https://mail.example.com/api/messages/m1/body?images=1"))!;
  expect(await remoteRes.text()).toBe("<p>Remote OK</p>");
  expect(remoteRes.headers.get("content-security-policy")).toBe(cspRemote);
  expect(networkCalls).toEqual(["/api/messages/m1/body", "/api/messages/m1/body?images=1"]);

  // A 401 wipes ALL 4 IndexedDB stores immediately.
  idb.stores.get("meta")!.rows.set("boot", { key: "boot", account: "owner" });
  const expired = (await dispatchFetch("https://mail.example.com/api/messages/m401/body"))!;
  expect(expired.status).toBe(401);
  expect(idb.stores.get("bodies")!.rows.size).toBe(0);
  expect(idb.stores.get("meta")!.rows.size).toBe(0);
});

test("the web client lists drafts a page at a time from their summaries, and opens one by fetching it whole", async () => {
  // 130 drafts saved in one millisecond, listed as the worker lists them: newest first, then by ID.
  const ids = Array.from({ length: 130 }, (_, i) => `d_${String(129 - i).padStart(3, "0")}`);
  const row = (id: string) => ({ id, from: "", to: [{ name: "Ann", email: "ann@example.com" }], cc: [], bcc: [], subject: `Subject ${id}`, snippet: `Start of ${id}`, attachment_count: id === "d_129" ? 2 : 0, reply_to_message_id: null, thread_id: null, updated_at: 1000 });
  const page = (url: string) => {
    const q = new URL(url, "https://mail.example.com").searchParams;
    const from = q.get("cursor") ? ids.indexOf((q.get("cursor") as string).split(".")[1]) + 1 : 0;
    const to = from + Math.min(Number(q.get("limit") ?? 50), 200);
    return { drafts: ids.slice(from, to).map(row), ...(to < ids.length ? { next_cursor: `1000.${ids[to - 1]}` } : {}) };
  };
  const fetches: string[] = [];
  const idb = new FakeIndexedDB();
  const tab = bootAppTab({
    idb,
    location: "https://mail.example.com/drafts",
    fetch: async (url, init = {}) => {
      fetches.push(`${init.method ?? "GET"} ${url}`);
      const respond = (data: unknown) => ({ ok: true, status: 200, statusText: "OK", type: "basic", json: async () => data });
      if (url.startsWith("/api/web/boot")) return respond({ user: { name: "owner" }, identities: [], counts: { drafts: ids.length }, labels: [], view: "drafts", ...page("/api/drafts") });
      if (url.startsWith("/api/drafts?")) return respond(page(url));
      if (url.startsWith("/api/drafts/")) {
        const { snippet, attachment_count, ...head } = row(url.slice("/api/drafts/".length));
        return respond({ draft: { ...head, text: `${snippet}, and all the rest of it.`, attachments: [] } });
      }
      return respond({ counts: {}, labels: [] });
    },
  });
  await flush();
  const listed = () => tab.api.els.rows.querySelectorAll(".row").map((r: FakeElement) => r.querySelector(".subj")?.textContent.replace("Subject ", ""));
  const more = () => tab.api.els.rows.querySelector(".more");
  expect(listed()).toEqual(ids.slice(0, 50));
  const top = tab.api.els.rows.querySelector(".row");
  expect(top.querySelector(".snip").textContent).toBe("Start of d_129");
  expect(top.querySelector(".when").querySelector("svg")).toBeTruthy();
  // The list kept in the browser for the next start holds no draft's text.
  expect(JSON.stringify([...(idb.stores.get("views")?.rows.values() ?? [])])).not.toContain("all the rest");

  for (const shown of [100, 130]) {
    more().listeners.click[0]({});
    await flush();
    expect(listed()).toEqual(ids.slice(0, shown));
  }
  expect(more()).toBeNull();

  // A draft is fetched whole when it is opened, from the last page too.
  fetches.length = 0;
  tab.api.els.rows.querySelectorAll(".row")[129].listeners.click[0]({});
  await flush();
  expect(fetches).toEqual(["GET /api/drafts/d_000"]);
  expect(tab.api.C().text).toBe("Start of d_000, and all the rest of it.");

  // Read again, as after one is closed, the list keeps the pages that were on show.
  await tab.api.loadList();
  expect(listed()).toEqual(ids);
  expect(more()).toBeNull();
});
