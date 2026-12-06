import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { bindings, defineConfig, exports } from "cf/config";

// One Cloudmail install: its worker, D1 database, R2 bucket and Cloudflare account. `cloudmail setup`
// creates them and writes their names and IDs to install.json (not committed). Without install.json
// (a checkout, CI) these defaults stand in, which is enough for `cf workers types`. D1 migrations
// apply to the remote database.
type Install = { name: string; accountId?: string; database: { name: string; id?: string }; bucket: string };
const defaults: Install = { name: "cloudmail", database: { name: "cloudmail" }, bucket: "cloudmail" };

function install(): Install {
	try {
		return JSON.parse(readFileSync(join(dirname(fileURLToPath(import.meta.url)), "install.json"), "utf8"));
	} catch {
		return defaults;
	}
}

const { name, accountId, database, bucket } = install();

export default defineConfig({
	accountId,
	worker: {
		name,
		compatibilityDate: "2026-09-01",
		entrypoint: "src/index.ts",
		// This API uses workers.dev as its primary endpoint, but old versions must not remain public.
		workersDev: true,
		previewUrls: false,
		// Invitation credentials occur in paths, including metadata attached to error logs.
		observability: { enabled: false, redactQueryString: true, logs: { enabled: false, invocationLogs: false }, traces: { enabled: false } },
		env: {
			// Migrations live in migrations/; setup applies them with `cf d1 migrations apply <id>`.
			DB: bindings.d1(database),
			BUCKET: bindings.r2({ name: bucket }),
			EMAIL: bindings.sendEmail({}),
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
