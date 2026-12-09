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

// WEB_ACCESS is a Worker secret too, set by the browser's first-run setup (firstrun.ts) instead of the WEB_HOST setting
// that `cloudmail web enable` deploys: JSON {host} (named when Cloudflare Access stood in front of the web client, whose
// settings older ones also hold). Absent otherwise.
// GOOGLE_CLIENT_SECRET is the secret of the Google OAuth client people sign in to the web client with (signin.ts), set by
// `cloudmail web google`, which reads it from stdin. Absent when nobody signs in with Google.
interface Env {
  WEB_ACCESS?: string;
  GOOGLE_CLIENT_SECRET?: string;
}
