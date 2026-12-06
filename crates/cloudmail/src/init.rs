//! `cloudmail init`: getting started in one command. At a terminal it asks, in order: an invite link,
//! then your own addresses (setup, which also moves a domain onto Cloudflare). Piped, it does what its
//! flags say, and with none reports what's set up and what's next.

use serde_json::{Value, json};

use cloudmail_api::config;

use crate::Ctx;
use crate::cli::{ConnectArgs, InitArgs, SetupArgs};
use crate::output::{Breadcrumb, CliResult, bold, crumb, dim, prompt};
use crate::{admin, setup};

/// One thing init did, or tried to.
fn step(name: &str, result: CliResult) -> Value {
    match result {
        Ok(r) => json!({ "step": name, "ok": true, "summary": r.summary, "data": r.data }),
        Err(e) => json!({ "step": name, "ok": false, "error": e.json()["error"] }),
    }
}

fn say(interactive: bool, v: &Value) {
    if !interactive {
        return;
    }
    match v["ok"].as_bool() {
        Some(true) => eprintln!("  ✓ {}", v["summary"].as_str().unwrap_or("done")),
        _ => {
            eprintln!("  ✗ {}", v["error"]["message"].as_str().unwrap_or("failed"));
            if let Some(h) = v["error"]["hint"].as_str() {
                eprintln!("    {}", dim(h));
            }
        }
    }
}

fn has_worker() -> bool {
    config::load().is_ok()
}

fn setup_args(args: &InitArgs, mailboxes: Vec<String>) -> SetupArgs {
    SetupArgs {
        mailboxes,
        forward_to: args.forward_to.clone(),
        yes: args.yes,
        account: args.account.clone(),
        dry_run: false,
        force: false,
        mailbox_flags: Vec::new(),
        name: "cloudmail".into(),
        worker_dir: None,
        cf: "npx cf".into(),
    }
}

pub fn run(ctx: &Ctx, args: &InitArgs) -> CliResult {
    let interactive = ctx.interactive();
    let asked = args.connect.is_some() || !args.mailboxes.is_empty();
    let guided = interactive && !asked;
    let mut steps = Vec::new();

    if guided {
        eprintln!(
            "{}\nEnter skips any question; you can do each later.\n",
            bold("Let's set up Cloudmail.")
        );
    }

    // 1. Someone else's worker, with their invite link.
    let invite = match &args.connect {
        Some(link) => Some(link.clone()),
        None if guided && !has_worker() => Some(prompt(
            "Did someone invite you? Paste the invite link (or press Enter):",
        )?)
        .filter(|l| !l.is_empty()),
        None => None,
    };
    if let Some(invite) = invite {
        let v = step("connect", admin::connect(&ConnectArgs { invite, force: false }));
        say(interactive, &v);
        steps.push(v);
    }

    // 2. Your own domains, on your own Cloudflare account.
    let mailboxes = if !args.mailboxes.is_empty() {
        args.mailboxes.clone()
    } else if guided && !has_worker() {
        eprintln!(
            "\nYour own domain: Cloudmail runs on your Cloudflare account (free to receive; sending needs Workers Paid).\nA domain not on Cloudflare yet is moved there, keeping its website and current mail working."
        );
        prompt("Addresses to receive mail at, e.g. you@example.com support@example.com:direct (or press Enter):")?
            .split_whitespace()
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    };
    if !mailboxes.is_empty() {
        let v = step("setup", setup::run(&setup_args(args, mailboxes), interactive));
        say(interactive, &v);
        steps.push(v);
    }

    let worker = has_worker();
    let failed = steps.iter().filter(|s| s["ok"] == false).count();
    let mut summary = if worker {
        "Your Cloudmail worker is ready".to_string()
    } else {
        "Nothing set up yet".to_string()
    };
    if failed > 0 {
        summary.push_str(&format!("; {failed} step{} failed", if failed == 1 { "" } else { "s" }));
    }

    let mut crumbs: Vec<Breadcrumb> = Vec::new();
    if worker {
        crumbs.push(crumb("inbox", "cloudmail inbox", "Your Inbox"));
        crumbs.push(crumb(
            "screener",
            "cloudmail screener",
            "Senders waiting for a yes or no",
        ));
    }
    if !worker {
        crumbs.push(crumb(
            "connect",
            "cloudmail init --connect '<invite link>'",
            "Invited? Connect with the link",
        ));
        crumbs.push(crumb(
            "setup",
            "cloudmail setup you@yourdomain.com --dry-run",
            "Your own domains on your Cloudflare account (preview first; a domain not on Cloudflare is added)",
        ));
    }
    let mut human = String::new();
    if !guided {
        for s in &steps {
            let mark = if s["ok"] == true { "✓" } else { "✗" };
            let text = s["summary"].as_str().or(s["error"]["message"].as_str()).unwrap_or("");
            human.push_str(&format!("{mark} {}: {text}\n", s["step"].as_str().unwrap_or("")));
        }
    }
    human.push_str(&format!("\n{summary}."));
    if worker {
        human.push_str("\nOpen Cloudmail from your app launcher, or run `cloudmail inbox`.");
    } else {
        human.push_str("\nRun `cloudmail init` again whenever you're ready.");
    }
    Ok(
        crate::output::Response::new(json!({ "worker": worker, "steps": steps }), summary)
            .human(human.trim_start().to_string())
            .crumbs(crumbs),
    )
}
