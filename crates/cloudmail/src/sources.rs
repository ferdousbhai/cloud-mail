//! What a command showed, said to an agent's harness that asked: where `GHOST_SOURCES` names a file, each thread
//! a command lists or reads is a line added to it, one JSON object a thread. Ghost draws them as cards under its
//! answer (its CONTRACTS.md, "Sources"). Nothing is written where the variable is not set, and a file that cannot
//! be written changes nothing the command does.
use std::io::Write;
use std::path::Path;

use cloudmail_api::ThreadSummary;
use serde_json::json;

/// Shown in full (`thread read`), or among a list's or a search's threads.
#[derive(Clone, Copy)]
pub enum How {
    Read,
    Listed,
}

/// The most characters of a subject, a sender or the first words a line carries. Ghost leaves out a line over 8,000
/// bytes and reads 400 of it: three of these, at six bytes a character written at its longest, stay well under.
const MOST: usize = 300;

fn cut(text: &str) -> &str {
    text.char_indices().nth(MOST).map_or(text, |(end, _)| &text[..end])
}

/// One line a thread: the app, the thread's id, its subject, who it is from, when its last message came (Unix
/// milliseconds) and its first words.
fn lines<'a>(how: How, threads: impl IntoIterator<Item = &'a ThreadSummary>) -> String {
    let how = match how {
        How::Read => "read",
        How::Listed => "listed",
    };
    let mut out = String::new();
    for t in threads {
        let mut line = json!({ "app": "cloudmail", "id": t.id, "how": how, "title": cut(&t.subject), "at": t.last_at });
        if let Some(from) = t.sender().filter(|from| !from.is_empty()) {
            line["from"] = json!(cut(&from));
        }
        if !t.snippet.trim().is_empty() {
            line["text"] = json!(cut(&t.snippet));
        }
        out.push_str(&line.to_string());
        out.push('\n');
    }
    out
}

fn say_to<'a>(file: &Path, how: How, threads: impl IntoIterator<Item = &'a ThreadSummary>) {
    let lines = lines(how, threads);
    if lines.is_empty() {
        return;
    }
    // Added to, never rewritten: other commands of the same turn say theirs in the same file.
    if let Ok(mut file) = private_append(file) {
        let _ = file.write_all(lines.as_bytes());
    }
}

/// `path` opened to add to: made, mode 0600, when it is not there; else only a regular file of this user's that no one
/// else may read or write, for the lines are the owner's own words (subjects, senders, first lines). A link there is
/// not followed, and a pipe neither opened (with no reader it would wait) nor written. As iCloud for Omarchy's.
fn private_append(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    // SAFETY: `geteuid` has no preconditions or failure modes.
    let euid = unsafe { libc::geteuid() };
    let private =
        |meta: &std::fs::Metadata| meta.file_type().is_file() && meta.uid() == euid && meta.mode() & 0o077 == 0;
    let refused = || std::io::Error::other(format!("{} is not a file of this user's alone", path.display()));
    // Before it is opened: a device is never opened at all.
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !private(&meta) => return Err(refused()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    // And what was opened, which may have been put there since.
    if !private(&file.metadata()?) {
        return Err(refused());
    }
    Ok(file)
}

/// Say the drafts a command showed: each as a thread would be, from "Draft to <whom>".
pub fn say_drafts(how: How, drafts: &[cloudmail_api::DraftSummary]) {
    let rows: Vec<ThreadSummary> = drafts.iter().map(draft_row).collect();
    say(how, &rows);
}

fn draft_row(d: &cloudmail_api::DraftSummary) -> ThreadSummary {
    let to = d.to_line();
    ThreadSummary {
        from: Some(cloudmail_api::Address {
            name: Some(if to.is_empty() {
                "Draft".into()
            } else {
                format!("Draft to {to}")
            }),
            email: String::new(),
        }),
        ..d.row()
    }
}

/// Say the threads a command showed, where a harness asked.
pub fn say<'a>(how: How, threads: impl IntoIterator<Item = &'a ThreadSummary>) {
    if let Some(file) = std::env::var_os("GHOST_SOURCES").filter(|file| !file.is_empty()) {
        say_to(Path::new(&file), how, threads);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cloudmail_api::Address;

    #[test]
    fn the_file_is_the_user_s_alone_and_nothing_else_is_written() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("cloudmail-private-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.as_path();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        // Made by the first command: the user's alone, whatever the umask; then added to.
        let file = dir.join("sources.jsonl");
        private_append(&file).unwrap();
        assert_eq!(mode(&file), 0o600);
        assert!(private_append(&file).is_ok());
        // One others may read is not opened.
        let open = dir.join("open.jsonl");
        std::fs::write(&open, "").unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(private_append(&open).is_err());
        // Nor a link, to a file of the user's alone or to none.
        let link = dir.join("link.jsonl");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(private_append(&link).is_err());
        let dangling = dir.join("dangling.jsonl");
        std::os::unix::fs::symlink(dir.join("made.jsonl"), &dangling).unwrap();
        assert!(private_append(&dangling).is_err());
        assert!(!dir.join("made.jsonl").exists(), "a link to nothing makes nothing");
        // Nor a pipe, which with no reader would hold the command.
        let fifo = dir.join("fifo.jsonl");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert!(private_append(&fifo).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_thread_a_command_showed_is_a_line_added_to_the_file() {
        let thread = |id: &str, subject: &str, name: Option<&str>| ThreadSummary {
            id: id.into(),
            subject: subject.into(),
            snippet: "Two for the 9:10.".into(),
            from: name.map(|name| Address {
                name: Some(name.into()),
                email: "sara@example.com".into(),
            }),
            last_at: 1_760_000_000_000,
            ..Default::default()
        };
        let dir = std::env::temp_dir().join(format!("cloudmail-sources-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sources.jsonl");
        say_to(
            &file,
            How::Listed,
            &[
                thread("t1", "Ferry tickets", Some("Sara")),
                thread("t2", "No sender", None),
            ],
        );
        say_to(&file, How::Read, &[thread("t1", "Ferry tickets", Some("Sara"))]);
        say_to(&file, How::Listed, &[]);
        let said: Vec<serde_json::Value> = std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(said.len(), 3);
        assert_eq!(
            said[0],
            json!({ "app": "cloudmail", "id": "t1", "how": "listed", "title": "Ferry tickets", "from": "Sara", "at": 1_760_000_000_000i64, "text": "Two for the 9:10." })
        );
        assert!(said[1].get("from").is_none());
        assert_eq!(
            (said[2]["how"].as_str(), said[2]["id"].as_str()),
            (Some("read"), Some("t1"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_stays_under_what_ghost_reads_however_long_the_subject() {
        let long = ThreadSummary {
            id: "d_1".into(),
            subject: "ø".repeat(6000),
            snippet: "\u{1}".repeat(6000),
            from: Some(Address {
                name: Some(format!("Draft to {}", "山".repeat(6000))),
                email: String::new(),
            }),
            ..Default::default()
        };
        let said = lines(How::Listed, &[long]);
        assert!(said.len() < 8000, "{} bytes", said.len());
        let line: serde_json::Value = serde_json::from_str(said.trim_end()).unwrap();
        assert_eq!(line["title"].as_str().unwrap().chars().count(), MOST);
        assert_eq!(line["id"], "d_1");
    }
}
