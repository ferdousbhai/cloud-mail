# Cloudmail from a browser

[![Deploy to Cloudflare](https://deploy.workers.cloudflare.com/button)](https://deploy.workers.cloudflare.com/?url=https://github.com/ferdousbhai/cloud-mail/tree/main/worker)

Deploy your own Cloudmail Worker with no command line: Cloudflare clones `worker/` to your GitHub account, deploys it to your Cloudflare account, and runs first-time setup from the Worker's own page. Equivalent to `cloudmail setup` ([README](../README.md#get-started)).

## Requirements

- Cloudflare account with an active domain (nameservers already on Cloudflare).
- GitHub account (holds your deployed fork).
- A Cloudflare OAuth client on your account for web sign-in (created in step 3).
- Cloudflare Email Service enabled to send mail (receiving works on the free plan).

## Steps

1. Click **Deploy to Cloudflare** and sign in to Cloudflare and GitHub. Workers Builds deploys `worker/` and creates its D1 database, R2 bucket, and Durable Object.
2. Open `https://cloudmail.<your-subdomain>.workers.dev` (**Set up Cloudmail**).
3. Enter your mail address (`you@yourdomain.com`) and your Cloudflare OAuth client ID. Create the client in Cloudflare dashboard (*Manage Account › OAuth clients › Create client*):
   - Response types: *Code* and *ID Token*
   - Grant type: *Authorization Code*
   - Token endpoint authentication: *None (PKCE)*
   - Redirect URL: `https://mail.<your-domain>/auth/callback`
   - Scope: *User Details Read*
4. Click **Sign in with Cloudflare** and approve. If the domain already receives mail elsewhere, the page asks before replacing its MX records.
5. Setup enables Email Routing and routes your address, enables Email Sending, mounts the web client at `https://mail.<your-domain>/` (recording your Cloudflare user ID), and prints your admin `API_TOKEN` once. Save that key in a password manager.

Sign in at `https://mail.<your-domain>/` with Cloudflare. To add Google sign-in for invited users, use the CLI (`cloudmail web google`, `cloudmail web allow`; see [README](../README.md#web-client)).

If a step requires action (inactive zone, conflicting routing rule), setup stops with instructions; reload to resume. Once `API_TOKEN` is set, `/setup` disappears permanently.

## Sign-in and security

- **First-run setup OAuth**: public PKCE client (no secret). Cloudflare returns to `https://ferdousbhai.com/cloudmail-oauth` ([`site/cloudmail-oauth.html`](../site/cloudmail-oauth.html)), which forwards the code to your Worker in the URL fragment (never sent to any server). Only your browser and Worker hold the PKCE verifier. The Worker exchanges the code, provisions only its own Cloudflare account in that single request, and immediately revokes the token without storing it.
- **Stored state**: Worker secrets `API_TOKEN` (admin key) and `WEB_ACCESS` (web client host), plus your OAuth client ID and Cloudflare user ID in D1.
- **Web sign-in**: Worker runs PKCE + state + nonce OIDC (`openid user-details.read`), verifies the RS256 ID token against Cloudflare's JWKS (`iss`, `aud`, `exp`, `nonce`, `sub` == recorded user ID), and issues a 24-hour signed `__Host-` session cookie.

## Updates and CLI access

- **Updates**: click *Sync fork* on GitHub; Workers Builds redeploys and the Worker applies new D1 migrations on its first request. (Upgrading from a pre-OIDC install that used Cloudflare Access: create the OAuth client from step 3, run `cloudmail web cloudflare --client-id <ID>`, and delete the old *Cloudmail* Access app and *Cloudmail web sign-in* policy.)
- **Use with CLI / desktop app**: point `cloudmail` at the same Worker with `CLOUDMAIL_API_URL=https://cloudmail.<your-subdomain>.workers.dev` and `CLOUDMAIL_API_TOKEN=<your admin key>`.
