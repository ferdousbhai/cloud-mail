/**
 * What `cloudmail setup` and `cloudmail web enable` do on Cloudflare, done by the Worker itself for someone who set it
 * up from a browser (firstrun.ts), with the Cloudflare sign-in they just gave it: the account that owns this Worker,
 * the domain's Email Routing and the rule that hands the address to this Worker, sending from the domain, and the web
 * client at mail.<domain> behind a Cloudflare Access application. The same calls the cf commands in
 * crates/cloudmail/src/setup.rs and web.rs make (`cf schema <command>` names each one's path), and the same names:
 * running `cloudmail setup` or `cloudmail web enable` later finds what this made. Every step looks before it changes
 * anything, so running it again is safe. A step that needs the person (a domain not on Cloudflare yet, no Zero Trust
 * team) stops the run and says what to do; sending is the one that may fail and leave the rest standing.
 */

export const POLICY_NAME = "Cloudmail web sign-in";
export const APP_NAME = "Cloudmail";

/** A Cloudflare API answer, its envelope unwrapped. */
export interface CfAnswer {
  ok: boolean;
  status: number;
  // biome-ignore lint: the API's results are JSON of many shapes.
  result: any;
  /** The API's error messages, joined. */
  errors: string;
}

/** A call to the Cloudflare API (api.cloudflare.com/client/v4) as the person who signed in. */
export type CfApi = (method: string, path: string, body?: unknown) => Promise<CfAnswer>;

export function cfApi(accessToken: string, fetcher: typeof fetch = fetch): CfApi {
  return async (method, path, body) => {
    const res = await fetcher(`https://api.cloudflare.com/client/v4${path}`, {
      method,
      headers: { authorization: `Bearer ${accessToken}`, ...(body === undefined ? {} : { "content-type": "application/json" }) },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const envelope = (await res.json().catch(() => null)) as { success?: boolean; result?: unknown; errors?: { message?: string }[] } | null;
    const ok = res.ok && envelope?.success !== false;
    const errors = (envelope?.errors ?? []).map((e) => e.message ?? "").filter(Boolean).join("; ") || (ok ? "" : `HTTP ${res.status}`);
    return { ok, status: res.status, result: envelope?.result ?? null, errors };
  };
}

export interface Plan {
  /** The address mail comes to, e.g. you@example.com. */
  address: string;
  /** An address the person reads today, which Cloudflare Access sends its sign-in codes to. */
  signIn: string;
  /** The web client's host, mail.<domain>. */
  host: string;
  /** This Worker's name and its account's workers.dev subdomain: `<worker>.<subdomain>.workers.dev`. */
  worker: string;
  subdomain: string;
}

export interface Step {
  step: string;
  /** done: changed now; exists: already so; blocked: stopped here, the person has something to do; warning: not done, the rest goes on. */
  status: "done" | "exists" | "blocked" | "warning";
  detail?: string;
  link?: string;
}

export interface WebAccess {
  host: string;
  teamDomain: string;
  aud: string;
}

export interface Outcome {
  steps: Step[];
  /** Every step that matters went through: the Worker can be handed its admin. */
  complete: boolean;
  accountId?: string;
  web?: WebAccess;
}

class Blocked extends Error {}

export function domainOf(address: string): string {
  return address.slice(address.lastIndexOf("@") + 1);
}

export async function provision(api: CfApi, plan: Plan): Promise<Outcome> {
  const steps: Step[] = [];
  const out: Outcome = { steps, complete: false };
  // A step the person has to do something about: said, and the run stops there.
  function stop(s: Omit<Step, "status">): never {
    steps.push({ ...s, status: "blocked" });
    throw new Blocked(s.detail);
  }
  const must = (answer: CfAnswer, step: string): CfAnswer => {
    if (!answer.ok) stop({ step, detail: `Cloudflare said: ${answer.errors}` });
    return answer;
  };
  const domain = domainOf(plan.address);
  try {
    // 1. The account this Worker runs on: the one whose workers.dev subdomain is in this page's address. Nothing
    // below touches an account the Worker isn't on, so signing in to another one changes nothing.
    const accounts = must(await api("GET", "/accounts?per_page=50"), "find your account").result ?? [];
    for (const a of accounts as { id: string; name: string }[]) {
      const sub = await api("GET", `/accounts/${a.id}/workers/subdomain`);
      if (sub.ok && String(sub.result?.subdomain ?? "").toLowerCase() === plan.subdomain) {
        out.accountId = a.id;
        steps.push({ step: "account", status: "exists", detail: a.name });
        break;
      }
    }
    if (!out.accountId) {
      stop({
        step: "account",
        detail: `None of the Cloudflare accounts you signed in to runs ${plan.worker}.${plan.subdomain}.workers.dev. Sign in with the account this Worker is on.`,
      });
    }
    const acct = out.accountId as string;

    // 2. The domain, on that account and active.
    const zones = must(await api("GET", `/zones?name=${encodeURIComponent(domain)}&account.id=${acct}`), `find ${domain}`).result ?? [];
    const zone = (zones as { id: string; status: string; name_servers?: string[] }[])[0];
    if (!zone) {
      stop({
        step: `domain ${domain}`,
        detail: `${domain} isn't on this Cloudflare account yet. Add it, point its nameservers at Cloudflare, then run setup again.`,
        link: `https://dash.cloudflare.com/${acct}/add-site`,
      });
    }
    if (zone.status !== "active") {
      stop({
        step: `domain ${domain}`,
        detail: `${domain} is waiting for its nameservers${zone.name_servers?.length ? ` (${zone.name_servers.join(", ")})` : ""}. Set them where you registered it, then run setup again once Cloudflare says it's active.`,
        link: `https://dash.cloudflare.com/${acct}/${domain}`,
      });
    }
    steps.push({ step: `domain ${domain}`, status: "exists" });

    // 3. Email Routing on the domain (it writes the domain's MX records; the setup page asked first when they pointed
    // somewhere else).
    const routing = await api("GET", `/zones/${zone.id}/email/routing`);
    if (routing.ok && routing.result?.enabled === true) {
      steps.push({ step: `Email Routing for ${domain}`, status: "exists" });
    } else {
      must(await api("POST", `/zones/${zone.id}/email/routing/dns`, { name: domain }), `Email Routing for ${domain}`);
      steps.push({ step: `Email Routing for ${domain}`, status: "done" });
    }

    // 4. The address to this Worker: a rule of its own, as `cloudmail setup` makes.
    const rules = must(await api("GET", `/zones/${zone.id}/email/routing/rules?per_page=50`), `route ${plan.address}`).result ?? [];
    const rule = (rules as { id: string; matchers?: { field?: string; value?: string }[]; actions?: { type?: string; value?: string[] }[] }[]).find(
      (r) => r.matchers?.[0]?.field === "to" && r.matchers[0].value?.toLowerCase() === plan.address,
    );
    const action = rule?.actions?.[0];
    if (rule && action?.type === "worker" && action.value?.[0] === plan.worker) {
      steps.push({ step: `route ${plan.address}`, status: "exists" });
    } else if (rule) {
      stop({
        step: `route ${plan.address}`,
        detail: `A rule already sends ${plan.address} to ${action?.type ?? "?"} ${(action?.value ?? []).join(", ")}. Delete it under Email Routing, then run setup again.`,
        link: `https://dash.cloudflare.com/${acct}/${domain}/email/routing/routes`,
      });
    } else {
      must(
        await api("POST", `/zones/${zone.id}/email/routing/rules`, {
          matchers: [{ type: "literal", field: "to", value: plan.address }],
          actions: [{ type: "worker", value: [plan.worker] }],
          enabled: true,
        }),
        `route ${plan.address}`,
      );
      steps.push({ step: `route ${plan.address}`, status: "done" });
    }

    // 5. Sending from the domain. Without it mail still comes in, so a refusal (the account's plan, say) is said and
    // the rest goes on.
    const sending = await api("GET", `/zones/${zone.id}/email/sending/subdomains`);
    const on = sending.ok && (sending.result ?? []).some((s: { name?: string; enabled?: boolean }) => s.enabled && s.name?.toLowerCase() === domain);
    if (on) {
      steps.push({ step: `sending from ${domain}`, status: "exists" });
    } else {
      const made = await api("POST", `/zones/${zone.id}/email/sending/subdomains`, { name: domain });
      steps.push(
        made.ok
          ? { step: `sending from ${domain}`, status: "done" }
          : {
              step: `sending from ${domain}`,
              status: "warning",
              detail: `Cloudflare said: ${made.errors}. Mail comes in without it; turn on sending for ${domain} under Email Service in the dashboard.`,
              link: `https://dash.cloudflare.com/${acct}/${domain}`,
            },
      );
    }

    // 6. Cloudflare Access in front of the web client: the account's Zero Trust team, one reusable policy letting in
    // the two addresses, and a self-hosted application at the host.
    const org = await api("GET", `/accounts/${acct}/access/organizations`);
    const team = String(org.result?.auth_domain ?? "");
    if (!org.ok || !team) {
      stop({
        step: "Zero Trust team",
        detail: "Cloudflare Access needs a Zero Trust team on your account. Open Zero Trust once and choose a team name (it's free), then run setup again.",
        link: "https://one.dash.cloudflare.com/",
      });
    }
    steps.push({ step: "Zero Trust team", status: "exists", detail: team });

    const emails = [...new Set([plan.address, plan.signIn])].sort();
    const policyBody = { name: POLICY_NAME, decision: "allow", include: emails.map((email) => ({ email: { email } })) };
    const policies = must(await api("GET", `/accounts/${acct}/access/policies?per_page=50`), "Access policy").result ?? [];
    const policy = (policies as { id: string; name: string }[]).find((p) => p.name === POLICY_NAME);
    const savedPolicy = must(
      policy ? await api("PUT", `/accounts/${acct}/access/policies/${policy.id}`, policyBody) : await api("POST", `/accounts/${acct}/access/policies`, policyBody),
      "Access policy",
    );
    const policyId = String(savedPolicy.result?.id ?? policy?.id ?? "");
    steps.push({ step: "Access policy", status: policy ? "exists" : "done", detail: emails.join(", ") });

    const appBody = {
      name: APP_NAME,
      type: "self_hosted",
      domain: plan.host,
      session_duration: "24h",
      app_launcher_visible: true,
      policies: [{ id: policyId, precedence: 1 }],
    };
    const apps = must(await api("GET", `/accounts/${acct}/access/apps?per_page=50`), "Access application").result ?? [];
    const app = (apps as { id: string; domain?: string; aud?: string }[]).find((a) => a.domain?.toLowerCase() === plan.host);
    const savedApp = must(
      app ? await api("PUT", `/accounts/${acct}/access/apps/${app.id}`, appBody) : await api("POST", `/accounts/${acct}/access/apps`, appBody),
      "Access application",
    );
    const aud = String(savedApp.result?.aud ?? app?.aud ?? "");
    if (!aud) stop({ step: "Access application", detail: "Cloudflare didn't say the application's AUD tag. Run setup again." });
    steps.push({ step: "Access application", status: app ? "exists" : "done", detail: plan.host });

    // 7. The host on this Worker (Cloudflare adds its DNS record and certificate).
    must(
      await api("PUT", `/accounts/${acct}/workers/domains`, { hostname: plan.host, service: plan.worker, zone_id: zone.id, environment: "production" }),
      `web client at ${plan.host}`,
    );
    steps.push({ step: `web client at ${plan.host}`, status: "done" });

    out.web = { host: plan.host, teamDomain: `https://${team.replace(/^https?:\/\//, "")}`, aud };
    out.complete = true;
  } catch (err) {
    if (!(err instanceof Blocked)) throw err;
  }
  return out;
}

/** Sets a secret on this Worker (which deploys it, keeping the rest). */
export async function putSecret(api: CfApi, accountId: string, worker: string, name: string, text: string): Promise<CfAnswer> {
  return api("PUT", `/accounts/${accountId}/workers/scripts/${encodeURIComponent(worker)}/secrets`, { name, type: "secret_text", text });
}
