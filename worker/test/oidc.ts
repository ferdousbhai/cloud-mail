/**
 * Stand-ins for the two OpenID Connect providers the web client signs in with (src/signin.ts), Cloudflare and Google:
 * each with an RSA key of its own, and its discovery document, keys, token endpoint and revocation endpoint answered
 * through a wrapped global fetch. Nothing reaches the network.
 *
 * A test follows a sign-in as a browser would: `/auth/login` sends it to the provider's authorization endpoint, which
 * `authorize` plays, giving back the callback URL with a code; the Worker trades the code at the token endpoint, which
 * checks the PKCE verifier, the client and the redirect URL, and answers with an id_token for the claims given.
 */
import type { ProviderName } from "../src/signin";

function b64url(bytes: Uint8Array | string): string {
  const raw = typeof bytes === "string" ? new TextEncoder().encode(bytes) : bytes;
  return btoa(String.fromCharCode(...raw)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

async function rsaKey() {
  return (await crypto.subtle.generateKey(
    { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" },
    true,
    ["sign", "verify"],
  )) as CryptoKeyPair;
}

export const ENDPOINTS = {
  cloudflare: {
    discovery: "https://dash.cloudflare.com/.well-known/openid-configuration",
    issuer: "https://dash.cloudflare.com",
    authorize: "https://dash.cloudflare.com/oauth2/auth",
    token: "https://dash.cloudflare.com/oauth2/token",
    jwks: "https://dash.cloudflare.com/.well-known/jwks.json",
    revoke: "https://dash.cloudflare.com/oauth2/revoke",
  },
  google: {
    discovery: "https://accounts.google.com/.well-known/openid-configuration",
    issuer: "https://accounts.google.com",
    authorize: "https://accounts.google.com/o/oauth2/v2/auth",
    token: "https://oauth2.googleapis.com/token",
    jwks: "https://www.googleapis.com/oauth2/v3/certs",
    revoke: "https://oauth2.googleapis.com/revoke",
  },
} as const;

export interface SignOpts {
  /** Signs with this key instead of the provider's own. */
  key?: CryptoKey;
  kid?: string;
  alg?: string;
}

interface Grant {
  provider: ProviderName;
  clientId: string;
  redirectUri: string;
  challenge: string;
  claims: Record<string, unknown>;
  opts: SignOpts;
}

export interface Providers {
  /** An id_token from `provider`: its issuer, `aud`, a subject, issued now for an hour, then `claims` (undefined drops one). */
  token(provider: ProviderName, claims: Record<string, unknown>, opts?: SignOpts): Promise<string>;
  /**
   * Plays the provider's authorization endpoint for the redirect `/auth/login` gave: the person signs in and the
   * provider sends them back. The callback URL, with a code worth an id_token for `claims` (on top of the nonce and
   * audience asked for).
   */
  authorize(location: string, claims: Record<string, unknown>, opts?: SignOpts): string;
  /** A key no provider published. */
  stranger: CryptoKey;
  /** Every request the Worker made to a provider: its URL and form body. */
  calls: { url: string; body: URLSearchParams }[];
  /** The client secret the Google stand-in wants with a code. */
  googleSecret: string;
  /** Puts the original fetch back. */
  restore(): void;
}

export async function providers(): Promise<Providers> {
  const own = { cloudflare: await rsaKey(), google: await rsaKey() };
  const stranger = (await rsaKey()).privateKey;
  const jwks: Record<string, unknown> = {};
  for (const name of ["cloudflare", "google"] as const) {
    const jwk = (await crypto.subtle.exportKey("jwk", own[name].publicKey)) as JsonWebKey;
    jwks[ENDPOINTS[name].jwks] = { keys: [{ kid: `${name}-1`, kty: "RSA", alg: "RS256", use: "sig", e: jwk.e, n: jwk.n }] };
  }
  const grants = new Map<string, Grant>();
  const calls: Providers["calls"] = [];
  const out: Providers = {
    stranger,
    calls,
    googleSecret: "google-secret",
    restore: () => void (globalThis.fetch = original),
    async token(provider, claims, opts = {}) {
      const now = Math.floor(Date.now() / 1000);
      const header = b64url(JSON.stringify({ alg: opts.alg ?? "RS256", kid: opts.kid ?? `${provider}-1`, typ: "JWT" }));
      const all: Record<string, unknown> = { iss: ENDPOINTS[provider].issuer, sub: crypto.randomUUID(), iat: now, exp: now + 3600, ...claims };
      for (const [k, v] of Object.entries(all)) if (v === undefined) delete all[k];
      const body = b64url(JSON.stringify(all));
      const signature = await crypto.subtle.sign("RSASSA-PKCS1-v1_5", opts.key ?? own[provider].privateKey, new TextEncoder().encode(`${header}.${body}`));
      return `${header}.${body}.${b64url(new Uint8Array(signature))}`;
    },
    authorize(location, claims, opts = {}) {
      const to = new URL(location);
      const provider = (Object.keys(ENDPOINTS) as ProviderName[]).find((p) => `${to.origin}${to.pathname}` === ENDPOINTS[p].authorize);
      if (!provider) throw new Error(`not an authorization endpoint: ${location}`);
      const q = to.searchParams;
      if (q.get("response_type") !== "code" || q.get("code_challenge_method") !== "S256") throw new Error(`not a PKCE code request: ${location}`);
      const code = crypto.randomUUID();
      grants.set(code, {
        provider,
        clientId: q.get("client_id") ?? "",
        redirectUri: q.get("redirect_uri") ?? "",
        challenge: q.get("code_challenge") ?? "",
        claims: { aud: q.get("client_id"), nonce: q.get("nonce"), ...claims },
        opts,
      });
      const back = new URL(q.get("redirect_uri") ?? "");
      back.searchParams.set("code", code);
      back.searchParams.set("state", q.get("state") ?? "");
      return back.toString();
    },
  };

  const original = globalThis.fetch;
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const provider = (Object.keys(ENDPOINTS) as ProviderName[]).find((p) => Object.values(ENDPOINTS[p]).includes(url as never));
    if (!provider) return original(input, init);
    const e = ENDPOINTS[provider];
    const body = new URLSearchParams(init?.body ? String(init.body) : "");
    calls.push({ url, body });
    if (url === e.discovery) {
      return Response.json({ issuer: e.issuer, authorization_endpoint: e.authorize, token_endpoint: e.token, jwks_uri: e.jwks, revocation_endpoint: e.revoke });
    }
    if (url === e.jwks) return Response.json(jwks[url]);
    if (url === e.revoke) return new Response(null, { status: 200 });
    // The token endpoint: the code, once, for the client it was given to, with the verifier its challenge was made of.
    const grant = grants.get(body.get("code") ?? "");
    grants.delete(body.get("code") ?? "");
    const verifier = body.get("code_verifier") ?? "";
    const challenge = b64url(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier))));
    const secretOk = provider === "google" ? body.get("client_secret") === out.googleSecret : !body.has("client_secret");
    if (
      !grant ||
      grant.provider !== provider ||
      body.get("grant_type") !== "authorization_code" ||
      body.get("client_id") !== grant.clientId ||
      body.get("redirect_uri") !== grant.redirectUri ||
      challenge !== grant.challenge ||
      !secretOk
    ) {
      return Response.json({ error: "invalid_grant" }, { status: 400 });
    }
    return Response.json({ access_token: `access-${crypto.randomUUID()}`, token_type: "bearer", id_token: await out.token(provider, grant.claims, grant.opts) });
  }) as typeof fetch;
  return out;
}
