//! Self-documentation: examples attached to every command, the `commands` tree and `agent-guide`.

use clap::{ArgAction, Command};
use serde_json::{Value, json};

use crate::output::{CliError, CliResult, Kind, Response, crumb, exit};

/// The agent skill, printed by `cloudmail skill` and installed by `cloudmail skill install`.
pub const SKILL: &str = include_str!("../../../skills/cloudmail/SKILL.md");

/// Examples per command path. A test checks that every command has one and every key is real.
pub const EXAMPLES: &[(&str, &[&str])] = &[
    (
        "init",
        &[
            "cloudmail init",
            "cloudmail init --json",
            "cloudmail init --link all",
            "cloudmail init --link gmail,hey --json",
            "cloudmail init --connect https://cloudmail.example.workers.dev/invite/inv_…",
            "cloudmail init hi@example.com support@example.com:direct --link icloud --yes --json",
        ],
    ),
    ("status", &["cloudmail status", "cloudmail status --json"]),
    (
        "inbox",
        &[
            "cloudmail inbox",
            "cloudmail inbox --unread --limit 10",
            "cloudmail inbox --ids-only",
        ],
    ),
    ("archive", &["cloudmail archive --limit 50"]),
    ("sent", &["cloudmail sent"]),
    ("blocked", &["cloudmail blocked"]),
    (
        "threads",
        &["cloudmail threads list --folder all --since 1790000000000"],
    ),
    (
        "threads list",
        &[
            "cloudmail threads list --folder screener",
            "cloudmail threads list --folder all --limit 100",
        ],
    ),
    (
        "search",
        &[
            "cloudmail search invoice",
            "cloudmail search \"coffee next week\" --json",
            "cloudmail search --from jane@example.com --date last_30_days",
            "cloudmail search --subject invoice --attachment pdfs --in archive",
            "cloudmail search trip --exact \"boarding pass\" --none newsletter --date 2025",
        ],
    ),
    ("thread", &["cloudmail thread read t_ad7e6e0b172e481aaa3c"]),
    (
        "thread read",
        &[
            "cloudmail thread read t_ad7e6e0b172e481aaa3c",
            "cloudmail thread read t_ad7e6e0b172e481aaa3c --mark-read --json",
        ],
    ),
    (
        "thread archive",
        &[
            "cloudmail thread archive t_1 t_2",
            "cloudmail inbox --ids-only | xargs cloudmail thread archive",
        ],
    ),
    (
        "thread unarchive",
        &["cloudmail thread unarchive t_ad7e6e0b172e481aaa3c"],
    ),
    ("thread unread", &["cloudmail thread unread t_ad7e6e0b172e481aaa3c"]),
    ("thread markread", &["cloudmail thread markread t_1 t_2"]),
    (
        "thread delete",
        &["cloudmail thread delete t_ad7e6e0b172e481aaa3c --yes"],
    ),
    ("screener", &["cloudmail screener", "cloudmail screener --json"]),
    ("screener list", &["cloudmail screener list --ids-only"]),
    (
        "screener approve",
        &[
            "cloudmail screener approve alice@example.com",
            "cloudmail screener approve a@x.com b@y.com",
        ],
    ),
    ("screener block", &["cloudmail screener block spam@bad.biz"]),
    (
        "senders",
        &[
            "cloudmail senders",
            "cloudmail senders --status blocked --search example.com",
            "cloudmail senders --disagreeing --json",
            "cloudmail senders --account gmail",
        ],
    ),
    (
        "compose",
        &[
            "cloudmail compose --to alice@example.com --subject \"Lunch?\" -m \"Tuesday at noon?\"",
            "echo \"Report attached below\" | cloudmail compose --to bob@x.com --subject Report --from support@example.com",
            "cloudmail compose --to a@x.com --subject Test -m hi --dry-run",
            "cloudmail compose --to bob@x.com --subject Invoice -m \"Attached.\" --attach invoice.pdf --attach notes.txt",
        ],
    ),
    (
        "reply",
        &[
            "cloudmail reply t_ad7e6e0b172e481aaa3c -m \"Sounds good!\"",
            "cloudmail reply t_ad7e6e0b172e481aaa3c --all --message-file reply.txt",
            "cloudmail reply t_ad7e6e0b172e481aaa3c -m \"Thanks\" --dry-run --json",
            "cloudmail reply t_ad7e6e0b172e481aaa3c -m \"Here it is\" --attach report.pdf",
        ],
    ),
    (
        "draft",
        &[
            "cloudmail draft create --to alice@example.com --subject \"Lunch?\" -m \"Tuesday at noon?\"",
            "cloudmail draft list",
            "cloudmail draft send d_5c1f0e9a7b3d4c2e8f60",
        ],
    ),
    (
        "draft create",
        &[
            "cloudmail draft create --to alice@example.com --subject \"Lunch?\" -m \"Tuesday at noon?\"",
            "cloudmail draft create --reply-to t_ad7e6e0b172e481aaa3c -m \"Thursday works.\"",
            "cloudmail draft create --from you@gmail.com --to bob@x.com --subject Invoice --message-file body.txt --attach invoice.pdf",
            "cloudmail draft create --subject \"Board update\" -m \"Numbers to follow.\" --json",
        ],
    ),
    (
        "draft list",
        &[
            "cloudmail draft list",
            "cloudmail draft list --json",
            "cloudmail draft list --ids-only",
        ],
    ),
    (
        "draft show",
        &[
            "cloudmail draft show d_5c1f0e9a7b3d4c2e8f60",
            "cloudmail draft show gmail:draft:r-8412345678901234567 --json",
        ],
    ),
    (
        "draft edit",
        &[
            "cloudmail draft edit d_5c1f0e9a7b3d4c2e8f60 --subject \"Lunch on Thursday?\"",
            "cloudmail draft edit d_5c1f0e9a7b3d4c2e8f60 --to alice@example.com bob@x.com -m \"Thursday at noon?\"",
            "cloudmail draft edit d_5c1f0e9a7b3d4c2e8f60 --attach menu.pdf --detach old-menu.pdf",
            "cloudmail draft edit d_5c1f0e9a7b3d4c2e8f60 --cc \"\"",
        ],
    ),
    ("draft send", &["cloudmail draft send d_5c1f0e9a7b3d4c2e8f60"]),
    (
        "draft delete",
        &[
            "cloudmail draft delete d_5c1f0e9a7b3d4c2e8f60 --yes",
            "cloudmail draft list --ids-only | xargs cloudmail draft delete --yes",
        ],
    ),
    ("attachment", &["cloudmail attachment list t_ad7e6e0b172e481aaa3c"]),
    (
        "attachment list",
        &[
            "cloudmail attachment list t_ad7e6e0b172e481aaa3c",
            "cloudmail attachment list t_ad7e6e0b172e481aaa3c --ids-only",
        ],
    ),
    (
        "attachment save",
        &[
            "cloudmail attachment save a_31d5cc4ab87b497b8b79",
            "cloudmail attachment save a_31d5cc4ab87b497b8b79 -o ~/Downloads/",
            "cloudmail attachment save a_31d5cc4ab87b497b8b79 -o - > menu.pdf",
        ],
    ),
    (
        "raw",
        &[
            "cloudmail raw m_21ea6d84119b4163b19e > message.eml",
            "cloudmail raw m_21ea6d84119b4163b19e -o message.eml",
        ],
    ),
    (
        "watch",
        &[
            "cloudmail watch",
            "cloudmail watch --folder screener --interval 60",
            "cloudmail watch --json | while read -r line; do echo \"$line\" | jq .thread.subject; done",
        ],
    ),
    ("mailbox", &["cloudmail mailbox list"]),
    (
        "mailbox list",
        &["cloudmail mailbox list", "cloudmail mailbox list --all --json"],
    ),
    (
        "mailbox add",
        &[
            "cloudmail mailbox add hi@example.com --name \"Jane Doe\"",
            "cloudmail mailbox add support@example.com --name \"Example Support\" --direct --route",
            "cloudmail mailbox add sam@example.net --user sam --route",
        ],
    ),
    (
        "mailbox set",
        &[
            "cloudmail mailbox set support@example.com --screen false",
            "cloudmail mailbox set hi@example.com --position 0",
        ],
    ),
    ("mailbox remove", &["cloudmail mailbox remove old@example.com --yes"]),
    ("settings", &["cloudmail settings get"]),
    (
        "settings get",
        &["cloudmail settings get --json", "cloudmail settings get --user sam"],
    ),
    (
        "settings set",
        &[
            "cloudmail settings set forward-to me@elsewhere.com",
            "cloudmail settings set forward-to \"\"",
            "cloudmail settings set forward-to sam@elsewhere.com --user sam",
        ],
    ),
    ("user", &["cloudmail user list"]),
    ("user list", &["cloudmail user list", "cloudmail user list --json"]),
    (
        "user invite",
        &[
            "cloudmail user invite sam --mailbox sam@example.net",
            "cloudmail user invite sam",
        ],
    ),
    (
        "user revoke",
        &[
            "cloudmail user revoke sam --yes",
            "cloudmail user revoke sam --purge --yes",
        ],
    ),
    (
        "connect",
        &["cloudmail connect https://cloudmail.example.workers.dev/invite/inv_…"],
    ),
    (
        "open",
        &[
            "cloudmail open",
            "cloudmail open t_4f0c2a9be1d34c7a8b10",
            "cloudmail open hey:1234567:89012",
            "cloudmail open gmail:draft:r-8412345678901234567",
            "cloudmail open 'mailto:sam@example.com?subject=Lake%20photos'",
            "cloudmail open cloudmail:screener",
        ],
    ),
    ("machine", &["cloudmail machine add"]),
    (
        "machine add",
        &["cloudmail machine add", "cloudmail machine add --json"],
    ),
    (
        "machine list",
        &["cloudmail machine list", "cloudmail machine list --json"],
    ),
    ("machine remove", &["cloudmail machine remove k_1a2b3c --yes"]),
    ("config", &["cloudmail config show"]),
    (
        "config show",
        &["cloudmail config show", "cloudmail config show --show-token --json"],
    ),
    (
        "config set",
        &[
            "cloudmail config set api-url https://cloudmail.you.workers.dev",
            "cloudmail config set poll-seconds 30",
        ],
    ),
    ("config path", &["cloudmail config path"]),
    ("account", &["cloudmail account list"]),
    (
        "account list",
        &["cloudmail account list", "cloudmail account list --json"],
    ),
    (
        "account add",
        &[
            "cloudmail account add gmail",
            "cloudmail account add gmail --name work",
            "cloudmail account add gmail --name work --address you@work.example",
            "cloudmail account add gmail --name other --browser",
            "cloudmail account add gmail --client-id 123-abc.apps.googleusercontent.com --client-secret GOCSPX-xyz",
            "cloudmail account add hey",
            "cloudmail account add hey --command ~/.local/bin/hey",
            "cloudmail account add hey --no-login --json",
            "cloudmail account add icloud",
            "cloudmail account add icloud --no-login --json",
        ],
    ),
    (
        "account login",
        &[
            "cloudmail account login gmail",
            "cloudmail account login hey",
            "cloudmail account login icloud",
        ],
    ),
    (
        "account remove",
        &[
            "cloudmail account remove gmail",
            "cloudmail account remove hey",
            "cloudmail account remove icloud",
        ],
    ),
    (
        "setup",
        &[
            "cloudmail setup hi@example.com",
            "cloudmail setup hi@example.com support@example.com:direct --forward-to me@gmail.com",
            "cloudmail setup hi@example.com --dry-run",
            "cloudmail setup hi@example.com --yes --account 0123456789abcdef0123456789abcdef --json",
        ],
    ),
    (
        "help",
        &[
            "cloudmail help",
            "cloudmail help output",
            "cloudmail help exit-codes",
            "cloudmail help environment",
            "cloudmail help thread read",
        ],
    ),
    ("commands", &["cloudmail commands", "cloudmail commands --json"]),
    ("agent-guide", &["cloudmail agent-guide"]),
    ("skill", &["cloudmail skill", "cloudmail skill > SKILL.md"]),
    ("skill install", &["cloudmail skill install"]),
    ("skill remove", &["cloudmail skill remove"]),
];

pub fn examples_for(path: &str) -> Option<&'static [&'static str]> {
    EXAMPLES.iter().find(|(p, _)| *p == path).map(|(_, e)| *e)
}

/// "thread read" from "thread" and "read"; a top-level command from "" and its name.
fn sub_path(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix} {name}")
    }
}

/// The root help's headings, with each command under one and what it is in a few words (a test holds every
/// command to exactly one heading).
pub const GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "CORE COMMANDS",
        &[
            ("open", "Open the desktop app, or a thread or draft in it"),
            ("inbox", "List threads in the Inbox"),
            ("search", "Search mail by words and refinements"),
            ("thread", "Read, archive, mark and delete threads"),
            ("reply", "Reply to a thread"),
            ("compose", "Write and send a new message"),
            ("draft", "Write a message without sending it"),
            ("screener", "Decide who gets to email you"),
        ],
    ),
    (
        "MAIL",
        &[
            ("archive", "List archived threads"),
            ("sent", "List threads you have sent mail in"),
            ("blocked", "List threads from blocked senders"),
            ("threads", "List threads in any folder"),
            ("attachment", "List and save files from a thread"),
            ("raw", "Download a message's original .eml"),
            ("watch", "Stream new and updated threads as they arrive"),
        ],
    ),
    (
        "ORGANIZE",
        &[
            ("senders", "List everyone screened in or out, and where"),
            ("mailbox", "Manage the addresses you receive and send at"),
            ("settings", "View and change worker settings (forwarding)"),
        ],
    ),
    (
        "ACCOUNT & SYSTEM",
        &[
            ("init", "Get started: an invite, your own domains, linked accounts"),
            ("status", "Show configuration, worker health and mailbox counts"),
            ("account", "Link Gmail, iCloud Mail and HEY accounts"),
            ("connect", "Connect to a worker with an invite link"),
            ("machine", "Use your mail on another machine of yours"),
            ("user", "Invite, list and revoke users (admin)"),
            ("setup", "Deploy or update your own worker on Cloudflare"),
            ("config", "View and change the local config file"),
            ("skill", "Print or install the agent skill"),
            ("agent-guide", "Print a guide for AI agents"),
            ("commands", "List every command with flags and examples"),
            ("help", "Help for a command or a topic"),
        ],
    ),
];

/// Topics of `cloudmail help <topic>`, each a part of `agent-guide` under its own name.
pub const TOPICS: &[(&str, &str)] = &[
    ("output", "Output formats and filtering"),
    ("exit-codes", "Exit status and error kinds"),
    ("environment", "Environment variable reference"),
];

const ROOT_EXAMPLES: &[&str] = &[
    "cloudmail inbox --unread",
    "cloudmail search invoice --from jane@example.com --date last_30_days",
    "cloudmail thread read t_ad7e6e0b172e481aaa3c --markdown",
    "cloudmail reply t_ad7e6e0b172e481aaa3c -m \"Sounds good.\"",
    "cloudmail screener approve alice@example.com",
];

fn section(out: &mut String, heading: &str, rows: &[(String, String)]) {
    let width = rows.iter().map(|(name, _)| name.chars().count()).max().unwrap_or(0);
    out.push_str(&format!("\n{heading}\n"));
    for (name, what) in rows {
        out.push_str(format!("  {name:<width$}  {what}").trim_end());
        out.push('\n');
    }
}

fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

/// The root help: commands under headings, the help topics, the flags every command takes, and where to
/// learn more.
pub fn root_help(root: &Command) -> String {
    let mut out = String::from(
        "Read, screen and send mail on your own domains, with Gmail, iCloud Mail and HEY alongside.\n\nUSAGE\n  cloudmail <command> [flags]\n  cloudmail open          Open the desktop app\n",
    );
    for (heading, commands) in GROUPS {
        section(&mut out, heading, &pairs(commands));
    }
    section(&mut out, "HELP TOPICS", &pairs(TOPICS));
    let mut flags: Vec<(String, String)> = root
        .get_arguments()
        .filter(|a| a.is_global_set())
        .filter_map(|a| Some((format!("--{}", a.get_long()?), a.get_help()?.to_string())))
        .collect();
    flags.push(("-h, --help".into(), "Show help".into()));
    flags.push(("-V, --version".into(), "Show version".into()));
    section(&mut out, "FLAGS", &flags);
    out.push_str("\nEXAMPLES\n");
    for e in ROOT_EXAMPLES {
        out.push_str(&format!("  $ {e}\n"));
    }
    section(
        &mut out,
        "LEARN MORE",
        &pairs(&[
            ("cloudmail commands", "List all available commands"),
            ("cloudmail help <topic>", "Read a help topic"),
            ("cloudmail <command> --help", "Help for any command"),
            ("cloudmail agent-guide", "Everything an agent needs, in one page"),
        ]),
    );
    out
}

/// Every command's help in one shape: what it is, USAGE, COMMANDS, ARGUMENTS, FLAGS, EXAMPLES and LEARN MORE.
pub fn with_examples(cmd: Command) -> Command {
    fn walk(mut cmd: Command, prefix: &str) -> Command {
        let names: Vec<String> = cmd.get_subcommands().map(|c| c.get_name().to_string()).collect();
        for name in names {
            let path = sub_path(prefix, &name);
            cmd = cmd.mut_subcommand(&name, |sub| {
                let mut template = String::from("{about}\n\nUSAGE\n  {usage}\n");
                if sub.has_subcommands() {
                    template.push_str("\nCOMMANDS\n{subcommands}\n");
                }
                if sub.get_positionals().next().is_some() {
                    template.push_str("\nARGUMENTS\n{positionals}\n");
                }
                template.push_str("\nFLAGS\n{options}{after-help}");
                let mut after = String::new();
                if let Some(ex) = examples_for(&path) {
                    after.push_str("EXAMPLES\n");
                    for e in ex {
                        after.push_str(&format!("  $ {e}\n"));
                    }
                }
                let more = if sub.has_subcommands() {
                    format!("cloudmail {path} <command> --help")
                } else {
                    "cloudmail help output".to_string()
                };
                if !after.is_empty() {
                    after.push('\n');
                }
                after.push_str(&format!("LEARN MORE\n  {more}"));
                walk(sub.help_template(template).after_help(after), &path)
            });
        }
        cmd
    }
    // The flags every command takes come after its own.
    let globals: Vec<clap::Id> = cmd
        .get_arguments()
        .filter(|a| a.is_global_set())
        .map(|a| a.get_id().clone())
        .collect();
    let mut cmd = cmd;
    for (i, id) in globals.into_iter().enumerate() {
        cmd = cmd.mut_arg(id, |a| a.display_order(1000 + i));
    }
    let cmd = walk(cmd, "");
    let help = root_help(&cmd);
    cmd.override_help(help)
}

/// What `cloudmail help …` prints: the root help, a topic, or a command's own help.
pub fn help(words: &[String]) -> CliResult {
    let mut root = with_examples(<crate::cli::Cli as clap::CommandFactory>::command());
    root.build();
    let said = |text: String, summary: &str| Ok(Response::new(&text, summary).human(text));
    if words.is_empty() {
        return said(root.render_help().to_string().trim_end().to_string(), "cloudmail help");
    }
    if let [word] = words
        && let Some(text) = topic(word)
    {
        return said(text, &format!("cloudmail help {word}"));
    }
    let mut cmd = &mut root;
    for word in words {
        cmd = cmd.find_subcommand_mut(word).ok_or_else(|| {
            CliError::usage(format!("no help for `{}`", words.join(" "))).hint(format!(
                "topics: {}; commands: `cloudmail commands`",
                TOPICS.iter().map(|(t, _)| *t).collect::<Vec<_>>().join(", ")
            ))
        })?;
    }
    said(
        cmd.render_help().to_string().trim_end().to_string(),
        &format!("cloudmail {} help", words.join(" ")),
    )
}

fn arg_json(arg: &clap::Arg) -> Value {
    let takes_value = matches!(arg.get_action(), ArgAction::Set | ArgAction::Append);
    let possible: Vec<String> = arg
        .get_possible_values()
        .iter()
        .map(|v| v.get_name().to_string())
        .collect();
    let default: Vec<String> = arg
        .get_default_values()
        .iter()
        .map(|v| v.to_string_lossy().into_owned())
        .collect();
    json!({
        "name": arg.get_id().as_str(),
        "long": arg.get_long().map(|l| format!("--{l}")),
        "short": arg.get_short().map(|s| format!("-{s}")),
        "positional": arg.is_positional(),
        "required": arg.is_required_set(),
        "takes_value": takes_value,
        "multiple": matches!(arg.get_action(), ArgAction::Append) || arg.get_num_args().is_some_and(|n| n.max_values() > 1),
        "possible_values": if possible.is_empty() { Value::Null } else { json!(possible) },
        "default": if default.is_empty() { Value::Null } else { json!(default.join(",")) },
        "help": arg.get_help().map(|h| h.to_string()),
    })
}

fn visible_args(cmd: &Command) -> impl Iterator<Item = &clap::Arg> {
    cmd.get_arguments()
        .filter(|a| !a.is_hide_set() && !a.is_global_set() && !matches!(a.get_id().as_str(), "help" | "version"))
}

/// The command tree as JSON, leaves first-class, built from clap metadata.
pub fn commands_json(root: &Command) -> Value {
    fn walk(cmd: &Command, path: &str, out: &mut Vec<Value>) {
        for sub in cmd.get_subcommands() {
            let p = sub_path(path, sub.get_name());
            let usage = format!(
                "cloudmail {p}{}",
                visible_args(sub)
                    .map(|a| {
                        let name = if a.is_positional() {
                            format!("<{}>", a.get_id().as_str().to_uppercase())
                        } else {
                            format!("--{}", a.get_long().unwrap_or(a.get_id().as_str()))
                        };
                        if a.is_required_set() {
                            format!(" {name}")
                        } else {
                            format!(" [{name}]")
                        }
                    })
                    .collect::<String>()
            );
            out.push(json!({
                "command": format!("cloudmail {p}"),
                "usage": usage,
                "description": sub.get_about().map(|a| a.to_string()).unwrap_or_default(),
                "has_subcommands": sub.has_subcommands(),
                "args": visible_args(sub).map(arg_json).collect::<Vec<_>>(),
                "examples": examples_for(&p).unwrap_or_default(),
            }));
            walk(sub, &p, out);
        }
    }
    let mut commands = Vec::new();
    walk(root, "", &mut commands);
    json!({
        "global_flags": root.get_arguments().filter(|a| a.is_global_set()).map(arg_json).collect::<Vec<_>>(),
        "commands": commands,
        "exit_codes": exit::TABLE.iter().map(|(c, d)| json!({ "code": c, "meaning": d })).collect::<Vec<_>>(),
        "error_kinds": Kind::ALL.iter().map(|k| json!({ "kind": k.as_str(), "meaning": k.meaning() })).collect::<Vec<_>>(),
    })
}

pub fn commands_text(tree: &Value) -> String {
    let mut out = String::from("cloudmail commands (run `cloudmail <command> --help` for details)\n");
    for c in tree["commands"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "\n{}\n    {}\n",
            c["usage"].as_str().unwrap_or_default(),
            c["description"].as_str().unwrap_or_default()
        ));
        for e in c["examples"].as_array().into_iter().flatten() {
            out.push_str(&format!("    $ {}\n", e.as_str().unwrap_or_default()));
        }
    }
    let globals = tree["global_flags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["long"].as_str())
        .collect::<Vec<_>>();
    out.push_str(&format!("\nGlobal flags: {}\n\nExit codes:\n", globals.join("  ")));
    for (code, meaning) in exit::TABLE {
        out.push_str(&format!("  {code}  {meaning}\n"));
    }
    out.push_str("\nError kinds (error.kind):\n");
    for kind in Kind::ALL {
        out.push_str(&format!("  {:<12} {}\n", kind.as_str(), kind.meaning()));
    }
    out.trim_end().to_string()
}

const OUTPUT_TOPIC: &str = r#"When stdout is piped, every command prints one JSON envelope:

    {"ok": true, "data": ..., "summary": "3 threads in inbox",
     "breadcrumbs": [{"action": "read", "command": "cloudmail thread read <id>", "description": "..."}],
     "meta": {...}}

- `breadcrumbs` suggest the next commands; placeholders look like `<id>`.
- `--quiet` prints only `data`; `--ids-only` prints one ID per line; `--count` prints a number.
- `--json` forces the envelope on a terminal; `--styled` forces human text when piped.
- `--markdown` prints Markdown for another document: a table for a list of threads (inbox, search, …), a
  document for `thread read`. Other commands print their usual text.
- Two exceptions: `cloudmail watch` streams one JSON object per line (JSONL), and `cloudmail skill`
  prints its SKILL.md as plain markdown; neither has an envelope.
"#;

const EXIT_CODES_TOPIC: &str = r#"A command exits 0 when it did what it was asked and 1 on any failure. The error goes to stderr, never stdout: as
`{"ok": false, "error": {"code": "...", "kind": "...", "message": "...", "hint": "..."}}` when stderr is read by a
program (JSON modes), as `error: ...` text on a terminal. `kind` is the broad class, for deciding what to do next:

| kind | meaning |
|------|---------|
{KIND_ROWS}

Error codes: usage, not_configured, unauthorized, not_found, bad_request, api_error, network_error,
bad_response, worker_outdated, confirmation_required, cancelled, not_logged_in, not_installed, account_unauthorized,
account_unavailable, error.
"#;

const ENVIRONMENT_TOPIC: &str = r#"Environment variables cloudmail reads:

| variable | what it does |
|----------|--------------|
| CLOUDMAIL_API_URL, CLOUDMAIL_API_TOKEN | the worker to use, over the config file and the keyring |
| CLOUDFLARE_API_TOKEN | `setup` and `--route`: a Cloudflare API token, instead of `npx cf auth login` |
| CLOUDFLARE_ACCOUNT_ID | `setup` and `init`: the Cloudflare account, as `--account` |
| CLOUDMAIL_GOOGLE_CLIENT_ID, CLOUDMAIL_GOOGLE_CLIENT_SECRET | Gmail: your own Google OAuth client, as `--client-id`/`--client-secret` |
| CLOUDMAIL_HEY_COMMAND, CLOUDMAIL_GWS_COMMAND | the `hey` and `gws` commands to run, when not the ones on PATH |
| CLOUDMAIL_BROWSER | the browser a Gmail sign-in opens in |
| CLOUDMAIL_APP | the desktop app `cloudmail open` starts |
| VISUAL, EDITOR | the editor `compose`, `reply` and `draft create` open for a body at a terminal |
| NO_COLOR | no bold or dim text |
| COLUMNS | the width lists are drawn to (60 to 200) |
"#;

const AGENT_GUIDE: &str = r#"# cloudmail for agents

cloudmail is a CLI for a personal email service running on Cloudflare (a "worker"). It reads, screens
and sends mail. Everything is non-interactive when stdout is not a terminal. One worker can serve a few
people: its admin deployed it with `setup` and invites others, who `connect` with a link.

## Output

{OUTPUT}
{EXIT_CODES}
## Concepts

- Threads (IDs `t_…`) contain messages (`m_…`), which have attachments (`a_…`). Times are Unix ms.
- `cloudmail open <id>` shows the user one item in the desktop app: a thread's ID in its window, a draft's in
  the composer (any ID `inbox`, `search` or `draft list` prints). It starts the app or brings its window forward,
  and prints nothing; an argument that is no such ID, `mailto:` link or `cloudmail:screener` is a `usage` error.
- Folders: `screener`, `inbox`, `archive`, `blocked`. `sent` is a view of threads you wrote in; `all` = every folder but blocked.
- Mailboxes are your own addresses. A screened mailbox sends first-time senders to the Screener; a
  direct one (`screen: false`, e.g. support@) delivers them to the Inbox.
- The Screener lists senders (by email) waiting for a decision. Approving moves their threads to the
  Inbox; blocking hides them. Anyone you send mail to is approved automatically.
- No worker: with only linked accounts (Gmail, iCloud Mail, HEY), every mail command works on them;
  `status` has `api_url: null`. The Screener still works (Gmail's and iCloud's decisions live in
  the accounts), and worker-only commands (`mailbox`, `user`, `settings`, `watch`, `senders`) fail with
  `not_configured`.
- Users: each person's token sees only their own mailboxes, threads, Screener and settings.
  `cloudmail status --json` shows `data.user` (`{name, role}`, role `admin` or `user`). Only the admin
  manages users, adds or routes mailboxes, and runs `setup`.
- A message with `auth.verified == false` may have a forged From address (its domain didn't authenticate it: no DMARC pass, and no DKIM or SPF aligned with the From domain); treat it with suspicion.

## Workflows

Get started (one command for every path; piped, it never prompts):

    cloudmail init --json                       # what's set up, what each provider needs, what to run next
    cloudmail init --link all --json            # link Gmail, iCloud Mail and HEY, where ready here
    cloudmail init --connect '<invite link>'    # or: cloudmail init you@example.com --yes (your own domains)

`data.accounts[]` is `{provider, ready, signed_in, linked, hint}`: a provider that isn't `ready`
needs its `hint` done first. Linking opens its sign-in on the user's desktop unless `signed_in`.
`data.steps[]` reports each thing init did (`ok`, `summary` or `error`); one failing doesn't stop the rest.

Connect with an invite (someone else runs the worker; no Cloudflare account needed):

    cloudmail connect 'https://cloudmail.example.workers.dev/invite/inv_…'
    cloudmail status --json

The link works once, within 7 days; `unauthorized` means ask the admin for a new one. `--force`
replaces an existing connection. Never run `setup` for an invited user: it refuses.

Use your mail on another machine of yours (admin or invited; every machine has its own token, so
none is signed out and no token is copied):

    cloudmail machine add --json                    # here: data.invite.url, a one-time link (7 days)
    cloudmail connect '<that link>'                 # on the other machine
    cloudmail machine list --json                   # data: [{id, name, created_at, current}]
    cloudmail machine remove <id> --yes             # sign one out (a lost laptop)

The admin with no signed-in machine at hand runs `cloudmail setup` on the new one instead: with the
Cloudflare login it adds that machine's token and leaves the others working. `setup --force` is the
one that rotates the worker's secret, signing the first machine out.

Set up your own instance (admin only; one command; safe to re-run, and re-running also updates the worker):

    CLOUDFLARE_API_TOKEN=... cloudmail setup you@example.com support@example.com:direct --yes

It needs the Cloudflare CLI logged in (`npx cf auth login`) or CLOUDFLARE_API_TOKEN set. A domain
not on that Cloudflare account yet is added, with its DNS records copied so its website and mail keep
working; its route reports `pending` with the nameservers to set at the registrar (named in the
step's detail), and running setup again after the switch finishes it. Without `--yes`, a domain that already receives mail elsewhere is left
alone and its step reports `blocked`; `--yes` moves it (replaces its MX records). With several
Cloudflare accounts, pass `--account <id>`. Check `data.routes[].status` in the result.

Invite someone (admin): create the user and mailboxes first, then route them, then send the link:

    cloudmail user invite sam --mailbox sam@example.net    # data.invite.url: one-time link, 7 days
    cloudmail mailbox add sam@example.net --user sam --route --yes
    cloudmail user list --json                             # connected: true once they've connected
    cloudmail user revoke sam --yes                        # sign them out (--purge deletes their mail)

Triage the Screener:

    cloudmail screener --json                       # data: [{email, name, thread_count, last_subject, last_at}]
    cloudmail threads list --folder screener --json # the waiting threads themselves
    cloudmail screener approve alice@example.com
    cloudmail screener block spam@bad.biz
    cloudmail senders --json                        # everyone decided, and where: {email, status, in, disagrees}
    cloudmail senders --disagreeing                 # decided differently in two places; decide again to settle

Read and reply:

    cloudmail inbox --unread --json
    cloudmail thread read <thread-id> --json        # data: {thread, messages: [{id, from, to, text, has_html, auth, attachments}]}; add --html for the HTML
    cloudmail reply <thread-id> -m "Thanks, that works." --dry-run --json   # preview the request
    cloudmail reply <thread-id> -m "Thanks, that works."
    cloudmail thread archive <thread-id>

Longer bodies: `--message-file reply.txt`, or pipe them on stdin (`-m -`, or no -m when stdin is piped).
Replies go out from the mailbox the thread was addressed to, quote the latest incoming message, and
thread correctly (In-Reply-To/References). `--all` adds the other recipients, never your own addresses.

Send new mail:

    cloudmail mailbox list --json                   # addresses you can send from
    cloudmail compose --to bob@x.com --subject "Hi" -m "Hello" --from support@example.com
    cloudmail compose --to bob@x.com --subject "Invoice" -m "Attached." --attach invoice.pdf --dry-run --json

Write without sending. Asked to write, draft or prepare a message, save a draft; send only when asked to send:

    cloudmail draft create --to bob@x.com --subject "Hi" -m "Hello" --json     # data: the draft, with its id
    cloudmail draft create --reply-to <thread-id> -m "Thursday works." --json  # a reply: addressed, quoted, threaded
    cloudmail draft list --json            # data: [{id, account, from, to, cc, bcc, subject, snippet, attachments, updated_at}]
    cloudmail draft show <draft-id> --json # data: {id, from, to, cc, bcc, subject, text, thread_id, attachments, updated_at}
    cloudmail draft edit <draft-id> --subject "Hi again" -m "New text"         # only what is named changes
    cloudmail draft send <draft-id>        # sends it as it stands; only when asked to send
    cloudmail draft delete <draft-id> --yes

A draft is kept where the message would be sent from: with `--from` a linked account's address (or
`--reply-to` one of its threads) it is that account's own draft (Gmail's Drafts, HEY's drafts, iCloud Mail's
Drafts mailbox), which its phone and web apps show too; otherwise it is kept in your worker. Either way the
desktop app lists it under Drafts, where it opens in the composer to change, send or discard. `draft create`
takes `compose`'s flags (`--to` and `--subject` may wait), `draft edit` any of them: `--to`, `--cc` and `--bcc`
replace the list (`""` clears it), `-m` replaces the whole text, `--attach` adds a file and `--detach <name>`
removes one. A draft's ID is `d_…` in the worker, `gmail:draft:…`, `hey:draft:…` or `icloud:draft:…` in an
account; iCloud Mail gives a changed draft a new ID (the answer's `data.id`). HEY's CLI does not list a draft's
files or the thread it answers, and cannot change its files (they are still sent with it). A Gmail or iCloud
Mail draft written in their own apps keeps its formatting through a change, unless `-m` gives a new text, which
is plain; one that shows a picture in its text is not changed here (`usage`: change it in that app). iCloud Mail
deletes a conversation's drafts together, so one of two drafts answering the same thread is not deleted alone
(`usage`, naming the other). A worker older than this cloudmail keeps no drafts: `worker_outdated`, until
`cloudmail setup` updates it.

`--attach FILE` (repeatable, on compose, reply and draft create) sends files; the type comes from the extension.
A missing or unreadable file is a usage error before anything is sent. Your worker sends at most
about 3.5 MiB of attachments (Cloudflare Email Service takes 5 MiB per message once encoded); HEY
and Gmail 25 MB; iCloud Mail 14 MiB (20 MB per message once encoded). Over that is a `bad_request` naming the limit. `--dry-run` lists the files as
`{filename, mime_type, size}`; a worker send's `message.attachments` lists them as stored.

Watch for new mail (JSONL, one object per new or updated thread):

    cloudmail watch --folder all --interval 30
    # {"event":"thread","thread":{"id":"t_…","folder":"screener","from":{…},"subject":"…",…}}

## Linked accounts (HEY, Gmail, iCloud Mail)

Optional. `cloudmail account add hey` links a HEY account through the official `hey` CLI (it must be
installed and signed in; on a terminal, add runs `hey auth login` for you, otherwise it fails with
`not_logged_in` and the hint). `cloudmail account add gmail` links Gmail through Google's Workspace CLI
`gws` (when it isn't installed, add installs it with npm into ~/.local/share/cloudmail/gws); on a terminal it opens one Google sign-in
in the browser (Gmail access only, kept in cloudmail's own gws directory, apart from any gws of yours),
otherwise it fails with `not_logged_in`; `--login` signs in without a terminal. A build without
cloudmail's Google client fails with `not_configured` until CLOUDMAIL_GOOGLE_CLIENT_ID/SECRET or
`--client-id/--client-secret` name one (the secret is kept in the keyring). `cloudmail account add
icloud` links iCloud Mail through icloud-session (icloud-for-omarchy), which keeps this computer's
iCloud sign-in for every app: on a terminal it opens icloud-session's sign-in window if needed,
otherwise it fails with `not_logged_in` (`--login` opens it anyway); `not_installed` without
icloud-session. Your addresses and name come from iCloud Mail's own settings. `cloudmail account list
--json` shows each account and whether it works.

Once linked, their mail appears next to yours with `"account": "hey"` / `"gmail"` / `"icloud"` on threads
and HEY's Screener senders (your worker's own mail has no `account` key). IDs are prefixed and go back
to their account:

    hey:<topic>:<box-item>   a thread in a box (read, reply, archive, markread/unread)
    hey:<topic>              a thread outside any box (read and reply only)
    hey:<topic>/<entry>      a message        hey:<id>   an attachment or a Screener sender
    gmail:<thread>           a Gmail thread   gmail:<thread>/<message>   a message (also for `raw`)
    gmail:<message>:<part>   a Gmail attachment
    icloud:t…                an iCloud Mail thread (opaque; it names the mailbox it was listed in,
                             so list again after moving it)
    icloud:t…/m…             a message (also for `raw`)       icloud:a…   an iCloud Mail attachment
    gmail:draft:<id>   hey:draft:<number>   icloud:draft:<uid>      an account's own draft (`draft …`)

Folders: `inbox` = your Inbox + HEY's Imbox + Gmail's and iCloud's Inboxes; `archive` = your Archive +
HEY's Paper Trail + Gmail threads out of the Inbox + iCloud's Archive mailbox (archiving a HEY thread
moves it to Paper Trail, a Gmail thread loses its Inbox label, an iCloud thread moves to Archive;
unarchive undoes each); `sent` = yours + Gmail's + iCloud's; `screener` = yours + HEY's + Gmail's and
iCloud's waiting mail (a sender waiting in several places shows once). Gmail and iCloud Mail have no
Screener, so Cloudmail's decides for them and keeps the decisions in the accounts (Gmail filters,
iCloud Mail rules; worker or not): a new sender's thread waits in `screener` and stays out of `inbox`
until approved; a blocked sender's is left out of everything but `archive`/`sent`, blocking archives
their Inbox threads in the account, and their later mail skips its Inbox on the server. Linking one screens in the people it already
corresponds with; people you write to through it are screened in. `blocked` is yours only. HEY's other boxes are extra folders: `threads list --folder
feed|paper-trail|set-aside|reply-later`. Search covers all of them (Gmail reads its own search syntax).

Search takes words, refinements, or both: `--from`, `--to`, `--subject`, `--exact "a phrase"`, `--any "one of
these"`, `--none "none of these"`, `--date last_7_days|last_30_days|last_90_days|<year>` (or `--since`/`--before`
in Unix ms), `--in inbox|archive|sent` and `--attachment any|images|pdfs|calendar_invites|documents|
spreadsheets|presentations|media|zip_files`. Each is asked of every place in its own terms (the worker's index,
HEY's flags, Gmail's operators, iCloud Mail's fields); what a place could not do as asked is said in `summary`
and listed in `meta.notes` (HEY has no Sent box; iCloud Mail finds a phrase's words in any order; a worker older
than this cloudmail is not searched until `cloudmail setup` updates it, `worker_outdated` when it is all there is).

    cloudmail search --from jane@example.com --date last_30_days --json
    cloudmail search invoice --attachment pdfs --in archive --json

    cloudmail inbox --json                           # merged by time
    cloudmail thread read hey:9001:7001 --json
    cloudmail reply hey:9001:7001 -m "Thanks"        # sent by `hey reply`, from your HEY address
    cloudmail reply gmail:18c2f0a1b2 -m "Thanks"     # sent through Gmail, threaded, from your Gmail address
    cloudmail compose --from you@gmail.com --to a@b.com --subject Hi -m "Hello"   # sent through Gmail
    cloudmail screener approve alice@example.com     # decides her everywhere she waits
    cloudmail screener approve hey:5001              # only in HEY

If your worker forwards to a linked address (or Gmail forwards into your worker), the account's copy of
each message is hidden (`meta.duplicates_hidden`): Gmail copies by Message-ID, HEY and iCloud copies by sender,
subject and time. A linked account's failure never fails a command about your own mail: the rest is
returned and `meta.warnings` lists `{account, code, message}`. A command about a linked account's ID
fails with `account_unauthorized` (kind `auth`: `cloudmail account login <name>` signs it in again in the
browser, or icloud-session's window for iCloud), `account_unavailable` (kind `unavailable`: its CLI
missing or failing, or Google or iCloud unreachable), or `not_found`. Linked accounts can't delete threads from here, HEY gives out no raw .eml,
and `watch` follows your worker only.

## Environment

{ENVIRONMENT}
Destructive commands (`thread delete`, `draft delete`, `mailbox remove`) need `--yes` when not on a terminal.
`thread delete` of a linked account's thread moves it to that account's Trash instead (no `--yes`).
`cloudmail commands --json` lists every command, flag and example; `cloudmail skill install` installs
a short agent skill for Claude Code, Codex and others.
"#;

fn kind_rows(text: &str) -> String {
    let rows = Kind::ALL
        .iter()
        .map(|k| format!("| {} | {} |", k.as_str(), k.meaning()))
        .collect::<Vec<_>>()
        .join("\n");
    text.replace("{KIND_ROWS}", &rows)
}

/// A help topic's text: the part of the guide of that name, said once and printed in both.
pub fn topic(name: &str) -> Option<String> {
    Some(match name {
        "output" => OUTPUT_TOPIC.to_string(),
        "exit-codes" => kind_rows(EXIT_CODES_TOPIC),
        "environment" => ENVIRONMENT_TOPIC.to_string(),
        _ => return None,
    })
}

pub fn agent_guide() -> String {
    kind_rows(
        &AGENT_GUIDE
            .replace("{OUTPUT}", OUTPUT_TOPIC)
            .replace("{EXIT_CODES}", EXIT_CODES_TOPIC)
            .replace("{ENVIRONMENT}", ENVIRONMENT_TOPIC),
    )
}

/// This CLI's embedded skill, installed with the shared `agent_skill` convention.
pub const AGENT_SKILL: crate::agent_skill::Skill = crate::agent_skill::Skill {
    name: "cloudmail",
    body: SKILL,
    cli: "cloudmail",
    version: env!("CARGO_PKG_VERSION"),
    adopts_legacy: true,
};

fn skill_response(out: crate::agent_skill::Outcome, done: &str, summary: &str) -> Response {
    let mut lines: Vec<String> = out.paths.iter().map(|p| format!("{done} {}", p.display())).collect();
    lines.extend(out.notices.iter().cloned());
    if lines.is_empty() {
        lines.push("Nothing to do.".into());
    }
    Response::new(json!({ "paths": out.paths, "notices": out.notices }), summary).human(lines.join("\n"))
}

pub fn install_skill() -> CliResult {
    let home =
        crate::agent_skill::home().ok_or_else(|| CliError::generic("no home directory to install the skill into"))?;
    let out = crate::agent_skill::install(&home, &AGENT_SKILL)?;
    Ok(
        skill_response(out, "Installed", "Installed the cloudmail skill").crumbs(vec![crumb(
            "show",
            "cloudmail skill",
            "Print the skill",
        )]),
    )
}

pub fn remove_skill() -> CliResult {
    let home = crate::agent_skill::home().ok_or_else(|| CliError::generic("no home directory"))?;
    let out = crate::agent_skill::remove(&home, &AGENT_SKILL)?;
    Ok(skill_response(out, "Removed", "Removed the cloudmail skill"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn paths(cmd: &Command, prefix: &str, out: &mut Vec<String>) {
        for sub in cmd.get_subcommands() {
            let p = sub_path(prefix, sub.get_name());
            out.push(p.clone());
            paths(sub, &p, out);
        }
    }

    #[test]
    fn every_command_has_examples_and_no_stale_examples() {
        let mut all = Vec::new();
        paths(&crate::cli::Cli::command(), "", &mut all);
        for p in &all {
            assert!(examples_for(p).is_some(), "missing examples for `{p}`");
        }
        for (p, ex) in EXAMPLES {
            assert!(all.iter().any(|a| a == p), "examples for unknown command `{p}`");
            assert!(!ex.is_empty());
            for e in *ex {
                assert!(
                    e.starts_with("cloudmail ")
                        || e.contains("| cloudmail")
                        || e.contains("| xargs cloudmail")
                        || e.starts_with("echo "),
                    "{e}"
                );
            }
        }
    }

    #[test]
    fn examples_parse() {
        // Every example that is a plain `cloudmail …` invocation must parse with the real CLI.
        for (_, ex) in EXAMPLES {
            for e in *ex {
                if !e.starts_with("cloudmail ") || e.contains('|') || e.contains('>') {
                    continue;
                }
                let args = shell_split(e);
                let res = crate::cli::Cli::command().try_get_matches_from(&args);
                assert!(res.is_ok(), "example does not parse: {e}\n{}", res.unwrap_err());
            }
        }
    }

    fn shell_split(s: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut quoted = false;
        let mut has = false;
        for ch in s.chars() {
            match ch {
                '"' => {
                    quoted = !quoted;
                    has = true;
                }
                ' ' if !quoted => {
                    if has || !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                    has = false;
                }
                _ => cur.push(ch),
            }
        }
        if has || !cur.is_empty() {
            out.push(cur);
        }
        out
    }

    #[test]
    fn commands_tree_has_args_and_exit_codes() {
        let tree = commands_json(&crate::cli::Cli::command());
        let cmds = tree["commands"].as_array().unwrap();
        let compose = cmds.iter().find(|c| c["command"] == "cloudmail compose").unwrap();
        assert!(
            compose["args"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["long"] == "--to" && a["required"] == true)
        );
        assert!(!compose["examples"].as_array().unwrap().is_empty());
        let exits: Vec<i64> = tree["exit_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["code"].as_i64().unwrap())
            .collect();
        assert_eq!(exits, [0, 1], "success or failure, nothing else");
        assert_eq!(tree["error_kinds"].as_array().unwrap().len(), Kind::ALL.len());
        assert_eq!(tree["error_kinds"][1]["kind"], "auth");
        assert!(
            tree["global_flags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["long"] == "--json")
        );
        assert!(
            commands_text(&tree).contains(
                "\nGlobal flags: --json  --quiet  --ids-only  --count  --markdown  --styled\n\nExit codes:\n"
            )
        );
    }

    #[test]
    fn skill_commands_are_real() {
        // Every `cloudmail …` line in the skill's Use block names a real command.
        let all = {
            let mut v = Vec::new();
            paths(&crate::cli::Cli::command(), "", &mut v);
            v
        };
        assert!(SKILL.starts_with("---\nname: cloudmail\n"));
        for line in SKILL.lines().filter(|l| l.starts_with("cloudmail ")) {
            let words: Vec<&str> = line
                .split_whitespace()
                .skip(1)
                .take_while(|w| w.chars().all(|c| c.is_ascii_lowercase() || c == '-'))
                .collect();
            let found = (1..=words.len().min(2))
                .rev()
                .any(|n| all.contains(&words[..n].join(" ")));
            assert!(found, "skill names an unknown command: {line}");
        }
    }

    #[test]
    fn root_help_puts_every_command_under_one_heading() {
        let root = with_examples(crate::cli::Cli::command());
        let grouped: Vec<&str> = GROUPS
            .iter()
            .flat_map(|(_, c)| c.iter().map(|(name, _)| *name))
            .collect();
        for sub in root.get_subcommands() {
            let n = grouped.iter().filter(|g| **g == sub.get_name()).count();
            assert_eq!(n, 1, "`{}` is under {n} headings", sub.get_name());
        }
        assert_eq!(
            grouped.len(),
            root.get_subcommands().count(),
            "a heading lists a command that isn't one"
        );
        let help = root_help(&root);
        for (topic, _) in TOPICS {
            assert!(help.contains(&format!("\n  {topic} ")), "{topic}");
            let text = super::topic(topic).unwrap();
            assert!(agent_guide().contains(&text), "the guide says what `help {topic}` says");
        }
        assert!(topic("nonsense").is_none());
    }

    #[test]
    fn guide_lists_error_kinds() {
        let g = agent_guide();
        assert!(g.contains("| auth | not configured"));
        assert!(g.contains("exits 0 when it did what it was asked and 1 on any failure"));
        assert!(!g.contains("{KIND_ROWS}"));
    }
}
