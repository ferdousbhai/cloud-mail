//! `cloudmail open`: the desktop app, which is a program of its own (`cloudmail-gtk`, installed under
//! `/usr/lib/cloudmail/`) so that this command line links nothing of GTK and runs where there is no display. The
//! launcher's entry, `cloudmail.desktop`, runs this.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};

use cloudmail_api::config;
use cloudmail_api::open::Target;

use crate::cli::OpenArgs;
use crate::output::{CliError, CliResult};

/// The app's file name, wherever it is installed.
const APP: &str = "cloudmail-gtk";

/// Where the app is, for a `cloudmail` at `exe`: `$CLOUDMAIL_APP` when set (a test's stand-in, a build of one's
/// own), else beside this program's prefix in `lib/cloudmail/` (`/usr/bin` and `/usr/lib/cloudmail`, or `~/.local/bin`
/// and `~/.local/lib/cloudmail`), else in the same directory, as a `cargo build` leaves them.
fn find_app(exe: &Path, override_path: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(path) = override_path {
        return Some(path);
    }
    let dir = exe.parent()?;
    let candidates = [
        dir.parent()
            .map(|prefix| prefix.join("lib").join("cloudmail").join(APP)),
        Some(dir.join(APP)),
    ];
    candidates.into_iter().flatten().find(|path| path.is_file())
}

/// What the app is started with for each argument: a `mailto:` link and `cloudmail:screener` as they are, a thread's
/// or a draft's ID as the link the app reads it from. One that is none of those is refused, and nothing is opened.
fn links<N: AsRef<str>, P: AsRef<str>>(args: &[String], accounts: &[(N, P)]) -> Result<Vec<String>, CliError> {
    args.iter()
        .map(|arg| {
            Target::parse(arg, accounts).map(|target| target.link()).ok_or_else(|| {
                CliError::usage(format!("{arg} is not a thread, a draft or a mailto: link of Cloudmail's")).hint(
                    "cloudmail open <id>, with a thread's ID (`cloudmail inbox`) or a draft's (`cloudmail draft list`), \
                     of the worker or of an account linked here; or a mailto: link, or cloudmail:screener",
                )
            })
        })
        .collect()
}

/// The linked accounts: each one's name, which its IDs begin with, and its provider, which says what they look
/// like. Read from the config file alone, since nothing here needs the keyring.
fn linked_accounts() -> Vec<(String, String)> {
    let file = config::read_file(&config::path()).ok().flatten().unwrap_or_default();
    file.accounts
        .into_iter()
        .map(|(name, cfg)| {
            let provider = cfg.provider(&name).to_string();
            (name, provider)
        })
        .collect()
}

/// Starts the desktop app in this process's place, handing it what to show: the `mailto:` links to write to, the
/// Screener, or a thread or a draft by its ID. The app is one process, so started again it brings the window it has
/// forward and shows the item there. It only returns when the app could not be started.
pub fn open(args: &OpenArgs) -> CliResult {
    let links = if args.links.is_empty() {
        Vec::new()
    } else {
        links(&args.links, &linked_accounts())?
    };
    let exe =
        std::env::current_exe().map_err(|e| CliError::generic(format!("couldn't tell where cloudmail is: {e}")))?;
    let app = find_app(&exe, std::env::var_os("CLOUDMAIL_APP").map(PathBuf::from)).ok_or_else(|| {
        CliError::not_found("the desktop app isn't installed beside this cloudmail")
            .hint("install the cloudmail package, or run ./install.sh from a checkout without CLOUDMAIL_NO_GTK=1")
    })?;
    let error = std::process::Command::new(&app).args(&links).exec();
    Err(CliError::generic(format!("couldn't start {}: {error}", app.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_is_found_under_lib_then_beside_this_program() {
        let root = std::env::temp_dir().join(format!("cloudmail-open-{}", std::process::id()));
        let (bin, lib) = (root.join("bin"), root.join("lib").join("cloudmail"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        let exe = bin.join("cloudmail");
        assert_eq!(find_app(&exe, None), None, "not installed");
        std::fs::write(bin.join(APP), "").unwrap();
        assert_eq!(find_app(&exe, None), Some(bin.join(APP)), "a cargo build's");
        std::fs::write(lib.join(APP), "").unwrap();
        assert_eq!(find_app(&exe, None), Some(lib.join(APP)), "the package's comes first");
        assert_eq!(find_app(&exe, Some("/opt/x".into())), Some(PathBuf::from("/opt/x")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn each_argument_becomes_what_the_app_is_started_with() {
        let args = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let accounts = [("gmail", "gmail"), ("hey", "hey")];
        assert_eq!(
            links(
                &args(&[
                    "mailto:sam@example.com?subject=Lake%20photos",
                    "cloudmail:screener",
                    "t_4f0c2a9be1d3",
                    "hey:1234567:89012",
                    "gmail:draft:r-84",
                    "d_4f0c2a9be1d3",
                ]),
                &accounts
            )
            .unwrap(),
            [
                "mailto:sam@example.com?subject=Lake%20photos",
                "cloudmail:screener",
                "cloudmail:thread/t_4f0c2a9be1d3",
                "cloudmail:thread/hey%3A1234567%3A89012",
                "cloudmail:draft/gmail%3Adraft%3Ar-84",
                "cloudmail:draft/d_4f0c2a9be1d3",
            ]
        );
        // One that is not Cloudmail's refuses them all: nothing is opened.
        for bad in [
            "inbox",
            "icloud:t1",
            "https://example.com",
            "m_4f0c2a9be1d3",
            "gmail:18c2:1",
        ] {
            let e = links(&args(&["t_4f0c2a9be1d3", bad]), &accounts).unwrap_err();
            assert_eq!(e.code, "usage", "{bad}");
        }
    }
}
