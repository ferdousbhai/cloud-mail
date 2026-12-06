/**
 * Cloudflare Access in front of the web client. Access signs in whoever its policy lets through and hands the Worker
 * a JWT in the `Cf-Access-Jwt-Assertion` header; the Worker trusts nothing until it has checked that token itself:
 * an RS256 signature by one of the team's current keys (`<team>/cdn-cgi/access/certs`, matched by `kid`), the
 * issuer, this application's AUD tag, and the token's time window
 * (developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/authorization-cookie/validating-json/).
 */

export interface AccessConfig {
  /** `https://<team>.cloudflareaccess.com`, the tokens' issuer. */
  teamDomain: string;
  /** The Access application's AUD tag. */
  aud: string;
}

export interface AccessIdentity {
  email: string;
}

interface Jwk {
  kid: string;
  kty: string;
  alg?: string;
  n: string;
  e: string;
}

// The keys, per team, for a while: Access rotates them every six weeks and keeps the old one valid for seven days,
// so a token signed by a key we have not seen makes us read them again (at most once a minute).
const KEYS_TTL_MS = 60 * 60 * 1000;
const REFETCH_MS = 60 * 1000;
const keyCache = new Map<string, { at: number; keys: Map<string, CryptoKey> }>();

/** Forgets every key read so far (tests). */
export function clearAccessKeys() {
  keyCache.clear();
}

function b64urlBytes(s: string): Uint8Array {
  const b64 = s.replace(/-/g, "+").replace(/_/g, "/") + "===".slice((s.length + 3) % 4);
  return Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
}

function b64urlJson(s: string): Record<string, unknown> | null {
  try {
    const v = JSON.parse(new TextDecoder().decode(b64urlBytes(s)));
    return v && typeof v === "object" && !Array.isArray(v) ? v : null;
  } catch {
    return null;
  }
}

async function readKeys(teamDomain: string): Promise<Map<string, CryptoKey>> {
  const res = await fetch(`${teamDomain}/cdn-cgi/access/certs`);
  if (!res.ok) throw new Error(`Access certs answered ${res.status}`);
  const body = (await res.json()) as { keys?: Jwk[] };
  const keys = new Map<string, CryptoKey>();
  for (const k of body.keys ?? []) {
    if (k.kty !== "RSA" || (k.alg && k.alg !== "RS256") || !k.kid) continue;
    const key = await crypto.subtle.importKey("jwk", { kty: "RSA", n: k.n, e: k.e, alg: "RS256", ext: true }, { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }, false, [
      "verify",
    ]);
    keys.set(k.kid, key);
  }
  return keys;
}

async function keyFor(teamDomain: string, kid: string): Promise<CryptoKey | null> {
  const now = Date.now();
  let cached = keyCache.get(teamDomain);
  if (!cached || now - cached.at > KEYS_TTL_MS || (!cached.keys.has(kid) && now - cached.at > REFETCH_MS)) {
    cached = { at: now, keys: await readKeys(teamDomain) };
    keyCache.set(teamDomain, cached);
  }
  return cached.keys.get(kid) ?? null;
}

/** The team domain as Access writes it in `iss`: https, no path, no trailing slash. */
export function normalizeTeamDomain(team: string): string {
  const t = team.trim().replace(/\/+$/, "");
  return t.startsWith("https://") ? t : `https://${t.replace(/^http:\/\//, "")}`;
}

/** The person a request's Access token names, or why it names nobody. */
export async function verifyAccess(req: Request, config: AccessConfig): Promise<AccessIdentity | string> {
  const token = req.headers.get("cf-access-jwt-assertion");
  if (!token) return "no Access token";
  const parts = token.split(".");
  if (parts.length !== 3) return "malformed token";
  const header = b64urlJson(parts[0]);
  const claims = b64urlJson(parts[1]);
  if (!header || !claims) return "malformed token";
  if (header.alg !== "RS256" || typeof header.kid !== "string") return "unexpected token algorithm";

  const teamDomain = normalizeTeamDomain(config.teamDomain);
  let key: CryptoKey | null;
  try {
    key = await keyFor(teamDomain, header.kid);
  } catch (err) {
    console.error("Access keys", err);
    return "couldn't read Access keys";
  }
  if (!key) return "unknown signing key";
  let signature: Uint8Array;
  try {
    signature = b64urlBytes(parts[2]);
  } catch {
    return "malformed token";
  }
  const signed = new TextEncoder().encode(`${parts[0]}.${parts[1]}`);
  if (!(await crypto.subtle.verify("RSASSA-PKCS1-v1_5", key, signature, signed))) return "bad signature";

  if (claims.iss !== teamDomain) return "wrong issuer";
  const aud = Array.isArray(claims.aud) ? claims.aud : [claims.aud];
  if (!config.aud || !aud.includes(config.aud)) return "wrong audience";
  const now = Date.now() / 1000;
  // A minute of leeway for clocks.
  if (typeof claims.exp !== "number" || claims.exp < now - 60) return "expired token";
  if (typeof claims.nbf === "number" && claims.nbf > now + 60) return "token not valid yet";
  // An application token names a person; a service token (no email) or an org token is not someone's mail.
  if (claims.type !== undefined && claims.type !== "app") return "not an application token";
  if (typeof claims.email !== "string" || !claims.email.includes("@")) return "no email in token";
  return { email: claims.email.trim().toLowerCase() };
}
