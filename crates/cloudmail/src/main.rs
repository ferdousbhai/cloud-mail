mod admin;
mod agent_skill;
mod app;
mod cli;
mod docs;
mod drafts;
mod init;
mod labels;
mod mail;
mod output;
mod render;
mod setup;
mod sources;
mod web;

use clap::{CommandFactory, FromArgMatches};
use std::cell::OnceCell;
use std::io::Write;

use cli::{Cli, Command};
use cloudmail_api::{Client, config};
use output::{CliError, CliResult, Mode, Response, exit};

pub struct Ctx {
    pub mode: Mode,
    client: OnceCell<Client>,
}

impl Ctx {
    /// Someone is at the terminal to answer questions.
    pub fn interactive(&self) -> bool {
        self.mode == Mode::Human && output::stdin_is_tty() && output::stdout_is_tty()
    }

    /// The worker, from the config.
    pub fn client(&self) -> CliResult<&Client> {
        if let Some(c) = self.client.get() {
            return Ok(c);
        }
        let cfg = config::load()?;
        Ok(self.client.get_or_init(|| Client::new(&cfg)))
    }
}

fn mode_for(g: &cli::GlobalArgs) -> Mode {
    if g.ids_only {
        Mode::Ids
    } else if g.count {
        Mode::Count
    } else if g.quiet {
        Mode::Quiet
    } else if g.json {
        Mode::Json
    } else if g.markdown {
        Mode::Markdown
    } else if g.styled || output::stdout_is_tty() {
        Mode::Human
    } else {
        Mode::Json
    }
}

/// Output mode guessed from raw args, for errors raised before clap has parsed them.
fn mode_from_raw_args() -> Mode {
    let args: Vec<String> = std::env::args().collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    mode_for(&cli::GlobalArgs {
        json: has("--json"),
        quiet: has("--quiet"),
        ids_only: has("--ids-only"),
        count: has("--count"),
        markdown: has("--markdown"),
        styled: has("--styled"),
    })
}

fn main() {
    // The desktop app's choices of default application name its `.desktop` file, which was renamed in 0.8.
    cloudmail_api::desktop::migrate_mimeapps();
    if let Some(home) = agent_skill::home()
        && docs::skill_opted_in(&home)
    {
        agent_skill::refresh(&home, &docs::AGENT_SKILL);
    }
    let matches = match Cli::command().try_get_matches() {
        Ok(m) => m,
        Err(e) => {
            use clap::error::ErrorKind;
            if matches!(
                e.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) {
                let err = docs::with_examples(Cli::command())
                    .try_get_matches()
                    .expect_err("help request returns DisplayHelp");
                let _ = err.print();
                std::process::exit(if e.kind() == ErrorKind::DisplayHelp {
                    exit::OK
                } else {
                    exit::FAILURE
                });
            }
            if e.kind() == ErrorKind::DisplayVersion {
                let _ = e.print();
                std::process::exit(exit::OK);
            }
            let mode = mode_from_raw_args();
            if mode.is_machine() {
                let rendered = e.render().to_string();
                let message = rendered
                    .lines()
                    .take_while(|l| !l.starts_with("Usage:") && !l.starts_with("For more information"))
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                let message = message.trim_start_matches("error: ");
                CliError::usage(if message.is_empty() {
                    "invalid arguments"
                } else {
                    message
                })
                .hint("run `cloudmail commands --json` or `cloudmail <command> --help`")
                .print(mode);
                std::process::exit(exit::FAILURE);
            }
            let _ = e.print();
            std::process::exit(exit::FAILURE);
        }
    };
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            std::process::exit(exit::FAILURE);
        }
    };
    let ctx = Ctx {
        mode: mode_for(&cli.global),
        client: OnceCell::new(),
    };
    match dispatch(&ctx, cli.command) {
        Ok(r) => {
            r.print(ctx.mode);
            std::process::exit(exit::OK);
        }
        Err(e) => {
            e.print(ctx.mode);
            std::process::exit(exit::FAILURE);
        }
    }
}

fn dispatch(ctx: &Ctx, command: Option<Command>) -> CliResult {
    use cli::*;
    let Some(command) = command else {
        return Ok(admin::orientation());
    };
    match command {
        Command::Status => admin::status(ctx),
        Command::Inbox(a) => mail::list(ctx, Folder::Inbox, &a),
        Command::Archive(a) => mail::list(ctx, Folder::Archive, &a),
        Command::Sent(a) => mail::list(ctx, Folder::Sent, &a),
        Command::Blocked(a) => mail::list(ctx, Folder::Blocked, &a),
        Command::Threads(ThreadsCommand::List { folder, list }) => mail::list(ctx, folder, &list),
        Command::Search(a) => mail::search(ctx, &a),
        Command::Starred(a) => labels::starred(ctx, &a),
        Command::Label(l) => labels::label(ctx, l),
        Command::Forward(a) => labels::forward(ctx, &a),
        Command::Thread(t) => mail::thread(ctx, t),
        Command::Screener(a) => mail::screener(ctx, a.command),
        Command::Senders(a) => mail::senders(ctx, &a),
        Command::Compose(a) => mail::compose(ctx, &a),
        Command::Reply(a) => mail::reply(ctx, &a),
        Command::Draft(d) => drafts::draft(ctx, d),
        Command::Attachment(a) => mail::attachment(ctx, a),
        Command::Raw(a) => mail::raw(ctx, &a),
        Command::Watch(a) => mail::watch(ctx, &a),
        Command::Bar(a) => mail::bar(ctx, &a),
        Command::Mailbox(m) => admin::mailbox(ctx, m),
        Command::Settings(s) => admin::settings(ctx, s),
        Command::User(u) => admin::user(ctx, u),
        Command::Connect(a) => admin::connect(&a),
        Command::Open(a) => app::open(&a),
        Command::Machine(m) => admin::machine(ctx, m),
        Command::Mcp(m) => admin::mcp(ctx, m),
        Command::Web(w) => web::web(ctx, w),
        Command::Config(c) => admin::config_cmd(c),
        Command::Setup(a) => setup::run(&a, ctx.interactive()),
        Command::Init(a) => init::run(ctx, &a),
        Command::Help { words } => docs::help(&words),
        Command::Commands => Ok(admin::commands()),
        Command::AgentGuide => {
            let guide = docs::agent_guide();
            Ok(Response::new(&guide, "cloudmail agent guide").human(guide))
        }
        Command::Skill { command: None } => {
            std::io::stdout().write_all(docs::SKILL.as_bytes())?;
            Ok(Response::silent())
        }
        Command::Skill {
            command: Some(SkillCommand::Install),
        } => docs::install_skill(),
        Command::Skill {
            command: Some(SkillCommand::Remove),
        } => docs::remove_skill(),
    }
}
