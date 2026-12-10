// Cloudmail's service worker keeps the app's own files, so the window opens without a network. It never keeps mail:
// nothing under /api/ is cached, and the page itself is fetched fresh when the network answers.
const SHELL = "cloudmail-shell-v4";
const FILES = ["/", "/icon.svg", "/manifest.webmanifest"];

self.addEventListener("install", (event) => {
  event.waitUntil(caches.open(SHELL).then((cache) => cache.addAll(FILES)).then(() => self.skipWaiting()));
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches.keys().then((keys) => Promise.all(keys.filter((k) => k !== SHELL).map((k) => caches.delete(k)))).then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const request = event.request;
  const url = new URL(request.url);
  // Signing in and out, and letting an app in (/oauth/), are the network's alone: a page kept from before must never
  // stand in for them, nor theirs for the app's.
  const own = ["/api/", "/auth/", "/oauth/", "/.well-known/"].some((p) => url.pathname.startsWith(p)) || url.pathname === "/mcp";
  if (request.method !== "GET" || url.origin !== location.origin || own) return;
  // Content-hashed assets are immutable: serve from cache immediately once stored.
  if (url.pathname === "/app.js" && url.searchParams.has("v")) {
    event.respondWith(
      caches.open(SHELL).then((cache) =>
        cache.match(request).then((hit) =>
          hit ||
          fetch(request).then((response) => {
            if (response.ok && response.type === "basic") cache.put(request, response.clone());
            return response;
          }),
        ),
      ),
    );
    return;
  }
  const shell = request.mode === "navigate" ? "/" : FILES.includes(url.pathname) ? url.pathname : null;
  if (!shell) return;
  event.respondWith(
    fetch(request)
      .then((response) => {
        // Only the app itself: the sign-in page (a 401) or a redirect is not.
        if (response.ok && response.type === "basic") {
          const copy = response.clone();
          caches.open(SHELL).then((cache) => cache.put(shell, copy));
        }
        return response;
      })
      .catch(() => caches.match(shell).then((hit) => hit || Response.error())),
  );
});
