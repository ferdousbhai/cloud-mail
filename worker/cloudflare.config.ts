import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { bindings, defineConfig, exports } from "cf/config";

// One Cloudmail install: its worker, D1 database, R2 bucket and Cloudflare account. `cloudmail setup`
// creates them and writes their names and IDs to install.json (not committed). Without install.json
// (a checkout, CI) these defaults stand in, which is enough for `cf workers types`. D1 migrations
// apply to the remote database. `web` is the web client's host and its Cloudflare Access application, written by
// `cloudmail web enable`; without it the web client is off.
type Web = { host: string; teamDomain: string; aud: string };
type Install = { name: string; accountId?: string; database: { name: string; id?: string }; bucket: string; web?: Web };
const defaults: Install = { name: "cloudmail", database: { name: "cloudmail" }, bucket: "cloudmail" };

function install(): Install {
	try {
		return JSON.parse(readFileSync(join(dirname(fileURLToPath(import.meta.url)), "install.json"), "utf8"));
	} catch {
		return defaults;
	}
}

const { name, accountId, database, bucket, web } = install();

export default defineConfig({
	accountId,
	worker: {
		name,
		compatibilityDate: "2026-09-01",
		entrypoint: "src/index.ts",
		// This API uses workers.dev as its primary endpoint, but old versions must not remain public.
		workersDev: true,
		previewUrls: false,
		// The web client's host, served by this Worker (Access stands in front of it).
		domains: web ? [web.host] : undefined,
		// Invitation credentials occur in paths, including metadata attached to error logs.
		observability: { enabled: false, redactQueryString: true, logs: { enabled: false, invocationLogs: false }, traces: { enabled: false } },
		env: {
			// Migrations live in migrations/; setup applies them with `cf d1 migrations apply <id>`.
			DB: bindings.d1(database),
			BUCKET: bindings.r2({ name: bucket }),
			EMAIL: bindings.sendEmail({}),
			// The web client (src/web.ts): its host, and the Access application whose tokens it takes. Empty is off.
			WEB_HOST: bindings.text<string>(web?.host ?? ""),
			ACCESS_TEAM_DOMAIN: bindings.text<string>(web?.teamDomain ?? ""),
			ACCESS_AUD: bindings.text<string>(web?.aud ?? ""),
			// Secret: API_TOKEN, set by `cloudmail setup` (cf workers secrets update) after the first
			// deploy. Not declared here: cf deploy keeps a Worker's existing secrets.
		},
		// Each user's open `cloudmail watch` connections (src/watchers.ts), a Durable Object class on SQLite storage (the
		// only kind the Workers Free plan has). The worker reaches it as ctx.exports.Watchers, so no binding names it. A
		// deploy (`cloudmail setup`, run again) creates its namespace the first time; nothing else is applied by hand.
		exports: {
			Watchers: exports.durableObject({ storage: "sqlite" }),
		},
	},
});
