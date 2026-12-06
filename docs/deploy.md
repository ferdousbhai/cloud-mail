# Cloudmail from a browser

[![Deploy to Cloudflare](https://deploy.workers.cloudflare.com/button)](https://deploy.workers.cloudflare.com/?url=https://github.com/ferdousbhai/cloud-mail/tree/main/worker)

The button gives you your own Cloudmail without the command line: a copy of the Worker in your GitHub account,
deployed to your own Cloudflare account, which then sets itself up from its own page. Nothing runs anywhere else.
On Omarchy, `cloudmail setup` does the same from the terminal (see the [README](../README.md#get-started)); both
make the same Worker.

## What you need

- A Cloudflare account, and a domain on it (its nameservers pointing at Cloudflare).
- A GitHub account, for your copy of the code.
- A Zero Trust team on the Cloudflare account, for signing in to your mail on the web. It's free: open *Zero
  Trust* in the dashboard once and choose a team name.
- Sending mail needs Cloudflare's Email Service on your account. Without it, mail still comes in.

## Steps

1. Press the button and sign in to Cloudflare and GitHub. Cloudflare copies the `worker/` folder into a new
   repository of yours and deploys it with Workers Builds. The deploy creates the Worker's database (D1), storage
   (R2) and Durable Object.
2. Open the Worker's address, `https://cloudmail.<your subdomain>.workers.dev`. It shows **Set up Cloudmail**.
3. Enter the address you want mail at (`you@yourdomain.com`) and an address you can read today, such as your
   current Gmail. Cloudflare Access sends your sign-in codes to the second one.
4. Press **Sign in with Cloudflare** and approve. If your domain gets its mail somewhere else today, the page asks
   first, because setup replaces the domain's MX records.
5. Setup then does what `cloudmail setup` and `cloudmail web enable` do:
   - turns on Email Routing for the domain and routes your address to the Worker;
   - turns on sending from the domain;
   - puts the web client at `mail.<your domain>` behind a Cloudflare Access application that lets in your two
     addresses;
   - gives the Worker its admin key, shown to you once. Save it in your password manager. The `cloudmail` command
     signs in with it, to invite people or add addresses.

Your mail is then at `https://mail.<your domain>/`.

If a step needs you (a domain that isn't active on Cloudflare yet, no Zero Trust team, a rule that already sends
your address somewhere else), setup stops there and says what to do. Run it again afterwards: it picks up where it
left off. Once the Worker has its admin key, the setup page is gone.

## How the sign-in works

The setup page signs you in to Cloudflare with Cloudflare's own OAuth, the way `cf auth login` does. Cloudmail's
OAuth client is a public client with PKCE, so it has no secret. Cloudflare returns to one fixed page,
`https://ferdousbhai.com/cloudmail-oauth` ([`site/cloudmail-oauth.html`](../site/cloudmail-oauth.html)), which
passes the code on to your Worker. The code travels in the URL fragment, which browsers don't send to any server,
and it is useless without the PKCE verifier. Only your Worker and your browser hold that verifier.

Your Worker trades the code for a token, does the setup with it in that one request, then revokes it. The token
isn't stored anywhere. The setup changes only the Cloudflare account that runs this Worker, so someone else who
signs in on the page can't change yours.

What your Worker keeps is two of its own secrets: `WEB_ACCESS` (the web client's host and Access application) and
`API_TOKEN` (the admin key).

## Updates

Your copy updates when you sync your GitHub repository with this one (*Sync fork* on GitHub): Workers Builds
deploys it again. The Worker applies its own database migrations on its first request after the deploy.

## Moving to the command line later

The Worker is the same one `cloudmail setup` makes. To use the CLI or the Omarchy app on it, set
`CLOUDMAIL_API_URL=https://cloudmail.<your subdomain>.workers.dev` and `CLOUDMAIL_API_TOKEN=<your admin key>`.
