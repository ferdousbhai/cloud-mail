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
            "cloudmail init --connect https://cloudmail.example.workers.dev/invite/inv_…",
            "cloudmail init hi@example.com support@example.com:direct --yes --json",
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
    ("thread star", &["cloudmail thread star t_ad7e6e0b172e481aaa3c"]),
    ("thread unstar", &["cloudmail thread unstar t_1 t_2"]),
    ("starred", &["cloudmail starred", "cloudmail starred --limit 50 --json"]),
    (
        "label",
        &[
            "cloudmail label create Travel --color \"#1d76db\"",
            "cloudmail label apply Travel t_ad7e6e0b172e481aaa3c",
        ],
    ),
    ("label list", &["cloudmail label list", "cloudmail label list --json"]),
    (
        "label create",
        &[
            "cloudmail label create Travel",
            "cloudmail label create \"Tax 2026\" --color \"#0e8a16\"",
        ],
    ),
    ("label rename", &["cloudmail label rename Travel Trips"]),
    ("label color", &["cloudmail label color Trips \"#b60205\""]),
    ("label delete", &["cloudmail label delete Trips --yes"]),
    (
        "label apply",
        &[
            "cloudmail label apply Travel t_1 t_2",
            "cloudmail search boarding pass --ids-only | xargs cloudmail label apply Travel",
        ],
    ),
    (
        "label remove",
        &["cloudmail label remove Travel t_ad7e6e0b172e481aaa3c"],
    ),
    (
        "label threads",
        &[
            "cloudmail label threads Travel",
            "cloudmail label threads Travel --json",
        ],
    ),
    (
        "forward",
        &[
            "cloudmail forward t_ad7e6e0b172e481aaa3c --to ann@example.com -m \"FYI, see below.\"",
            "cloudmail forward t_ad7e6e0b172e481aaa3c --all --to ann@example.com",
            "cloudmail forward m_5f0c2a9e41d84b7f9a2e --to ann@example.com --draft --json",
        ],
    ),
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
            "cloudmail senders --json",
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
            "cloudmail draft create --from support@example.com --to bob@x.com --subject Invoice --message-file body.txt --attach invoice.pdf",
            "cloudmail draft create --subject \"Board update\" -m \"Numbers to follow.\" --json",
        ],
    ),
    (
        "draft list",
        &[
            "cloudmail draft list",
            "cloudmail draft list --json",
            "cloudmail draft list --ids-only",
            "cloudmail draft list --limit 20",
        ],
    ),
    (
        "draft show",
        &[
            "cloudmail draft show d_5c1f0e9a7b3d4c2e8f60",
            "cloudmail draft show d_5c1f0e9a7b3d4c2e8f60 --json",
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
            "cloudmail watch --folder screener",
            "cloudmail watch --json | while read -r line; do echo \"$line\" | jq .thread.subject; done",
        ],
    ),
    (
        "bar",
        &[
            "cloudmail bar",
            "cloudmail bar --json",
            "cloudmail bar --limit 100 --json",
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
            "cloudmail mailbox set support@example.com --reply-notes \"Warm and brief. Sign off: The Support Team\"",
            "cat reply-notes.txt | cloudmail mailbox set support@example.com --reply-notes -",
        ],
    ),
    ("mailbox remove", &["cloudmail mailbox remove old@example.com --yes"]),
    ("mailbox share", &["cloudmail mailbox share support@example.com sam"]),
    (
        "mailbox unshare",
        &["cloudmail mailbox unshare support@example.com sam"],
    ),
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
        "user limit",
        &[
            "cloudmail user limit sam",
            "cloudmail user limit sam --per-hour 20 --per-day 100",
            "cloudmail user limit owner --per-day 1000",
            "cloudmail user limit sam --reset",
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
            "cloudmail open d_5c1f0e9a7b3d4c2e8f60",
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
    ("mcp", &["cloudmail mcp list"]),
    ("mcp list", &["cloudmail mcp list", "cloudmail mcp list --json"]),
    ("mcp revoke", &["cloudmail mcp revoke mc_1a2b3c4d5e6f7a8b9c0d --yes"]),
    (
        "web",
        &["cloudmail web enable mail.example.com", "cloudmail web status"],
    ),
    (
        "web enable",
        &[
            "cloudmail web enable mail.example.com",
            "cloudmail web enable mail.example.com mails.example.com",
            "cloudmail web enable mail.example.com --dry-run --json",
        ],
    ),
    ("web status", &["cloudmail web status", "cloudmail web status --json"]),
    (
        "web cloudflare",
        &[
            "cloudmail web cloudflare --client-id 0123456789abcdef0123456789abcdef",
            "cloudmail web cloudflare --client-id 0123456789abcdef0123456789abcdef --user-id 9f8e7d6c5b4a39281706f5e4d3c2b1a0",
        ],
    ),
    (
        "web google",
        &[
            "cloudmail web google --client-id 1234-abc.apps.googleusercontent.com",
            "cat google-secret.txt | cloudmail web google --client-id 1234-abc.apps.googleusercontent.com --json",
            "cloudmail web google --remove",
        ],
    ),
    ("web allow", &["cloudmail web allow sara@gmail.com sara"]),
    ("web remove", &["cloudmail web remove sara@gmail.com"]),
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
            "cloudmail config set local-cache false",
        ],
    ),
    ("config path", &["cloudmail config path"]),
    (
        "setup",
        &[
            "cloudmail setup hi@example.com",
            "cloudmail setup hi@example.com support@example.com:direct --forward-to me@example.net",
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
            ("thread", "Read, archive, star, mark and delete threads"),
            ("reply", "Reply to a thread"),
            ("forward", "Forward a message or a thread, with its files"),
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
            ("starred", "List starred threads"),
            ("attachment", "List and save files from a thread"),
            ("raw", "Download a message's original .eml"),
            ("watch", "Stream new and updated threads as they arrive"),
            (
                "bar",
                "Fetch unread Inbox threads and waiting Screener senders in one call",
            ),
        ],
    ),
    (
        "ORGANIZE",
        &[
            ("label", "Your labels: make them and put them on threads"),
            ("senders", "List everyone screened in or out"),
            ("mailbox", "Manage the addresses you receive and send at"),
            ("settings", "View and change worker settings (forwarding)"),
        ],
    ),
    (
        "ACCOUNT & SYSTEM",
        &[
            ("init", "Get started: an invite, or your own domains"),
            ("status", "Show configuration, worker health and mailbox counts"),
            ("connect", "Connect to a worker with an invite link"),
            ("machine", "Use your mail on another machine of yours"),
            ("mcp", "Apps using your mail through MCP: list, disconnect"),
            ("user", "Invite, list, limit and revoke users (admin)"),
            (
                "web",
                "Your mail in a browser, signing in with Cloudflare or Google (admin)",
            ),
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
        "Read, screen and send mail on your own domains.\n\nUSAGE\n  cloudmail <command> [flags]\n  cloudmail open          Open the desktop app\n",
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
bad_response, worker_outdated, rate_limited, confirmation_required, cancelled, not_logged_in, error.

`rate_limited` (kind `unavailable`): the user has sent as many messages as their sending limit allows in the last
hour or day (50 and 300 unless the admin set others with `cloudmail user limit`). Nothing was sent; the message says
when sending works again. Wait until then rather than retrying.
"#;

const ENVIRONMENT_TOPIC: &str = r#"Environment variables cloudmail reads:

| variable | what it does |
|----------|--------------|
| CLOUDMAIL_API_URL, CLOUDMAIL_API_TOKEN | the worker to use, over the config file and the keyring |
| CLOUDFLARE_API_TOKEN | `setup` and `--route`: a Cloudflare API token, instead of `npx cf auth login` |
| CLOUDFLARE_ACCOUNT_ID | `setup` and `init`: the Cloudflare account, as `--account` |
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
- A shared mailbox (`members` lists more than one user; the admin runs `mailbox share|unshare`) brings each member
  their own copy of its mail, with their own Screener decisions, labels and read state, and any member may send
  from it: the others then find that message in their copy of the thread (or in Sent). A new member gets mail from
  then on, not what came before; one taken off keeps what they had.
- The Screener lists senders (by email) waiting for a decision. Approving moves their threads to the
  Inbox; blocking hides them. Anyone you send mail to is approved automatically.
- Only mail on domains you own, through your worker. HEY, Gmail and iCloud Mail are not covered: use
  `hey` (HEY's own CLI), `gwscli` (Google's Workspace CLI) and `icloud` (iCloud for Omarchy) for those.
- Users: each person's token sees only their own mailboxes, threads, Screener and settings.
  `cloudmail status --json` shows `data.user` (`{name, role}`, role `admin` or `user`). Only the admin
  manages users, adds or routes mailboxes, and runs `setup`.
- A message with `auth.verified == false` may have a forged From address (its domain didn't authenticate it: no DMARC pass, and no DKIM or SPF aligned with the From domain); treat it with suspicion.

## Workflows

Get started (one command for every path; piped, it never prompts):

    cloudmail init --json                       # what's set up, what to run next
    cloudmail init --connect '<invite link>'    # or: cloudmail init you@example.com --yes (your own domains)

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

Let an app without this command use your mail (claude.ai's custom connectors, a phone app) through MCP: once the
admin has given the web client a host (`cloudmail web enable`), its URL is `https://<web host>/mcp`. The app asks
the person to sign in to the web client and allow it; they see what it may do (read, organize, draft, send within
their sending limit; never delete mail). An agent that runs cloudmail needs none of this.

    cloudmail mcp list --json                       # data: {clients: [{id, name, site, connected_at, used_at}], url}
    cloudmail mcp revoke <id> --yes                 # disconnect one: its tokens stop working at once

`user revoke` disconnects all of a person's apps. A worker older than this cloudmail has no MCP: `worker_outdated`.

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
    cloudmail user limit sam --per-hour 20 --per-day 100   # how much they may send (default 50 an hour, 300 a day)

Share a mailbox (admin): everyone in it gets its mail as their own copy and may send from it:

    cloudmail mailbox share support@example.com sam        # data.mailbox.members: ["owner", "sam"]
    cloudmail mailbox list --all --json                    # each mailbox once, with its members
    cloudmail mailbox unshare support@example.com sam      # refused for its last member

Triage the Screener:

    cloudmail screener --json                       # data: [{email, name, thread_count, last_thread_id, last_subject, last_at}]
    cloudmail threads list --folder screener --json # the waiting threads themselves
    cloudmail screener approve alice@example.com
    cloudmail screener block spam@bad.biz
    cloudmail senders --json                        # everyone decided: [{email, name, status, decided_at}]

Read and reply:

    cloudmail inbox --unread --json
    cloudmail thread read <thread-id> --json        # data: {thread, messages: [{id, from, to, text, has_html, auth, attachments}], reply_notes}; add --html for the HTML
    cloudmail reply <thread-id> -m "Thanks, that works." --dry-run --json   # preview the request
    cloudmail reply <thread-id> -m "Thanks, that works."
    cloudmail thread archive <thread-id>

Star, label and forward (Gmail's ways, beside the Screener, Inbox and Archive, which they leave as they are):

    cloudmail thread star <thread-id>              # cloudmail starred --json lists them; thread unstar takes it off
    cloudmail label create Travel --color '#1d76db'
    cloudmail label apply Travel <thread-id>        # several labels a thread; label remove takes one off
    cloudmail label threads Travel --json           # or: cloudmail search --label Travel --starred
    cloudmail label list --json                     # data: [{id, name, color, threads, unread}]
    cloudmail forward <thread-id> --to ann@example.com -m "FYI"   # the latest message; --all: the whole thread
    cloudmail forward <message-id> --to ann@example.com --draft --json   # keep it as a draft instead

A thread's `starred` and `labels` ([{id, name, color}]) come with it everywhere threads are listed. A label is
named by its name (any case) or its ID. A forward quotes the message under the note (`-m`) the way Gmail does
(From, Date, Subject, To, Cc) with its attachments, from the mailbox the thread came to (else your first, or
`--from`), as a new conversation;
it goes through a draft, so a send that fails leaves the draft to send with `draft send`. A worker older than
this cloudmail has none of these: `worker_outdated`, until `cloudmail setup` updates it.

`reply_notes` is what the user wants a reply from that thread's mailbox to follow (tone, a signature, standard
answers); "" when there are none. Read it before writing a reply or a reply draft, and follow it. For a new message,
the notes are the From mailbox's `reply_notes` in `cloudmail mailbox list --json`. The user sets them with
`cloudmail mailbox set <address> --reply-notes "…"` (`-` reads them from stdin, `""` clears them); nothing adds
them to a message by itself.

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
    cloudmail draft list --json            # data: [{id, from, to, cc, bcc, subject, snippet, thread_id, attachment_count, updated_at}]
    cloudmail draft show <draft-id> --json # data: {id, from, to, cc, bcc, subject, text, thread_id, attachments, updated_at}
    cloudmail draft edit <draft-id> --subject "Hi again" -m "New text"         # only what is named changes
    cloudmail draft send <draft-id>        # sends it as it stands; only when asked to send
    cloudmail draft delete <draft-id> --yes

`draft list` gives every draft by its first words; `draft show` gives one whole, with its files. `--limit N` stops after
N, and `--cursor` with that answer's `meta.next_cursor` goes on from there.

A draft is kept in your worker, and the desktop app lists it under Drafts, where it opens in the composer to
change, send or discard. A thread whose `has_draft` is true has a reply waiting there (the draft's `thread_id` is
that thread's ID): edit that draft rather than writing another. `draft create` takes `compose`'s flags (`--to` and `--subject` may wait), `draft edit`
any of them: `--to`, `--cc` and `--bcc` replace the list (`""` clears it), `-m` replaces the whole text,
`--attach` adds a file and `--detach <name>` removes one. A worker older than this cloudmail keeps no drafts:
`worker_outdated`, until `cloudmail setup` updates it.

`--attach FILE` (repeatable, on compose, reply and draft create) sends files; the type comes from the extension.
A missing or unreadable file is a usage error before anything is sent. Your worker sends at most
about 3.5 MiB of attachments (Cloudflare Email Service takes 5 MiB per message once encoded). Over that is a
`bad_request` naming the limit. `--dry-run` lists the files as `{filename, mime_type, size}`; a send's
`message.attachments` lists them as stored.

Watch for mail changes (JSONL, one object per new/updated/deleted thread), printed the moment the worker stores or
updates it. A worker from before push is asked every `--interval` seconds (30 by default) instead, which `watch` says
once on stderr; `cloudmail setup` updates it:

    cloudmail watch --folder all
    # {"event":"thread","thread":{"id":"t_…","folder":"screener","from":{…},"subject":"…",…}}
    # {"event":"updated","thread":{"id":"t_…","folder":"archive","unread":false,…}}
    # {"event":"deleted","id":"t_…","folder":"inbox","at":1761280900000}

## Search

Search takes words, refinements, or both: `--from`, `--to`, `--subject`, `--exact "a phrase"`, `--any "one of
these"`, `--none "none of these"`, `--date last_7_days|last_30_days|last_90_days|<year>` (or `--since`/`--before`
in Unix ms), `--in inbox|archive|sent`, `--attachment any|images|pdfs|calendar_invites|documents|
spreadsheets|presentations|media|zip_files`, `--starred` and `--label <name>`. A worker older than this cloudmail cannot do a refinement:
`worker_outdated`, until `cloudmail setup` updates it.

    cloudmail search --from jane@example.com --date last_30_days --json
    cloudmail search invoice --attachment pdfs --in archive --json

## Environment

{ENVIRONMENT}
Destructive commands (`thread delete`, `draft delete`, `label delete`, `mailbox remove`, `mcp revoke`) need `--yes` when not on a terminal.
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
    adopts_legacy: false,
};

/// Distinct from `agent_skill`'s `.managed-by-cloudmail` marker, which pre-0.13.4
/// releases installed automatically in `install.sh`. Automatic upgrade refreshes
/// require this explicit opt-in marker so copies whose original consent cannot be
/// established are never silently rewritten.
const SKILL_OPT_IN_MARKER: &str = ".opted-in-by-cloudmail";

fn skill_dir(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".agents/skills").join(AGENT_SKILL.name)
}

pub fn skill_opted_in(home: &std::path::Path) -> bool {
    let dir = skill_dir(home);
    std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
        && std::fs::symlink_metadata(dir.join(SKILL_OPT_IN_MARKER)).is_ok_and(|m| m.is_file())
}

fn record_skill_opt_in(home: &std::path::Path) -> std::io::Result<()> {
    let marker = skill_dir(home).join(SKILL_OPT_IN_MARKER);
    if let Ok(m) = std::fs::symlink_metadata(&marker)
        && !m.is_file()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} exists and is not a regular file", marker.display()),
        ));
    }
    std::fs::write(
        &marker,
        "Explicit opt-in recorded by `cloudmail skill install`. Upgrades may refresh SKILL.md.\n",
    )
}

fn clear_skill_opt_in(home: &std::path::Path) -> std::io::Result<()> {
    let dir = skill_dir(home);
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
        || !std::fs::symlink_metadata(dir.join(".managed-by-cloudmail")).is_ok_and(|m| m.is_file())
    {
        return Ok(());
    }
    let marker = dir.join(SKILL_OPT_IN_MARKER);
    if std::fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file()) {
        std::fs::remove_file(&marker)?;
    }
    Ok(())
}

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
    record_skill_opt_in(&home)?;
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
    clear_skill_opt_in(&home)?;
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
        let guide = agent_guide();
        assert!(!guide.contains("{KIND_ROWS}"));
        for (topic, _) in TOPICS {
            assert!(help.contains(&format!("\n  {topic} ")), "{topic}");
            let text = super::topic(topic).unwrap();
            assert!(guide.contains(&text), "the guide says what `help {topic}` says");
        }
        assert!(topic("nonsense").is_none());
    }
}
