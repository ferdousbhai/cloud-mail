//! `cloudmail web`: the web client at a host of the admin's, behind a Cloudflare Access application. Access lets in
//! exactly who may sign in (each user's mailboxes, and the addresses given with `web allow`), through one reusable
//! policy that every change here rewrites; the worker checks Access's token itself and opens that user's mail.

use std::path::PathBuf;

use serde_json::{Value, json};

use cloudmail_api::client::WebLogin;

use crate::Ctx;
use crate::cli::{CfArgs, WebCommand};
use crate::output::{CliError, CliResult, Response, crumb, dim};
use crate::setup::{self, Cf, INSTALL_FILE, Install, WebInstall, first_json, render_install};

const APP_NAME: &str = "Cloudmail";
const POLICY_NAME: &str = "Cloudmail web sign-in";

pub fn web(ctx: &Ctx, cmd: WebCommand) -> CliResult {
    let client = ctx.client()?;
    match cmd {
        WebCommand::Enable { host, cf } => enable(ctx, &host, &cf),
        WebCommand::Status { cf } => {
            let (_, install) = install(&cf)?;
            let logins = client.web_logins()?;
            let human = match &install.web {
                Some(w) => format!(
                    "https://{}/  (Access team {}, application {})\n\n{}",
                    w.host,
                    w.team_domain,
                    w.app_id,
                    logins_text(&logins)
                ),
                None => "The web client is off: `cloudmail web enable mail.<your domain>` turns it on.".into(),
            };
            let summary = match &install.web {
                Some(w) => format!("Web client at https://{}/, {} sign-in addresses", w.host, logins.len()),
                None => "Web client off".into(),
            };
            Ok(Response::new(json!({ "web": install.web, "logins": logins }), summary).human(human))
        }
        WebCommand::Allow { email, user, cf } => {
            let email = email.trim().to_ascii_lowercase();
            client.allow_web_login(&email, &user)?;
            let synced = sync(ctx, &cf)?;
            Ok(Response::new(
                json!({ "email": email, "user": user, "policy": synced }),
                format!("{email} signs in to the web client as {user}"),
            ))
        }
        WebCommand::Remove { email, cf } => {
            let email = email.trim().to_ascii_lowercase();
            client.remove_web_login(&email)?;
            let synced = sync(ctx, &cf)?;
            Ok(Response::new(
                json!({ "email": email, "policy": synced }),
                format!("{email} no longer signs in to the web client"),
            ))
        }
        WebCommand::Sync { cf } => {
            let synced = sync(ctx, &cf)?;
            Ok(Response::new(&synced, "Access policy matches who may sign in"))
        }
    }
}

fn logins_text(logins: &[WebLogin]) -> String {
    logins
        .iter()
        .map(|l| format!("{}  {}  {}", l.email, l.user, dim(&l.source)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn install(cf: &CfArgs) -> CliResult<(PathBuf, Install)> {
    let dir = setup::resolve_worker_dir(cf.worker_dir.as_deref())?;
    let install = setup::read_install(&dir).ok_or_else(|| {
        CliError::usage(format!("no {INSTALL_FILE} in {}", dir.display()))
            .hint("run `cloudmail web` on the machine that ran `cloudmail setup`")
    })?;
    Ok((dir, install))
}

fn runner(cf: &CfArgs, dir: PathBuf, install: &Install, interactive: bool) -> Cf {
    let mut w = Cf::new(&cf.cf, dir, cf.dry_run, interactive);
    if let Some(account) = &install.account_id {
        w.use_account(account);
    }
    w
}

/// The reusable policy's body: allow exactly these emails.
pub fn policy_body(logins: &[WebLogin]) -> CliResult<String> {
    let mut emails: Vec<&str> = logins.iter().map(|l| l.email.as_str()).collect();
    emails.sort_unstable();
    emails.dedup();
    if emails.is_empty() {
        return Err(CliError::usage("nobody may sign in yet")
            .hint("add a mailbox with `cloudmail mailbox add`, or an address with `cloudmail web allow`"));
    }
    let include: Vec<Value> = emails.iter().map(|e| json!({ "email": { "email": e } })).collect();
    Ok(json!({ "name": POLICY_NAME, "decision": "allow", "include": include }).to_string())
}

/// The self-hosted application's body: the host, behind the policy.
pub fn app_body(host: &str, policy_id: &str) -> String {
    json!({
        "name": APP_NAME,
        "type": "self_hosted",
        "domain": host,
        "session_duration": "24h",
        "app_launcher_visible": true,
        "policies": [{ "id": policy_id, "precedence": 1 }],
    })
    .to_string()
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

fn enable(ctx: &Ctx, host: &str, cf: &CfArgs) -> CliResult {
    let host = host
        .trim()
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    if host.is_empty() || host.contains(['/', ' ', ':']) || !host.contains('.') {
        return Err(CliError::usage(format!("{host:?} is not a host name")).hint("e.g. mail.example.com"));
    }
    let client = ctx.client()?;
    let (dir, mut install) = install(cf)?;
    let logins = client.web_logins()?;
    let mut w = runner(cf, dir.clone(), &install, ctx.interactive());

    // 1. The Zero Trust team, whose domain signs the tokens.
    let org = result(&w.probe(&["zero-trust", "organization", "get"])?);
    let team = match field(&org, "auth_domain") {
        Some(t) => t,
        None if cf.dry_run => "<team>.cloudflareaccess.com".into(),
        None => {
            return Err(CliError::generic("this Cloudflare account has no Zero Trust organization yet")
                .hint("open Zero Trust in the Cloudflare dashboard once to choose a team name (free), then run this again"));
        }
    };
    w.record("Zero Trust team", "exists", None, Some(team.clone()));

    // 2. The reusable policy: who may sign in.
    let previous = install.web.clone();
    let body = policy_body(&logins)?;
    let policy_id = match previous.as_ref().map(|p| p.policy_id.clone()) {
        Some(id) => {
            w.mutate(
                "update Access policy",
                &["zero-trust", "access", "policies", "update", &id, "--body", &body],
                None,
            )?;
            id
        }
        None => {
            let out = w.mutate(
                "create Access policy",
                &["zero-trust", "access", "policies", "create", "--body", &body],
                None,
            )?;
            field(&result(&out), "id").unwrap_or_default()
        }
    };

    // 3. The self-hosted application at the host.
    let app = app_body(&host, if policy_id.is_empty() { "<policy>" } else { &policy_id });
    let out = match previous.as_ref().map(|p| p.app_id.clone()) {
        Some(id) => w.mutate(
            "update Access application",
            &["zero-trust", "access", "applications", "update", &id, "--body", &app],
            None,
        )?,
        None => w.mutate(
            "create Access application",
            &["zero-trust", "access", "applications", "create", "--body", &app],
            None,
        )?,
    };
    let created = result(&out);
    let web = WebInstall {
        host: host.clone(),
        team_domain: format!("https://{}", team.trim_start_matches("https://")),
        aud: field(&created, "aud")
            .or_else(|| previous.as_ref().map(|p| p.aud.clone()))
            .unwrap_or_default(),
        app_id: field(&created, "id")
            .or_else(|| previous.as_ref().map(|p| p.app_id.clone()))
            .unwrap_or_default(),
        policy_id,
    };
    if !cf.dry_run && (web.aud.is_empty() || web.app_id.is_empty() || web.policy_id.is_empty()) {
        return Err(
            CliError::generic("Cloudflare didn't say the Access application's AUD tag or ID")
                .hint("see it under Zero Trust → Access → Applications, then run this again"),
        );
    }

    // 4. install.json, which cloudflare.config.ts reads: the host as a custom domain and Access's settings.
    install.web = Some(web.clone());
    let path = dir.join(INSTALL_FILE);
    let text = render_install(&install);
    w.perform(
        "record the web client in install.json",
        None,
        Some(path.display().to_string()),
        |_| std::fs::write(&path, &text).map_err(CliError::from),
    )?;

    // 5. Deploy, which adds the custom domain and the settings.
    if !setup::deps_current(&dir) {
        w.run_program(
            "install worker dependencies",
            &["npm", "install", "--no-audit", "--no-fund"],
        )?;
    }
    w.mutate("deploy worker", &["deploy"], None)?;

    let url = format!("https://{host}/");
    let summary = if cf.dry_run {
        format!("Would serve the web client at {url}")
    } else {
        format!("Web client at {url}")
    };
    let human = format!(
        "{summary}, behind Cloudflare Access. Who may sign in:\n\n{}\n\n`cloudmail user invite` and `user revoke` change that list; `cloudmail web allow <email> --user <name>` adds another address.",
        logins_text(&logins)
    );
    Ok(Response::new(
        json!({ "url": url, "web": web, "logins": logins, "steps": w.steps, "dry_run": cf.dry_run }),
        summary,
    )
    .human(human)
    .crumbs(vec![crumb("status", "cloudmail web status", "See who may sign in")]))
}

/// Rewrites the Access policy to let in who may sign in now; None when the web client is off.
pub fn sync(ctx: &Ctx, cf: &CfArgs) -> CliResult<Option<Value>> {
    let (dir, install) = install(cf)?;
    let Some(web) = install.web.clone() else {
        return Ok(None);
    };
    let logins = ctx.client()?.web_logins()?;
    let body = policy_body(&logins)?;
    let mut w = runner(cf, dir, &install, ctx.interactive());
    w.mutate(
        "update Access policy",
        &[
            "zero-trust",
            "access",
            "policies",
            "update",
            &web.policy_id,
            "--body",
            &body,
        ],
        None,
    )?;
    Ok(Some(
        json!({ "policy": web.policy_id, "emails": logins.len(), "steps": w.steps }),
    ))
}

/// After `user invite` or `revoke`: keeps the policy in step when this machine holds the install, and says so when it
/// couldn't. Never fails the command it follows.
pub fn sync_after_users(ctx: &Ctx) -> Value {
    let cf = CfArgs {
        dry_run: false,
        worker_dir: None,
        cf: "npx cf".into(),
    };
    let Ok((_, install)) = install(&cf) else {
        return Value::Null;
    };
    if install.web.is_none() {
        return Value::Null;
    }
    match sync(ctx, &cf) {
        Ok(v) => v.unwrap_or(Value::Null),
        Err(e) => json!({ "error": e.json(), "hint": "run `cloudmail web sync`" }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(email: &str, user: &str) -> WebLogin {
        WebLogin {
            email: email.into(),
            user: user.into(),
            source: "mailbox".into(),
        }
    }

    #[test]
    fn the_policy_lets_in_each_address_once() {
        let body: Value = serde_json::from_str(
            &policy_body(&[
                login("b@x.org", "sara"),
                login("a@x.org", "owner"),
                login("a@x.org", "owner"),
            ])
            .unwrap(),
        )
        .unwrap();
        assert_eq!(body["decision"], "allow");
        assert_eq!(
            body["include"],
            json!([{ "email": { "email": "a@x.org" } }, { "email": { "email": "b@x.org" } }])
        );
        assert!(policy_body(&[]).is_err(), "a policy that lets in nobody is refused");
    }

    #[test]
    fn the_application_is_self_hosted_at_the_host_behind_the_policy() {
        let app: Value = serde_json::from_str(&app_body("mail.example.org", "p1")).unwrap();
        assert_eq!(app["type"], "self_hosted");
        assert_eq!(app["domain"], "mail.example.org");
        assert_eq!(app["policies"], json!([{ "id": "p1", "precedence": 1 }]));
    }
}
