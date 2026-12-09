//! `cloudmail web`: the web client at a host of the admin's. The worker signs people in itself, with OpenID Connect:
//! the admin with their Cloudflare account, through an OAuth client they make in it (`web cloudflare`), and anyone
//! else with a Google account the admin gave to a user (`web google`, `web allow`). Nothing stands in front of the
//! host: `web enable` takes away the Cloudflare Access application and policy an older cloudmail put there.

use std::path::PathBuf;

use serde_json::{Value, json};

use cloudmail_api::client::{WebLogin, WebSignIn};

use crate::Ctx;
use crate::cli::{CfArgs, WebCommand};
use crate::output::{self, CliError, CliResult, Response, crumb, dim};
use crate::setup::{self, Cf, INSTALL_FILE, Install, WebInstall, first_json, render_install};

/// What an older cloudmail named the Access application and policy it put in front of the web client.
const OLD_APP_NAME: &str = "Cloudmail";
const OLD_POLICY_NAME: &str = "Cloudmail web sign-in";
/// The Worker secret holding the Google OAuth client's secret.
const GOOGLE_SECRET: &str = "GOOGLE_CLIENT_SECRET";

pub fn web(ctx: &Ctx, cmd: WebCommand) -> CliResult {
    match cmd {
        WebCommand::Enable { hosts, cf } => enable(ctx, &hosts, &cf),
        WebCommand::Status { cf } => status(ctx, &cf),
        WebCommand::Cloudflare { client_id, user_id, cf } => cloudflare(ctx, &client_id, user_id.as_deref(), &cf),
        WebCommand::Google { client_id, remove, cf } => google(ctx, client_id.as_deref().filter(|_| !remove), &cf),
        WebCommand::Allow { email, user } => {
            let client = ctx.client()?;
            let email = email.trim().to_ascii_lowercase();
            client.allow_web_login(&email, &user)?;
            let google_on = client
                .web_signin()
                .is_ok_and(|s| s.google.is_some_and(|g| g.secret_set));
            let summary = format!("{email} signs in to the web client with Google, as {user}");
            let human = if google_on {
                summary.clone()
            } else {
                format!(
                    "{summary}, once Google sign-in is set up: `cloudmail web google --client-id <ID>` (the secret on stdin)."
                )
            };
            Ok(Response::new(json!({ "email": email, "user": user, "google": google_on }), summary).human(human))
        }
        WebCommand::Remove { email } => {
            let email = email.trim().to_ascii_lowercase();
            ctx.client()?.remove_web_login(&email)?;
            Ok(Response::new(
                json!({ "email": email }),
                format!("{email} no longer signs in to the web client; its browsers are signed out"),
            ))
        }
    }
}

/// The steps that make the OAuth client the admin signs in with, in their Cloudflare account (no API makes one: the
/// dashboard does). The worker's first-run page says the same (worker/src/signin.ts, clientSteps).
pub fn client_steps(hosts: &[String]) -> Vec<String> {
    let urls = redirects(hosts);
    vec![
        "In the Cloudflare dashboard, open Manage Account → OAuth clients → Create client.".into(),
        "Response types: Code and ID Token. Grant type: Authorization Code. Token endpoint authentication: None (PKCE)."
            .into(),
        if urls.len() == 1 {
            format!("Redirect URL: {}", urls[0])
        } else {
            format!("Redirect URLs, one for each host: {}", urls.join(", "))
        },
        "Scopes: User Details Read (sign-in asks for it; Cloudflare refuses a sign-in that asks for no permission).".into(),
        "Create it, then run `cloudmail web cloudflare --client-id <its client ID>`.".into(),
    ]
}

/// The address each host's sign-in comes back to.
fn redirects(hosts: &[String]) -> Vec<String> {
    hosts.iter().map(|h| format!("https://{h}/auth/callback")).collect()
}

fn numbered(lines: &[String]) -> String {
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| format!("  {}. {l}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

fn logins_text(logins: &[WebLogin]) -> String {
    if logins.is_empty() {
        return dim("No Google accounts yet: `cloudmail web allow <email> <user>` adds one.");
    }
    logins
        .iter()
        .map(|l| format!("{}  {}", l.email, l.user))
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_install(cf: &CfArgs) -> CliResult<(PathBuf, Install)> {
    let dir = setup::resolve_worker_dir(cf.worker_dir.as_deref())?;
    let install = setup::read_install(&dir).ok_or_else(|| {
        CliError::usage(format!("no {INSTALL_FILE} in {}", dir.display()))
            .hint("run `cloudmail web` on the machine that ran `cloudmail setup`")
    })?;
    Ok((dir, install))
}

fn runner(cf: &CfArgs, dir: PathBuf, install: Option<&Install>, interactive: bool) -> Cf {
    let mut w = Cf::new(&cf.cf, dir, cf.dry_run, interactive);
    if let Some(account) = install.and_then(|i| i.account_id.as_deref()) {
        w.use_account(account);
    }
    w
}

/// The `result` of a cf answer (or the answer itself, when cf prints the result alone).
fn result(out: &str) -> Value {
    let v = first_json(out).unwrap_or(Value::Null);
    v.get("result").cloned().unwrap_or(v)
}

fn field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// An OAuth client ID or a Cloudflare user ID: short and printable, without spaces (as the worker checks).
fn checked_id(id: &str, what: &str) -> CliResult<String> {
    let id = id.trim();
    if id.is_empty() || id.len() > 200 || !id.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(CliError::usage(format!("{id:?} is not {what}")));
    }
    Ok(id.to_string())
}

/// What an older cloudmail put in front of the web client, deleted: the Access application at the host (by the ID
/// install.json kept, or by its name and host) and then its policy (by ID or name). Says what went; nothing when
/// there was none. An account without Zero Trust has none.
fn remove_access(w: &mut Cf, hosts: &[&str], old: Option<&WebInstall>) -> CliResult<Vec<String>> {
    let had = old.is_some_and(|o| !o.app_id.is_empty());
    let mut removed = Vec::new();
    let list = |w: &Cf, args: &[&str]| -> Option<Vec<Value>> {
        let out = w.probe(args).ok()?;
        match result(&out) {
            Value::Array(items) => Some(items),
            _ => None,
        }
    };
    let Some(apps) = list(w, &["zero-trust", "access", "applications", "list"]) else {
        if had {
            w.record(
                "remove the Cloudflare Access application",
                "skipped",
                None,
                Some(format!(
                    "couldn't list Access applications: delete \"{OLD_APP_NAME}\" under Zero Trust → Access → Applications"
                )),
            );
        }
        return Ok(removed);
    };
    for app in apps {
        let id = field(&app, "id").unwrap_or_default();
        let domain = field(&app, "domain").unwrap_or_default().to_ascii_lowercase();
        let ours = (had && old.is_some_and(|o| o.app_id == id))
            || (field(&app, "name").as_deref() == Some(OLD_APP_NAME) && hosts.contains(&domain.as_str()));
        if ours && !id.is_empty() {
            w.mutate(
                "remove the Cloudflare Access application",
                &["zero-trust", "access", "applications", "delete", &id, "--force"],
                None,
            )?;
            removed.push(format!("Access application {OLD_APP_NAME} ({domain})"));
        }
    }
    if let Some(policies) = list(w, &["zero-trust", "access", "policies", "list"]) {
        for p in policies {
            let id = field(&p, "id").unwrap_or_default();
            let ours = old.is_some_and(|o| !o.policy_id.is_empty() && o.policy_id == id)
                || field(&p, "name").as_deref() == Some(OLD_POLICY_NAME);
            if ours && !id.is_empty() {
                w.mutate(
                    "remove the Cloudflare Access policy",
                    &["zero-trust", "access", "policies", "delete", &id, "--force"],
                    None,
                )?;
                removed.push(format!("Access policy {OLD_POLICY_NAME}"));
            }
        }
    }
    Ok(removed)
}

/// A host name as given (`https://Mail.Example.com/` too), lowercased; or why it isn't one.
fn host_name(given: &str) -> CliResult<String> {
    let host = given
        .trim()
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    if host.is_empty() || host.contains(['/', ' ', ':', ',']) || !host.contains('.') {
        return Err(CliError::usage(format!("{host:?} is not a host name")).hint("e.g. mail.example.com"));
    }
    Ok(host)
}

fn enable(ctx: &Ctx, given: &[String], cf: &CfArgs) -> CliResult {
    let mut all: Vec<String> = Vec::new();
    for g in given {
        let h = host_name(g)?;
        if !all.contains(&h) {
            all.push(h);
        }
    }
    let host = all[0].clone();
    let also: Vec<String> = all[1..].to_vec();
    let client = ctx.client()?;
    let (dir, mut install) = read_install(cf)?;
    let mut w = runner(cf, dir.clone(), Some(&install), ctx.interactive());

    // 1. Nothing in front of the host any more: the worker signs people in itself.
    let previous = install.web.clone();
    let mut hosts: Vec<&str> = all.iter().map(String::as_str).collect();
    if let Some(p) = previous.as_ref() {
        for h in std::iter::once(&p.host).chain(&p.also) {
            if !hosts.contains(&h.as_str()) {
                hosts.push(h);
            }
        }
    }
    let removed = remove_access(&mut w, &hosts, previous.as_ref())?;

    // 2. install.json, which cloudflare.config.ts reads: the hosts, as custom domains.
    let web = WebInstall {
        host: host.clone(),
        also: also.clone(),
        app_id: String::new(),
        policy_id: String::new(),
    };
    install.web = Some(web.clone());
    let path = dir.join(INSTALL_FILE);
    let text = render_install(&install);
    w.perform(
        "record the web client in install.json",
        None,
        Some(path.display().to_string()),
        |_| std::fs::write(&path, &text).map_err(CliError::from),
    )?;

    // 3. Deploy, which adds the custom domain and the worker that signs people in.
    if !setup::deps_current(&dir) {
        w.run_program(
            "install worker dependencies",
            &["npm", "install", "--no-audit", "--no-fund"],
        )?;
    }
    w.mutate("deploy worker", &["deploy"], None)?;

    // 4. How people sign in: during --dry-run the worker may not know yet.
    let signin = match client.web_signin() {
        Ok(s) => s,
        Err(_) if cf.dry_run => WebSignIn::default(),
        Err(e) => return Err(e.into()),
    };

    let url = format!("https://{host}/");
    let also_text = if also.is_empty() {
        String::new()
    } else {
        format!(
            " (and {})",
            also.iter()
                .map(|h| format!("https://{h}/"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let summary = if cf.dry_run {
        format!("Would serve the web client at {url}{also_text}")
    } else {
        format!("Web client at {url}{also_text}")
    };
    let mut human = format!("{summary}, signing people in itself.");
    if !removed.is_empty() {
        human.push_str(&format!(
            "\n\nRemoved what stood in front of it before: {}.",
            removed.join(", ")
        ));
    }
    let next = if signin.cloudflare.is_none() {
        let steps = client_steps(&all);
        human.push_str(&format!(
            "\n\nYou sign in with your Cloudflare account, through an OAuth client you make in it:\n\n{}",
            numbered(&steps)
        ));
        steps
    } else {
        human.push_str("\n\nYou sign in with your Cloudflare account; `cloudmail web status` shows how.");
        if !also.is_empty() {
            human.push_str(&format!(
                "\nYour OAuth client must list each host's redirect URL: {}.",
                redirects(&all).join(", ")
            ));
        }
        Vec::new()
    };
    if signin.google.is_none() {
        human.push_str(
            "\n\nOthers sign in with Google once you run `cloudmail web google --client-id <ID>` (the secret on stdin) and `cloudmail web allow <email> <user>`.",
        );
    }
    Ok(Response::new(
        json!({ "url": url, "web": web, "signin": signin, "removed": removed, "next": next, "steps": w.steps, "dry_run": cf.dry_run }),
        summary,
    )
    .human(human)
    .crumbs(vec![crumb("status", "cloudmail web status", "See how people sign in")]))
}

fn status(ctx: &Ctx, cf: &CfArgs) -> CliResult {
    let client = ctx.client()?;
    let install = setup::resolve_worker_dir(cf.worker_dir.as_deref())
        .ok()
        .and_then(|d| setup::read_install(&d));
    let web = install.as_ref().and_then(|i| i.web.as_ref());
    let host = web.map(|w| w.host.clone());
    let hosts: Vec<String> = web
        .map(|w| std::iter::once(w.host.clone()).chain(w.also.iter().cloned()).collect())
        .unwrap_or_default();
    let signin = client.web_signin()?;
    let logins = client.web_logins()?;
    let place = match &host {
        Some(_) => hosts
            .iter()
            .map(|h| format!("https://{h}/"))
            .collect::<Vec<_>>()
            .join("\n"),
        None => {
            "The web client's host isn't recorded on this machine: `cloudmail web enable mail.<your domain>` serves it."
                .into()
        }
    };
    let steps_hosts = if hosts.is_empty() {
        vec!["<host>".to_string()]
    } else {
        hosts.clone()
    };
    let cloudflare = match &signin.cloudflare {
        Some(c) => format!(
            "Cloudflare  client {}; the admin is Cloudflare user {} (admin)",
            c.client_id, c.admin_id
        ),
        None => format!(
            "Cloudflare  off: nobody signs in as the admin yet.\n{}",
            numbered(&client_steps(&steps_hosts))
        ),
    };
    let google = match &signin.google {
        Some(g) if g.secret_set => format!("Google      client {}", g.client_id),
        Some(g) => format!(
            "Google      client {}, but the worker has no secret for it: run `cloudmail web google` again",
            g.client_id
        ),
        None => "Google      off: `cloudmail web google --client-id <ID>` (the secret on stdin) turns it on".into(),
    };
    let human = format!(
        "{place}\n\n{cloudflare}\n{google}\n\nGoogle accounts that sign in, and whose mail each opens:\n{}",
        logins_text(&logins)
    );
    let summary = match &host {
        Some(h) => format!(
            "Web client at https://{h}/: {}, {} Google accounts",
            if signin.cloudflare.is_some() {
                "admin signs in with Cloudflare"
            } else {
                "admin sign-in not set up"
            },
            logins.len()
        ),
        None => format!("{} Google accounts sign in to the web client", logins.len()),
    };
    Ok(Response::new(
        json!({ "host": host, "hosts": hosts, "signin": signin, "logins": logins }),
        summary,
    )
    .human(human))
}

fn cloudflare(ctx: &Ctx, client_id: &str, user_id: Option<&str>, cf: &CfArgs) -> CliResult {
    let client_id = checked_id(client_id, "an OAuth client ID")?;
    let client = ctx.client()?;
    let install = setup::resolve_worker_dir(cf.worker_dir.as_deref())
        .ok()
        .and_then(|d| setup::read_install(&d).map(|i| (d, i)));
    let dir = install
        .as_ref()
        .map(|(d, _)| d.clone())
        .unwrap_or_else(std::env::temp_dir);
    let mut w = runner(cf, dir, install.as_ref().map(|(_, i)| i), ctx.interactive());

    // Whom it lets in: the Cloudflare user cf is signed in as, unless said.
    let admin_id = match user_id {
        Some(id) => checked_id(id, "a Cloudflare user ID")?,
        None => match field(&result(&w.probe(&["user", "get"])?), "id") {
            Some(id) => id,
            None if cf.dry_run => "<your Cloudflare user id>".into(),
            None => {
                return Err(CliError::generic("Cloudflare didn't say your user id")
                    .hint("sign cf in again (`npx cf auth login`), or pass --user-id"));
            }
        },
    };
    w.record("your Cloudflare user", "exists", None, Some(admin_id.clone()));
    w.perform(
        "let the admin sign in with Cloudflare",
        None,
        Some(format!("OAuth client {client_id}")),
        |_| {
            client
                .set_web_signin(&json!({ "cloudflare_client_id": client_id, "admin_cloudflare_id": admin_id }))
                .map(drop)
                .map_err(CliError::from)
        },
    )?;
    let host = install
        .as_ref()
        .and_then(|(_, i)| i.web.as_ref())
        .map(|w| w.host.clone());
    let summary = if cf.dry_run {
        format!("Would sign the admin in to the web client as Cloudflare user {admin_id}")
    } else {
        format!("The admin signs in to the web client as Cloudflare user {admin_id}")
    };
    let human = match &host {
        Some(h) => format!("{summary}. Open https://{h}/ and choose Sign in with Cloudflare."),
        None => format!("{summary}."),
    };
    Ok(Response::new(
        json!({ "client_id": client_id, "admin_id": admin_id, "steps": w.steps, "dry_run": cf.dry_run }),
        summary,
    )
    .human(human))
}

/// The Google client's secret, from stdin: asked for without echo at a terminal, else read whole. Never in argv.
fn read_secret() -> CliResult<String> {
    let secret = if output::stdin_is_tty() {
        output::prompt_hidden("Google client secret:")?
    } else {
        crate::mail::read_stdin()?
    };
    let secret = secret.trim().to_string();
    if secret.is_empty() {
        return Err(CliError::usage("no client secret on stdin")
            .hint("e.g. `cloudmail web google --client-id <ID> < secret.txt`, or type it when asked"));
    }
    Ok(secret)
}

fn google(ctx: &Ctx, client_id: Option<&str>, cf: &CfArgs) -> CliResult {
    let client = ctx.client()?;
    let (dir, install) = read_install(cf)?;
    let worker = install.name.clone();
    let mut w = runner(cf, dir, Some(&install), ctx.interactive());
    let host = install.web.as_ref().map(|w| w.host.clone());

    let Some(client_id) = client_id else {
        // Off: nobody signs in with Google from now on, then the secret goes.
        w.perform("turn Google sign-in off", None, None, |_| {
            client
                .set_web_signin(&json!({ "google_client_id": "" }))
                .map(drop)
                .map_err(CliError::from)
        })?;
        let has_secret = w
            .probe(&["workers", "secrets", "list", "--worker", &worker])
            .is_ok_and(|out| out.contains(&format!("\"{GOOGLE_SECRET}\"")));
        if has_secret || cf.dry_run {
            w.mutate(
                &format!("delete the {GOOGLE_SECRET} secret"),
                &[
                    "workers",
                    "secrets",
                    "delete",
                    GOOGLE_SECRET,
                    "--worker",
                    &worker,
                    "--force",
                ],
                None,
            )?;
        }
        let summary = if cf.dry_run {
            "Would turn Google sign-in off"
        } else {
            "Nobody signs in to the web client with Google now"
        };
        return Ok(Response::new(
            json!({ "google": null, "steps": w.steps, "dry_run": cf.dry_run }),
            summary,
        ));
    };

    let client_id = checked_id(client_id, "an OAuth client ID")?;
    // The secret first, then the client: sign-in works only once both are there.
    let secret = if cf.dry_run { String::new() } else { read_secret()? };
    let body = json!({ "name": GOOGLE_SECRET, "type": "secret_text", "text": secret }).to_string();
    w.mutate(
        &format!("set the {GOOGLE_SECRET} secret"),
        &[
            "workers",
            "secrets",
            "update",
            GOOGLE_SECRET,
            "--worker",
            &worker,
            "--body",
            "@/dev/stdin",
        ],
        Some(&body),
    )?;
    w.perform(
        "let people sign in with Google",
        None,
        Some(format!("OAuth client {client_id}")),
        |_| {
            client
                .set_web_signin(&json!({ "google_client_id": client_id }))
                .map(drop)
                .map_err(CliError::from)
        },
    )?;
    let summary = if cf.dry_run {
        format!("Would let people sign in to the web client with Google (client {client_id})")
    } else {
        format!("People sign in to the web client with Google (client {client_id})")
    };
    let redirect = host
        .as_deref()
        .map(|h| format!(" The client's authorized redirect URI must be https://{h}/auth/callback."))
        .unwrap_or_default();
    let human = format!(
        "{summary}.{redirect} Each Google account opens the mail of the user `cloudmail web allow <email> <user>` gives it to."
    );
    Ok(Response::new(
        json!({ "client_id": client_id, "steps": w.steps, "dry_run": cf.dry_run }),
        summary,
    )
    .human(human)
    .crumbs(vec![crumb(
        "allow",
        "cloudmail web allow <email> <user>",
        "Let a Google account in",
    )]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_steps_name_the_callback_and_pkce_without_a_secret() {
        let steps = client_steps(&["mail.example.org".into()]).join("\n");
        assert!(steps.contains("Redirect URL: https://mail.example.org/auth/callback"));
        let both = client_steps(&["mail.example.org".into(), "mails.example.org".into()]).join("\n");
        assert!(both.contains(
            "Redirect URLs, one for each host: https://mail.example.org/auth/callback, https://mails.example.org/auth/callback"
        ));
        assert!(steps.contains("Code and ID Token"));
        assert!(steps.contains("None (PKCE)"));
        assert!(steps.contains("cloudmail web cloudflare --client-id"));
    }

    #[test]
    fn a_host_is_a_bare_lowercase_name() {
        assert_eq!(host_name(" https://Mail.Example.org/ ").unwrap(), "mail.example.org");
        assert!(host_name("mail").is_err());
        assert!(host_name("a.example.org,b.example.org").is_err());
        assert!(host_name("mail.example.org:8080").is_err());
    }

    #[test]
    fn an_id_is_printable_without_spaces() {
        assert_eq!(checked_id(" abc-123 ", "x").unwrap(), "abc-123");
        assert!(checked_id("a b", "x").is_err());
        assert!(checked_id("", "x").is_err());
        assert!(checked_id(&"a".repeat(201), "x").is_err());
    }
}
