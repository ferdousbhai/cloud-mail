//! Status, orientation, mailboxes, settings, local config and the command reference.

use clap::CommandFactory;
use serde_json::json;

use cloudmail_api::text::long_time;
use cloudmail_api::{Client, ErrorKind, MailboxUpdate, config, keyring};

use crate::Ctx;
use crate::cli::*;
use crate::docs;
use crate::mail::confirm;
use crate::output::{CliError, CliResult, Response, bold, crumb, dim, shell_arg};
use crate::render;
use crate::setup;

const TOP_COMMANDS: &[(&str, &str)] = &[
    ("cloudmail inbox", "List the Inbox"),
    ("cloudmail screener", "Senders waiting for a yes or no"),
    ("cloudmail thread read <id>", "Read a thread"),
    ("cloudmail reply <id> -m <text>", "Reply"),
    (
        "cloudmail compose --to <email> --subject <s> -m <text>",
        "Write a new message",
    ),
    ("cloudmail search <words>", "Search all mail"),
    ("cloudmail watch", "Stream new mail"),
    ("cloudmail commands", "Every command, with examples"),
    (
        "cloudmail agent-guide",
        "How to script cloudmail / use it from an AI agent",
    ),
];

pub fn orientation() -> Response {
    let cfg = config::load();
    let configured = cfg.is_ok();
    let path = config::path();
    let status_line = match &cfg {
        Ok(c) => format!("Configured: {} (config {})", c.api_url, path.display()),
        Err(_) => format!(
            "Not configured yet: run `cloudmail init` to get started (an invite link or your own domains), or straight to `cloudmail connect <invite link>` or `cloudmail setup` (config: {})",
            path.display()
        ),
    };
    let mut human = format!(
        "{} {}\nEmail on your own domains: read, screen and send mail from the terminal.\n\n{status_line}\n\n{}\n",
        bold("cloudmail"),
        env!("CARGO_PKG_VERSION"),
        bold("Common commands:")
    );
    for (c, d) in TOP_COMMANDS {
        human.push_str(&format!("  {c:<52} {}\n", dim(d)));
    }
    human.push_str("\nOutput is JSON when piped (or with --json). Run `cloudmail <command> --help` for details.");
    let crumbs = TOP_COMMANDS
        .iter()
        .map(|(c, d)| crumb(c.split_whitespace().nth(1).unwrap_or(""), c, d))
        .collect();
    Response::new(
        json!({
            "name": "cloudmail",
            "version": env!("CARGO_PKG_VERSION"),
            "configured": configured,
            "config_path": path,
            "api_url": cfg.as_ref().ok().map(|c| c.api_url.clone()),
        }),
        if configured {
            "cloudmail is configured"
        } else {
            "cloudmail is not configured; run `cloudmail init --json` (what's ready, what to run next), `cloudmail connect <invite link>` (invited) or `cloudmail setup` (your own)"
        },
    )
    .human(human.trim_end())
    .crumbs(crumbs)
}

pub fn status(ctx: &Ctx) -> CliResult {
    let client = ctx.client()?;
    let (counts, mailboxes, settings, me) = std::thread::scope(|s| {
        let mailboxes = s.spawn(|| client.mailboxes(false));
        let settings = s.spawn(|| client.settings(None));
        // A worker from before users has no /api/me.
        let me = s.spawn(|| client.me().ok());
        let counts = client.counts();
        let panic_err = || cloudmail_api::Error::new(ErrorKind::Network, "worker thread panicked");
        let counts = counts?;
        let mailboxes = mailboxes.join().unwrap_or_else(|_| Err(panic_err()))?;
        let settings = settings.join().unwrap_or_else(|_| Err(panic_err()))?;
        let me = me.join().ok().flatten();
        Ok::<_, cloudmail_api::Error>((counts, mailboxes, settings, me))
    })?;
    let summary = format!(
        "{} unread of {} in the Inbox, {} in the Screener",
        counts.inbox_unread, counts.inbox, counts.screener
    );
    let human = format!(
        "Worker:      {} (ok){}\nConfig:      {}\nInbox:       {}, {} unread\nScreener:    {} waiting\nMailboxes:   {}\nForwarding:  {}",
        client.base_url(),
        me.as_ref()
            .map(|m| format!("\nSigned in:   {} ({})", m.name, m.role))
            .unwrap_or_default(),
        config::path().display(),
        crate::mail::plural(counts.inbox as usize, "thread"),
        counts.inbox_unread,
        crate::mail::plural(counts.screener as usize, "sender"),
        mailboxes.len(),
        if settings.forward_to.is_empty() {
            "off".to_string()
        } else {
            format!("a copy of every message goes to {}", settings.forward_to)
        },
    );
    let mut crumbs = vec![crumb("inbox", "cloudmail inbox", "List the Inbox")];
    if counts.screener > 0 {
        crumbs.insert(0, crumb("screener", "cloudmail screener", "Decide on waiting senders"));
    }
    let data = json!({
        "api_url": client.base_url(),
        "config_path": config::path(),
        "healthy": true,
        "user": me,
        "counts": counts,
        "mailboxes": mailboxes.len(),
        "forward_to": settings.forward_to,
    });
    Ok(Response::new(data, summary).human(human).crumbs(crumbs))
}

pub fn mailbox(ctx: &Ctx, cmd: MailboxCommand) -> CliResult {
    let client = ctx.client()?;
    match cmd {
        MailboxCommand::List { all } => {
            let list = client.mailboxes(all)?;
            let summary = format!("{} mailbox{}", list.len(), if list.len() == 1 { "" } else { "es" });
            let human = if list.is_empty() {
                "No mailboxes yet; add one with `cloudmail mailbox add <address>`".into()
            } else {
                render::mailboxes(&list, all)
            };
            let ids = list.iter().map(|m| m.email.clone()).collect();
            Ok(Response::new(&list, summary).human(human).ids(ids).crumbs(vec![
                crumb("add", "cloudmail mailbox add <address> --route", "Add an address"),
                crumb(
                    "set",
                    "cloudmail mailbox set <address> --screen false",
                    "Deliver an address straight to the Inbox",
                ),
            ]))
        }
        MailboxCommand::Add {
            email,
            name,
            direct,
            user,
            route,
        } => {
            let (addr, spec_screen) = setup::parse_mailbox_spec(&email)?;
            let direct = direct || !spec_screen;
            let mailbox = client.put_mailbox(
                &addr,
                &MailboxUpdate {
                    user: user.clone(),
                    name,
                    screen: Some(!direct),
                    ..Default::default()
                },
            )?;
            let mut data = json!({ "mailbox": mailbox });
            let mut summary = format!("Added {addr} ({})", if direct { "direct" } else { "screened" });
            if let Some(u) = &user {
                summary.push_str(&format!(" for {u}"));
            }
            if route.route {
                let r = setup::route_for_mailbox(&addr, &route, ctx.interactive())?;
                summary.push_str(&format!("; routing: {}", r["status"].as_str().unwrap_or("")));
                data["route"] = r;
            }
            let mut crumbs = vec![crumb("list", "cloudmail mailbox list", "List mailboxes")];
            if !route.route {
                crumbs.push(crumb(
                    "route",
                    &format!("cloudmail mailbox add {} --route", shell_arg(&addr)),
                    "Point the address's Email Routing rule at the worker",
                ));
            }
            Ok(Response::new(data, summary).crumbs(crumbs))
        }
        MailboxCommand::Set {
            email,
            name,
            screen,
            position,
            reply_notes,
        } => {
            if name.is_none() && screen.is_none() && position.is_none() && reply_notes.is_none() {
                return Err(
                    CliError::usage("nothing to change").hint("pass --name, --screen, --position or --reply-notes")
                );
            }
            let reply_notes = match reply_notes.as_deref() {
                Some("-") => Some(crate::mail::read_stdin()?),
                _ => reply_notes,
            };
            let email = email.to_ascii_lowercase();
            if !client.mailboxes(false)?.iter().any(|m| m.email == email) {
                return Err(
                    CliError::not_found(format!("no mailbox {email}")).hint("add it with `cloudmail mailbox add`")
                );
            }
            let mailbox = client.put_mailbox(
                &email,
                &MailboxUpdate {
                    user: None,
                    name,
                    screen,
                    position,
                    reply_notes: reply_notes.clone(),
                },
            )?;
            // A worker from before reply notes takes the rest and leaves them out.
            if reply_notes.as_deref().is_some_and(|n| !n.trim().is_empty()) && mailbox.reply_notes.is_empty() {
                return Err(CliError::from(cloudmail_api::Error::new(
                    ErrorKind::WorkerOutdated,
                    "your worker is older than this cloudmail and cannot keep reply notes: update it with `cloudmail setup` (invited? its admin runs that)",
                )));
            }
            Ok(Response::new(&mailbox, format!("Updated {email}")))
        }
        MailboxCommand::Share { email, user } => {
            let email = email.trim().to_ascii_lowercase();
            let mailbox = client.share_mailbox(&email, &user)?;
            Ok(Response::new(
                json!({ "mailbox": mailbox }),
                format!("{email} is shared by {}", mailbox.members.join(", ")),
            )
            .crumbs(vec![crumb(
                "list",
                "cloudmail mailbox list --all",
                "See who shares which mailbox",
            )]))
        }
        MailboxCommand::Unshare { email, user } => {
            let email = email.trim().to_ascii_lowercase();
            let mailbox = client.unshare_mailbox(&email, &user)?;
            Ok(Response::new(
                json!({ "mailbox": mailbox }),
                format!(
                    "{user} no longer gets {email}'s mail; it is {}'s",
                    mailbox.members.join(", ")
                ),
            ))
        }
        MailboxCommand::Remove { email, yes } => {
            confirm(
                yes,
                &format!("Remove mailbox {email}? Mail to it will be screened as an unknown address."),
            )?;
            client.delete_mailbox(&email)?;
            Ok(Response::new(
                json!({ "email": email }),
                format!("Removed {email}; its Email Routing rule was left in place"),
            ))
        }
    }
}

pub fn settings(ctx: &Ctx, cmd: SettingsCommand) -> CliResult {
    let client = ctx.client()?;
    let settings = match cmd {
        SettingsCommand::Get { user } => client.settings(user.as_deref())?,
        SettingsCommand::Set {
            key: SettingKey::ForwardTo,
            value,
            user,
        } => client.update_settings(user.as_deref(), &json!({ "forward_to": value }))?,
    };
    let mut human = format!(
        "forward_to:    {}",
        if settings.forward_to.is_empty() {
            "(off)"
        } else {
            &settings.forward_to
        }
    );
    if let (Some(hour), Some(day)) = (settings.send_per_hour, settings.send_per_day) {
        human.push_str(&format!("\nsend_per_hour: {hour}\nsend_per_day:  {day}"));
    }
    Ok(Response::new(&settings, "Worker settings").human(human))
}

pub fn user(ctx: &Ctx, cmd: UserCommand) -> CliResult {
    let client = ctx.client()?;
    match cmd {
        UserCommand::List => {
            let list = client.users()?;
            let w = list.iter().map(|u| u.name.len()).max().unwrap_or(0);
            let human = list
                .iter()
                .map(|u| {
                    let state = u.state();
                    format!(
                        "{}  {}  {}  {}",
                        render::pad(&render::clean_line(&u.name), w),
                        render::pad(&u.role, 5),
                        render::pad(&state, 13),
                        dim(&u.mailboxes.join(", "))
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let ids = list.iter().map(|u| u.name.clone()).collect();
            let summary = crate::mail::plural(list.len(), "user");
            Ok(Response::new(&list, summary).human(human).ids(ids).crumbs(vec![crumb(
                "invite",
                "cloudmail user invite <name> --mailbox <address>",
                "Let someone read their own mail here",
            )]))
        }
        UserCommand::Invite { name, mailboxes } => {
            let name = name.trim().to_ascii_lowercase();
            let (_, invite) = client.invite_user(&name, &mailboxes)?;
            let human = format!(
                "Invite for {name}, valid once until {}:\n\n  {}\n\nSend them the link. On their computer, with Cloudmail installed:\n\n  cloudmail connect {}",
                long_time(invite.expires_at),
                invite.url,
                shell_arg(&invite.url)
            );
            let mut crumbs = vec![crumb("list", "cloudmail user list", "See who's connected")];
            for m in &mailboxes {
                crumbs.push(crumb(
                    "route",
                    &format!(
                        "cloudmail mailbox add {} --user {} --route",
                        shell_arg(m),
                        shell_arg(&name)
                    ),
                    "Point the address's Email Routing rule at the worker",
                ));
            }
            Ok(Response::new(
                json!({ "user": name, "invite": invite }),
                format!("Invite for {name}: {}", invite.url),
            )
            .human(human)
            .crumbs(crumbs))
        }
        UserCommand::Limit {
            name,
            per_hour,
            per_day,
            reset,
        } => {
            let name = name.trim().to_ascii_lowercase();
            let mut patch = serde_json::Map::new();
            for (key, value) in [("send_per_hour", per_hour), ("send_per_day", per_day)] {
                if reset || value.is_some() {
                    patch.insert(key.into(), json!(value));
                }
            }
            let changed = !patch.is_empty();
            let s = client.send_limits(&name, &patch)?;
            let (hour, day) = (s.send_per_hour.unwrap_or_default(), s.send_per_day.unwrap_or_default());
            let summary = format!(
                "{name} may send {} an hour and {day} a day",
                crate::mail::plural(hour as usize, "message")
            );
            let crumbs = if changed {
                vec![crumb(
                    "show",
                    &format!("cloudmail user limit {}", shell_arg(&name)),
                    "See their limits",
                )]
            } else {
                vec![crumb(
                    "set",
                    &format!("cloudmail user limit {} --per-hour <n> --per-day <n>", shell_arg(&name)),
                    "Change their limits",
                )]
            };
            Ok(Response::new(
                json!({ "user": name, "send_per_hour": hour, "send_per_day": day }),
                summary,
            )
            .crumbs(crumbs))
        }
        UserCommand::Revoke { name, purge, yes } => {
            let question = if purge {
                format!(
                    "Sign {name} out and delete all their mail, decisions, settings and mailboxes? This can't be undone."
                )
            } else {
                format!(
                    "Sign {name} out everywhere? Their mail stays; `cloudmail user invite {name}` lets them back in."
                )
            };
            confirm(yes, &question)?;
            client.revoke_user(&name, purge)?;
            let summary = if purge {
                format!("Removed {name} and their mail; remove their addresses' Email Routing rules too")
            } else {
                format!("Signed {name} out; their mail keeps arriving and is kept")
            };
            Ok(Response::new(json!({ "user": name, "purged": purge }), summary))
        }
    }
}

pub fn machine(ctx: &Ctx, cmd: MachineCommand) -> CliResult {
    let client = ctx.client()?;
    match cmd {
        MachineCommand::Add => {
            let invite = client.add_machine()?;
            let human = format!(
                "On the other machine, with Cloudmail installed (valid once until {}):\n\n  cloudmail connect {}\n\nIt gets a token of its own; this machine stays signed in.",
                long_time(invite.expires_at),
                shell_arg(&invite.url)
            );
            let summary = format!("Link for another machine: {}", invite.url);
            Ok(Response::new(json!({ "invite": invite }), summary)
                .human(human)
                .crumbs(vec![crumb(
                    "list",
                    "cloudmail machine list",
                    "See which machines are signed in",
                )]))
        }
        MachineCommand::List => {
            let list = client.machines()?;
            let w = list.iter().map(|m| m.id.len()).max().unwrap_or(0);
            let human = list
                .iter()
                .map(|m| {
                    let name = if m.name.is_empty() { "(unnamed)" } else { &m.name };
                    let here = if m.current { "  (this machine)" } else { "" };
                    format!(
                        "{}  {}{here}  {}",
                        render::pad(&m.id, w),
                        render::clean_line(name),
                        dim(&format!("since {}", long_time(m.created_at)))
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let ids = list.iter().map(|m| m.id.clone()).collect();
            let mut summary = crate::mail::plural(list.len(), "machine");
            // The first machine's token is the worker's API_TOKEN secret, which isn't a row here.
            if !list.iter().any(|m| m.current) {
                summary.push_str(", and this one (signed in with the worker's API token)");
            }
            Ok(Response::new(&list, summary).human(human).ids(ids).crumbs(vec![
                crumb("add", "cloudmail machine add", "Sign in on another machine of yours"),
                crumb("remove", "cloudmail machine remove <id>", "Sign one machine out"),
            ]))
        }
        MachineCommand::Remove { id, yes } => {
            confirm(
                yes,
                &format!("Sign machine {id} out? `cloudmail machine add` lets it back in."),
            )?;
            let is_current = client
                .machines()
                .ok()
                .is_some_and(|list| list.iter().any(|m| m.id == id && m.current));
            client.remove_machine(&id)?;
            if is_current {
                let _ = config::wipe_local_cache();
            }
            Ok(Response::new(json!({ "id": id }), format!("Signed machine {id} out")))
        }
    }
}

pub fn mcp(ctx: &Ctx, cmd: McpCommand) -> CliResult {
    let client = ctx.client()?;
    match cmd {
        McpCommand::List => {
            let list = client.mcp_clients()?;
            let w = list.clients.iter().map(|c| c.id.len()).max().unwrap_or(0);
            let mut lines: Vec<String> = list
                .clients
                .iter()
                .map(|c| {
                    let name = if c.name.is_empty() { "(unnamed)" } else { &c.name };
                    format!(
                        "{}  {}  {}  {}",
                        render::pad(&c.id, w),
                        render::clean_line(name),
                        render::clean_line(&c.site),
                        dim(&format!(
                            "since {}, last used {}",
                            long_time(c.connected_at),
                            long_time(c.used_at)
                        ))
                    )
                })
                .collect();
            let connect = match &list.url {
                Some(url) => format!("Connect an app with the URL {url}: it asks you to sign in and allow it."),
                None => {
                    "Apps connect through the web client's host: set one up first with `cloudmail web enable <host>`."
                        .to_string()
                }
            };
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(connect);
            let ids = list.clients.iter().map(|c| c.id.clone()).collect();
            let summary = if list.clients.is_empty() {
                "No apps connected through MCP".to_string()
            } else {
                format!(
                    "{} connected through MCP",
                    crate::mail::plural(list.clients.len(), "app")
                )
            };
            Ok(Response::new(&list, summary)
                .human(lines.join("\n"))
                .ids(ids)
                .crumbs(vec![crumb(
                    "revoke",
                    "cloudmail mcp revoke <id> --yes",
                    "Disconnect an app",
                )]))
        }
        McpCommand::Revoke { id, yes } => {
            confirm(
                yes,
                &format!("Disconnect app {id}? It can't use your mail again until you allow it anew."),
            )?;
            client.revoke_mcp_client(&id)?;
            Ok(Response::new(json!({ "id": id }), format!("Disconnected app {id}")))
        }
    }
}

/// Splits an invite link into the worker's URL and the code.
fn parse_invite(link: &str) -> Option<(&str, &str)> {
    let (url, code) = link.trim().split_once("/invite/")?;
    let code = code.trim_end_matches('/');
    let web = url.starts_with("https://") || url.starts_with("http://");
    (web && code.starts_with("inv_") && !code.contains(['/', '?', '#'])).then_some((url, code))
}

pub fn connect(args: &ConnectArgs) -> CliResult {
    let (api_url, code) = parse_invite(&args.invite).ok_or_else(|| {
        CliError::usage("that isn't a Cloudmail invite link")
            .hint("it looks like https://cloudmail.<name>.workers.dev/invite/inv_…")
    })?;
    let path = config::path();
    let existing = config::read_file(&path)?.unwrap_or_default();
    if let Some(current) = existing.api_url.as_deref().filter(|u| !u.trim().is_empty())
        && !args.force
    {
        return Err(
            CliError::generic(format!("this machine is already connected to {current}"))
                .hint("`cloudmail connect <link> --force` replaces it and its token"),
        );
    }
    // The invite works once: make sure there's a keyring to keep the token in before using it up.
    keyring::get(keyring::API_TOKEN)?;
    let connected = Client::connect(api_url, code).map_err(|e| {
        let unusable = e.kind == ErrorKind::Unauthorized;
        let err = CliError::from(e);
        if unusable {
            err.hint("ask whoever invited you for a new link (`cloudmail user invite <name>`), or make one on a machine of yours that's signed in (`cloudmail machine add`)")
        } else {
            err
        }
    })?;
    keyring::set(keyring::API_TOKEN, "Cloudmail API token", &connected.token)?;
    let file = config::FileConfig {
        api_url: Some(api_url.to_string()),
        poll_seconds: existing.poll_seconds.or(Some(config::DEFAULT_POLL_SECONDS)),
        ..existing
    };
    config::save(&file)?;
    let _ = config::wipe_local_cache();
    let summary = format!("Connected to {api_url} as {}", connected.user.name);
    Ok(
        Response::new(json!({ "api_url": api_url, "user": connected.user }), summary).crumbs(vec![
            crumb("status", "cloudmail status", "Check the connection"),
            crumb("inbox", "cloudmail inbox", "List the Inbox"),
        ]),
    )
}

pub fn config_cmd(cmd: ConfigCommand) -> CliResult {
    let path = config::path();
    match cmd {
        ConfigCommand::Path => Ok(Response::new(json!({ "path": path }), path.display().to_string())),
        ConfigCommand::Show { show_token } => {
            let file = config::read_file(&path)?.unwrap_or_default();
            let effective = config::load();
            if let Err(e) = &effective
                && e.kind == cloudmail_api::ErrorKind::Config
                && e.message.contains("keyring")
            {
                return Err(e.clone().into());
            }
            let effective = effective.ok();
            let token = effective.as_ref().map(|c| c.api_token.clone());
            let shown_token = token.as_ref().map(|t| if show_token { t.clone() } else { redact(t) });
            let env_override = config::env_overrides();
            let local_cache = effective
                .as_ref()
                .map(|c| c.local_cache)
                .or(file.local_cache)
                .unwrap_or(true);
            let data = json!({
                "path": path,
                "exists": path.exists(),
                "api_url": effective.as_ref().map(|c| c.api_url.clone()).or(file.api_url),
                "api_token": shown_token,
                "api_token_kept_in": "keyring",
                "poll_seconds": effective.as_ref().map(|c| c.poll_seconds).or(file.poll_seconds),
                "local_cache": local_cache,
                "env_overrides": env_override,
            });
            let human = format!(
                "path:         {}\napi_url:      {}\napi_token:    {}\npoll_seconds: {}\nlocal_cache:  {}{}",
                path.display(),
                data["api_url"].as_str().unwrap_or("(not set)"),
                data["api_token"].as_str().unwrap_or("(not set)"),
                data["poll_seconds"]
                    .as_u64()
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| format!("(default {})", config::DEFAULT_POLL_SECONDS)),
                local_cache,
                if env_override.is_empty() {
                    String::new()
                } else {
                    format!("\nenv overrides: {}", env_override.join(", "))
                }
            );
            Ok(Response::new(data, format!("Config at {}", path.display())).human(human))
        }
        ConfigCommand::Set { key, value } => {
            let mut file = config::read_file(&path)?.unwrap_or_default();
            config::migrate_secrets(&mut file)?;
            match key {
                ConfigKey::ApiUrl => {
                    if !value.starts_with("http://") && !value.starts_with("https://") {
                        return Err(CliError::usage("api_url must start with https://"));
                    }
                    file.api_url = Some(value.trim_end_matches('/').to_string());
                    let _ = config::wipe_local_cache();
                }
                ConfigKey::ApiToken => {
                    cloudmail_api::keyring::set(
                        cloudmail_api::keyring::API_TOKEN,
                        "Cloudmail API token",
                        value.trim(),
                    )?;
                    let _ = config::wipe_local_cache();
                    return Ok(
                        Response::new(json!({ "kept_in": "keyring" }), "Updated the API token in the keyring")
                            .crumbs(vec![crumb("status", "cloudmail status", "Check the connection")]),
                    );
                }
                ConfigKey::PollSeconds => {
                    file.poll_seconds = Some(
                        value
                            .parse()
                            .map_err(|_| CliError::usage("poll_seconds must be a number"))?,
                    );
                }
                ConfigKey::LocalCache => {
                    let enabled = value
                        .parse::<bool>()
                        .map_err(|_| CliError::usage("local_cache must be true or false"))?;
                    file.local_cache = Some(enabled);
                    if !enabled {
                        let _ = config::wipe_local_cache();
                    }
                }
            }
            let written = config::save(&file)?;
            Ok(
                Response::new(json!({ "path": written }), format!("Updated {}", written.display()))
                    .crumbs(vec![crumb("status", "cloudmail status", "Check the connection")]),
            )
        }
    }
}

fn redact(t: &str) -> String {
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= 8 {
        return "********".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

pub fn commands() -> Response {
    let tree = docs::commands_json(&Cli::command());
    let n = tree["commands"].as_array().map(|a| a.len()).unwrap_or(0);
    let text = docs::commands_text(&tree);
    let ids = tree["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["command"].as_str().map(str::to_string))
        .collect();
    Response::new(tree, format!("{n} commands"))
        .human(text)
        .ids(ids)
        .crumbs(vec![crumb(
            "guide",
            "cloudmail agent-guide",
            "Scripting and agent guide",
        )])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_tokens() {
        assert_eq!(redact("0123456789abcdef"), "0123…cdef");
        assert_eq!(redact("short"), "********");
        assert_eq!(redact("aéééééééééz"), "aééé…éééz");
    }
}
