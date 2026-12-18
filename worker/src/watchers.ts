import { DurableObject } from "cloudflare:workers";

/**
 * The open `cloudmail watch` connections of one user: one object per user (`getByName(user id)`), so a notice
 * reaches only that user's own watchers. It holds WebSockets through the Hibernation API: an idle connection
 * keeps no object in memory and costs nothing, and a notice wakes the object only to write to its sockets.
 *
 * A notice says only that something changed (`{"event":"changed"}`); the watcher reads what with the API, under its
 * own token, as before. Each socket is tagged with the machine whose token opened it, so signing that machine out
 * (or the user) closes it.
 */
export class Watchers extends DurableObject<Env> {
  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    // A watcher's keep-alive is answered without waking the object.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  /** Takes the upgrade the Worker authenticated and forwarded; `machine` names the token that opened it. */
  async fetch(req: Request): Promise<Response> {
    const machine = new URL(req.url).searchParams.get("machine") ?? "";
    const [client, server] = Object.values(new WebSocketPair());
    this.ctx.acceptWebSocket(server, [machineTag(machine)]);
    return new Response(null, { status: 101, webSocket: client });
  }

  /** Tells every connected watcher that mail changed. */
  async notify(): Promise<number> {
    let sent = 0;
    for (const ws of this.ctx.getWebSockets()) {
      try {
        ws.send(NOTICE);
        sent++;
      } catch {
        // Closing, or gone: the runtime drops it.
      }
    }
    return sent;
  }

  /** Closes the sockets one machine opened, or (no machine) all of them: the token they rode on no longer works. */
  async disconnect(machine?: string): Promise<void> {
    for (const ws of this.ctx.getWebSockets(machine === undefined ? undefined : machineTag(machine))) {
      try {
        ws.close(4001, "signed out");
      } catch {
        // Already closing.
      }
    }
  }

  async webSocketMessage(): Promise<void> {
    // Watchers only listen; "ping" is answered by the auto-response above.
  }

  async webSocketClose(ws: WebSocket, code: number, reason: string): Promise<void> {
    try {
      // The reply to the watcher's close; harmless where the runtime has already sent it.
      ws.close(validCloseCode(code) ? code : 1000, validCloseCode(code) ? reason : undefined);
    } catch {
      // Already closed.
    }
  }
}

export const NOTICE = JSON.stringify({ event: "changed" });

/** The tag of sockets opened with a machine's token; the admin's API_TOKEN secret is the machine "". */
function machineTag(machine: string): string {
  return `machine:${machine}`.slice(0, 256);
}

function validCloseCode(code: number): boolean {
  return code >= 1000 && code < 5000 && ![1004, 1005, 1006, 1015].includes(code);
}

/** The user's object. */
function watchers(env: Env, userId: string) {
  return env.WATCHERS.getByName(userId);
}

/** Tells the user's connected watchers that their mail changed. Never fails the caller: mail is stored either way. */
export async function notifyWatchers(env: Env, userId: string): Promise<void> {
  try {
    await watchers(env, userId).notify();
  } catch (err) {
    console.error("could not notify watchers", err);
  }
}

/** Schedules watcher notification via `ctx.waitUntil` so HTTP responses never block on cross-DC Durable Object RPC. */
export function scheduleNotifyWatchers(env: Env, userId: string, ctx?: ExecutionContext): Promise<void> | void {
  const p = notifyWatchers(env, userId);
  if (ctx) {
    ctx.waitUntil(p);
    return;
  }
  return p;
}

/** Closes the user's watchers opened with one machine's token, or all of theirs. */
export async function disconnectWatchers(env: Env, userId: string, machine?: string): Promise<void> {
  try {
    await watchers(env, userId).disconnect(machine);
  } catch (err) {
    console.error("could not close watchers", err);
  }
}

/**
 * `GET /api/watch`, already authenticated: hands the WebSocket upgrade to the caller's own object. The machine whose
 * token opened it is set here, never taken from the request.
 */
export function openWatcher(env: Env, userId: string, machine: string | null, req: Request): Promise<Response> | Response {
  if (req.headers.get("upgrade")?.toLowerCase() !== "websocket") {
    return Response.json({ error: "expected a WebSocket upgrade" }, { status: 426 });
  }
  const to = new URL(req.url);
  to.search = "";
  to.searchParams.set("machine", machine ?? "");
  const headers = new Headers(req.headers);
  headers.delete("authorization");
  return watchers(env, userId).fetch(new Request(to, { method: "GET", headers }));
}
