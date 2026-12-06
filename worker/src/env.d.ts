// API_TOKEN is a Worker secret. `cloudmail setup` sets it with
// `cf workers secrets update` after the first deploy. cloudflare.config.ts
// leaves it undeclared so `cf deploy` keeps the secret already on the Worker,
// and `cf workers types` therefore omits it from the generated Env.
interface Env {
  API_TOKEN: string;
}

// WATCHERS is the worker's own Durable Object class, which index.ts hands on from ctx.exports (cloudflare.config.ts
// declares the class; no binding names it).
interface Env {
  WATCHERS: DurableObjectNamespace<import("./watchers").Watchers>;
}

// WEB_ACCESS is a Worker secret too, set by the browser's first-run setup (firstrun.ts) instead of the WEB_HOST and
// ACCESS_* settings that `cloudmail web enable` deploys: JSON {host, teamDomain, aud}. Absent otherwise.
interface Env {
  WEB_ACCESS?: string;
}
