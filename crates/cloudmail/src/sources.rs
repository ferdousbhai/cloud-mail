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
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(file) {
        let _ = file.write_all(lines.as_bytes());
    }
}

/// Say the drafts a command showed: each as a thread would be, from "Draft to <whom>".
pub fn say_drafts(how: How, drafts: &[cloudmail_api::Draft]) {
    let rows: Vec<ThreadSummary> = drafts.iter().map(draft_row).collect();
    say(how, &rows);
}

fn draft_row(d: &cloudmail_api::Draft) -> ThreadSummary {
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
        ..d.summary()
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
