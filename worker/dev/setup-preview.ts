/**
 * The first-run setup's pages (src/firstrun.ts) with made-up data, written as HTML files for a headless browser to
 * draw: `bun --preload ./test/runtime.ts dev/setup-preview.ts <dir>`. Nothing here touches a Cloudflare account.
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { resultPage, setupPage } from "../src/firstrun";
import type { Plan } from "../src/provision";

const dir = process.argv[2] ?? "setup-preview";
mkdirSync(dir, { recursive: true });

const plan: Plan = { address: "alex@example.com", signIn: "alex.rivera@gmail.com", host: "mail.example.com", worker: "cloudmail", subdomain: "alex" };
const pages: Record<string, Response> = {
  "1-setup": setupPage({}),
  "2-move-mail": setupPage({ address: plan.address, signIn: plan.signIn, moveFrom: "aspmx.l.google.com, alt1.aspmx.l.google.com" }),
  "3-almost": resultPage(plan, {
    complete: false,
    steps: [
      { step: "account", status: "exists", detail: "Alex's account" },
      { step: "domain example.com", status: "exists" },
      { step: "Email Routing for example.com", status: "done" },
      { step: "route alex@example.com", status: "done" },
      { step: "sending from example.com", status: "done" },
      {
        step: "Zero Trust team",
        status: "blocked",
        detail: "Cloudflare Access needs a Zero Trust team on your account. Open Zero Trust once and choose a team name (it's free), then run setup again.",
        link: "https://one.dash.cloudflare.com/",
      },
    ],
  }),
  "4-ready": resultPage(plan, {
    complete: true,
    adminKey: "3f9a1c7e5b2d4086a1e9c3b5d7f20416e8a4c6b2d0f9e7a5c3b1d9f7e5a3c1b0",
    steps: [
      { step: "account", status: "exists", detail: "Alex's account" },
      { step: "domain example.com", status: "exists" },
      { step: "Email Routing for example.com", status: "done" },
      { step: "route alex@example.com", status: "done" },
      { step: "sending from example.com", status: "warning", detail: "Cloudflare said: Email Sending is not enabled for this account. Mail comes in without it; turn on sending for example.com under Email Service in the dashboard." },
      { step: "Zero Trust team", status: "exists", detail: "alex.cloudflareaccess.com" },
      { step: "Access policy", status: "done", detail: "alex.rivera@gmail.com, alex@example.com" },
      { step: "Access application", status: "done", detail: "mail.example.com" },
      { step: "web client at mail.example.com", status: "done" },
      { step: "mailbox alex@example.com", status: "done", detail: "alex.rivera@gmail.com also signs in" },
      { step: "admin key", status: "done" },
    ],
  }),
};
for (const [name, res] of Object.entries(pages)) {
  writeFileSync(join(dir, `${name}.html`), await res.text());
  console.log(join(dir, `${name}.html`));
}
