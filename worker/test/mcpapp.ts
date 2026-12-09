/**
 * A stand-in MCP app (claude.ai's custom connector, say) for the tests of src/oauth.ts and src/mcp.ts: it registers
 * itself, sends a signed-in browser through the consent page, trades the code for tokens and calls /mcp, all through
 * the Worker's own fetch handler on the web client's host.
 */
import { expect } from "bun:test";
import worker from "../src/index";
import { b64url, createSession, random, sha256 } from "../src/signin";
import { watchers } from "./support";

export const HOST = "mail.example.org";
export const ORIGIN = `https://${HOST}`;
export const REDIRECT = "https://app.example.net/oauth/callback";

export function context(): ExecutionContext {
  return { waitUntil() {}, passThroughOnException() {}, exports: { Watchers: watchers() } } as unknown as ExecutionContext;
}

/** A request to the web client's host. */
export function call(env: Env, method: string, path: string, init: { headers?: Record<string, string>; body?: string } = {}) {
  return worker.fetch(new Request(`${ORIGIN}${path}`, { method, headers: init.headers, body: init.body }), env, context());
}

/** A browser signed in as `userId` (by Google as `email`, which the test has let in), as its cookie. */
export async function browser(env: Env, userId: string, email: string): Promise<string> {
  return (await createSession(env, userId, "google", email)).split(";")[0];
}

export async function register(env: Env, meta: Record<string, unknown> = {}) {
  const res = await call(env, "POST", "/oauth/register", {
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ client_name: "Test App", redirect_uris: [REDIRECT], grant_types: ["authorization_code", "refresh_token"], token_endpoint_auth_method: "none", ...meta }),
  });
  return { status: res.status, body: (await res.json()) as Record<string, string> };
}

export async function pkce() {
  const verifier = random(48);
  return { verifier, challenge: b64url(await sha256(verifier)) };
}

/** The authorization request's path, with the app's usual parameters and any of `extra` (null leaves one out). */
export function authorizePath(clientId: string, challenge: string, extra: Record<string, string | null> = {}): string {
  const params: Record<string, string | null> = {
    response_type: "code",
    client_id: clientId,
    redirect_uri: REDIRECT,
    code_challenge: challenge,
    code_challenge_method: "S256",
    state: "st-1",
    scope: "mail",
    resource: `${ORIGIN}/mcp`,
    ...extra,
  };
  const q = new URLSearchParams(Object.entries(params).filter(([, v]) => v !== null) as [string, string][]);
  return `/oauth/authorize?${q}`;
}

/** The consent page for a signed-in browser, and the signed request its form carries. */
export async function consentPage(env: Env, cookie: string, path: string) {
  const res = await call(env, "GET", path, { headers: { cookie } });
  const html = await res.text();
  return { res, html, request: html.match(/name="request" value="([^"]+)"/)?.[1] ?? "" };
}

/** The browser's answer on the consent page; where it is sent then. */
export async function decide(env: Env, cookie: string, request: string, decision = "allow"): Promise<URL> {
  const res = await call(env, "POST", "/oauth/authorize", {
    headers: { cookie, "content-type": "application/x-www-form-urlencoded", origin: ORIGIN, "sec-fetch-site": "same-origin" },
    body: new URLSearchParams({ request, decision }).toString(),
  });
  expect(res.status).toBe(303);
  return new URL(res.headers.get("location")!);
}

export async function tokenRequest(env: Env, params: Record<string, string>, headers: Record<string, string> = {}) {
  const res = await call(env, "POST", "/oauth/token", {
    headers: { "content-type": "application/x-www-form-urlencoded", ...headers },
    body: new URLSearchParams(params).toString(),
  });
  return { status: res.status, headers: res.headers, body: (await res.json()) as Record<string, string> };
}

/** An app through the whole flow for the browser `cookie`: its client_id, and the tokens it got. */
export async function connect(env: Env, cookie: string) {
  const app = await register(env);
  const clientId = app.body.client_id;
  const { verifier, challenge } = await pkce();
  const { request } = await consentPage(env, cookie, authorizePath(clientId, challenge));
  const back = await decide(env, cookie, request);
  const got = await tokenRequest(env, {
    grant_type: "authorization_code",
    code: back.searchParams.get("code")!,
    redirect_uri: REDIRECT,
    client_id: clientId,
    code_verifier: verifier,
    resource: `${ORIGIN}/mcp`,
  });
  expect(got.status).toBe(200);
  return { clientId, access: got.body.access_token, refresh: got.body.refresh_token };
}

/** One JSON-RPC message (or a batch) to /mcp, with a bearer token when given. */
export function mcp(env: Env, token: string | null, body: unknown, headers: Record<string, string> = {}) {
  return call(env, "POST", "/mcp", {
    headers: {
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
      ...(token ? { authorization: `Bearer ${token}` } : {}),
      ...headers,
    },
    body: typeof body === "string" ? body : JSON.stringify(body),
  });
}

let ids = 0;

/** A tool called through /mcp: whether it failed, its text, and that text read as JSON when it didn't. */
export async function tool(env: Env, token: string, name: string, args: Record<string, unknown> = {}) {
  const res = await mcp(env, token, { jsonrpc: "2.0", id: ++ids, method: "tools/call", params: { name, arguments: args } });
  expect(res.status).toBe(200);
  const body = (await res.json()) as { result: { content: { type: string; text: string }[]; isError?: boolean } };
  const text = body.result.content[0].text;
  const isError = !!body.result.isError;
  return { isError, text, data: (isError ? null : JSON.parse(text)) as any };
}
