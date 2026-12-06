// Cloudmail's Cloudflare sign-in comes back here (the OAuth client's one redirect URL), and this page hands it on to
// the person's own Cloudmail Worker, which started it: its address is in `state`, after the dot. Nothing is sent to
// this site's server. Cloudflare puts the code in the URL fragment, which browsers never send, the page clears it from
// the address bar and history at once, and it goes only to a workers.dev address. The code is useless without the
// PKCE verifier, which only that Worker has. Served at https://ferdousbhai.com/cloudmail-oauth (see docs/deploy.md).
"use strict";

/** Where to send the browser, or null when this isn't a Cloudmail sign-in. */
function cloudmailRelay(hash, search) {
  const p = new URLSearchParams((hash || "").replace(/^#/, "") || (search || "").replace(/^\?/, ""));
  const state = p.get("state") || "";
  const dot = state.indexOf(".");
  if (dot < 1) return null;
  let origin;
  try {
    const b64 = state.slice(dot + 1).replace(/-/g, "+").replace(/_/g, "/");
    origin = new URL(atob(b64 + "===".slice((b64.length + 3) % 4))).origin;
  } catch {
    return null;
  }
  // A Worker's own address: https://<worker>.<subdomain>.workers.dev, nothing else.
  if (!/^https:\/\/[a-z0-9-]+\.[a-z0-9-]+\.workers\.dev$/.test(origin)) return null;
  const out = new URLSearchParams();
  for (const k of ["code", "state", "error", "error_description"]) if (p.has(k)) out.set(k, p.get(k));
  return `${origin}/setup/callback?${out}`;
}

if (typeof window !== "undefined") {
  const to = cloudmailRelay(location.hash, location.search);
  history.replaceState(null, "", location.pathname);
  if (to) {
    location.replace(to);
  } else {
    document.getElementById("message").textContent = "This page finishes Cloudmail's Cloudflare sign-in. Start from your Cloudmail's setup page.";
  }
}

if (typeof module !== "undefined") module.exports = { cloudmailRelay };
