/**
 * A stand-in Cloudflare Access team for tests and the web client's local preview: an RSA key of its own, its keys
 * answered at `<team>/cdn-cgi/access/certs` (through a wrapped global fetch), and tokens signed as Access signs them.
 */
export const TEAM = "https://cloudmail-test.cloudflareaccess.com";
export const AUD = "aud-0123456789abcdef";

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

export interface AccessTeam {
  /** A token for `email` (or any claims), signed by the team's key unless `key` says otherwise. */
  token(claims: Record<string, unknown>, opts?: { key?: CryptoKey; kid?: string }): Promise<string>;
  /** A key the team never published. */
  stranger: CryptoKey;
  /** Puts the original fetch back. */
  restore(): void;
}

export async function accessTeam(team = TEAM): Promise<AccessTeam> {
  const own = await rsaKey();
  const stranger = (await rsaKey()).privateKey;
  const jwk = (await crypto.subtle.exportKey("jwk", own.publicKey)) as JsonWebKey;
  const certs = { keys: [{ kid: "k1", kty: "RSA", alg: "RS256", use: "sig", e: jwk.e, n: jwk.n }], public_cert: { kid: "k1", cert: "" }, public_certs: [] };
  const original = globalThis.fetch;
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    if (url === `${team}/cdn-cgi/access/certs`) return Response.json(certs);
    return original(input, init);
  }) as typeof fetch;
  return {
    stranger,
    restore: () => void (globalThis.fetch = original),
    async token(claims, opts = {}) {
      const now = Math.floor(Date.now() / 1000);
      const header = b64url(JSON.stringify({ alg: "RS256", kid: opts.kid ?? "k1", typ: "JWT" }));
      const body = b64url(JSON.stringify({ aud: [AUD], iss: team, iat: now, nbf: now, exp: now + 3600, type: "app", sub: crypto.randomUUID(), ...claims }));
      const signature = await crypto.subtle.sign("RSASSA-PKCS1-v1_5", opts.key ?? own.privateKey, new TextEncoder().encode(`${header}.${body}`));
      return `${header}.${body}.${b64url(new Uint8Array(signature))}`;
    },
  };
}
