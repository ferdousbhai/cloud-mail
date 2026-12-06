import { mock } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

// Stand-ins for what workerd gives the worker and Bun lacks, enough for src/watchers.ts: the Durable Object base
// class, WebSocketPair (two ends; what one end sends, the other has received), the auto-response pair, and a
// Response that keeps the `webSocket` of a 101. Loaded before every test file (bunfig.toml).

class DurableObject<E> {
  constructor(
    protected ctx: DurableObjectState,
    protected env: E,
  ) {}
}
mock.module("cloudflare:workers", () => ({ DurableObject }));

// The migrations Vite's import.meta.glob bundles (src/migrations.ts), read from the folder as the build would.
const migrations = join(import.meta.dir, "..", "migrations");
mock.module("../src/migrations", () => ({
  MIGRATIONS: Object.fromEntries(
    readdirSync(migrations)
      .filter((f) => f.endsWith(".sql"))
      .map((f) => [`../migrations/${f}`, readFileSync(join(migrations, f), "utf8")]),
  ),
}));

/** One end of a WebSocketPair. */
export class FakeSocket {
  peer!: FakeSocket;
  /** What the other end sent. */
  received: string[] = [];
  /** The close code this end was closed with, by either side. */
  closed: number | null = null;
  send(data: string) {
    if (this.closed !== null) throw new TypeError("closed");
    this.peer.received.push(data);
  }
  close(code = 1000) {
    this.closed ??= code;
    this.peer.closed ??= code;
  }
}

class WebSocketPair {
  0: FakeSocket;
  1: FakeSocket;
  constructor() {
    const [a, b] = [new FakeSocket(), new FakeSocket()];
    a.peer = b;
    b.peer = a;
    this[0] = a;
    this[1] = b;
  }
}

class WebSocketRequestResponsePair {
  constructor(
    readonly request: string,
    readonly response: string,
  ) {}
}

const BaseResponse = globalThis.Response;
class Response extends BaseResponse {
  readonly webSocket: unknown;
  constructor(body?: BodyInit | null, init?: ResponseInit & { webSocket?: unknown }) {
    super(body, init);
    this.webSocket = init?.webSocket ?? null;
  }
}

Object.assign(globalThis, { WebSocketPair, WebSocketRequestResponsePair, Response });
