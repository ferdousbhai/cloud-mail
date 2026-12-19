//! Messages being written, kept on this computer so that one is not lost when the app ends under it (a crash, a
//! logout, the power) or when its window is closed with "Save draft". Each is a JSON file of its own under the
//! state directory, written while its compose window has something worth keeping, removed when the message is sent
//! or discarded, and opened again in a compose window the next time the app starts. Attached files are not kept:
//! they are still where they were attached from.
//!
//! This is the net under a compose window, not where drafts live: a message saved on purpose ("Save draft") goes to
//! Drafts, in the worker (`Client::create_draft`). A draft opened from
//! there and changed is kept here with that draft's ID (`remote`) until the change is saved, sent or discarded,
//! together with what its window first held (`opened`) and the draft's files still on it (`files`): the window
//! saves only what differs, and opened again it must differ from the same thing.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::files;
use crate::util::{Draft, Opened};

/// The directory the drafts are in.
#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// The user's own (`$XDG_STATE_HOME/cloudmail/drafts`), or none when there is no state directory to keep it in.
    pub fn open() -> Option<Self> {
        Some(Self::at(
            cloudmail_api::xdg::state_dir()?.join("cloudmail").join("drafts"),
        ))
    }

    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Keeps `draft` as `id`, in place of what was kept under it before.
    pub fn save(&self, id: &str, draft: &Draft) -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        // Drafts are mail: the directory, like each file in it, is the user's alone.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        let mut json = serde_json::json!({
            "to": draft.to,
            "cc": draft.cc,
            "bcc": draft.bcc,
            "subject": draft.subject,
            "body": draft.body,
            "from": draft.from,
            "reply_to_message_id": draft.reply_to_message_id,
            "remote": draft.remote,
        });
        if let Some(opened) = &draft.opened {
            let [to, cc, bcc, subject, body] = &opened.fields;
            json["opened"] = serde_json::json!({
                "to": to, "cc": cc, "bcc": bcc, "subject": subject, "body": body, "from": opened.from, "unkept": opened.unkept,
            });
            json["files"] = serde_json::json!(draft.files);
        }
        files::replace_private(&self.path(id), json.to_string().as_bytes())
    }

    /// Forgets the draft kept as `id`; one that was never kept is not an error.
    pub fn remove(&self, id: &str) -> io::Result<()> {
        match std::fs::remove_file(self.path(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Every draft kept, oldest first, each with the `id` it is kept under. A file that is not a draft (a write
    /// that never finished, something else's) is left where it is and skipped.
    pub fn load(&self) -> Vec<Draft> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = entries
            .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
            .collect();
        // An id starts with the time it was made (`new_id`), so names in order are drafts in order.
        ids.sort();
        ids.into_iter()
            .filter_map(|id| {
                let json: serde_json::Value = serde_json::from_slice(&std::fs::read(self.path(&id)).ok()?).ok()?;
                let text = |key: &str| json.get(key).and_then(|v| v.as_str()).map(str::to_owned);
                let opened = json.get("opened").filter(|o| o.is_object()).map(|o| {
                    let text = |key: &str| o.get(key).and_then(|v| v.as_str()).map(str::to_owned);
                    Opened {
                        fields: ["to", "cc", "bcc", "subject", "body"].map(|key| text(key).unwrap_or_default()),
                        from: text("from"),
                        unkept: o.get("unkept").and_then(|v| v.as_bool()).unwrap_or(false),
                    }
                });
                let files = json
                    .get("files")
                    .and_then(|f| serde_json::from_value(f.clone()).ok())
                    .unwrap_or_default();
                Some(Draft {
                    to: text("to")?,
                    cc: text("cc")?,
                    // Kept since the window shows Bcc; a draft kept before has none here, and the window then sends
                    // the change with none (compose.rs, `changes`).
                    bcc: text("bcc").unwrap_or_default(),
                    subject: text("subject")?,
                    body: text("body")?,
                    from: text("from"),
                    reply_to_message_id: text("reply_to_message_id"),
                    id: Some(id),
                    remote: text("remote"),
                    files,
                    opened,
                })
            })
            .collect()
    }
}

/// A name for a new draft: the time, so that drafts sort oldest first, then this process and a count, so that two
/// compose windows opened in the same instant still differ.
pub fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "{:012}-{:09}-{}-{}",
        now.as_secs(),
        now.subsec_nanos(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::TestDir;

    fn draft(to: &str, body: &str) -> Draft {
        Draft {
            to: to.into(),
            body: body.into(),
            subject: "Lake photos".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_saved_draft_comes_back_until_it_is_removed() {
        let dir = TestDir::new("drafts");
        let store = Store::at(dir.0.join("cloudmail").join("drafts"));
        assert!(store.load().is_empty(), "no directory yet");
        let (first, second) = (new_id(), new_id());
        assert!(first < second, "ids sort in the order they were made");
        let reply = Draft {
            reply_to_message_id: Some("m2".into()),
            from: Some("billing@example.org".into()),
            remote: Some("d_1".into()),
            files: vec![cloudmail_api::Attachment {
                id: "da_1".into(),
                filename: "map.gpx".into(),
                mime_type: "application/gpx+xml".into(),
                size: 2048,
                inline: false,
            }],
            opened: Some(Opened {
                fields: [
                    "sam@example.com".into(),
                    "ines@example.net".into(),
                    "ana@example.net".into(),
                    "Lake".into(),
                    "Line one".into(),
                ],
                from: Some("me@example.org".into()),
                unkept: true,
            }),
            bcc: "ana@example.net".into(),
            ..draft("sam@example.com", "Line one\n\n> quoted “text”")
        };
        store.save(&second, &draft("ines@example.net", "later")).unwrap();
        store.save(&first, &reply).unwrap();
        // Saving again under the same id replaces the draft rather than adding one.
        store
            .save(&second, &draft("ines@example.net", "later, edited"))
            .unwrap();

        let loaded = store.load();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].id.as_deref(), Some(first.as_str()));
        assert_eq!(loaded[0].to, "sam@example.com");
        assert_eq!(loaded[0].bcc, "ana@example.net");
        assert_eq!(loaded[1].bcc, "");
        assert_eq!(loaded[0].body, "Line one\n\n> quoted “text”");
        assert_eq!(loaded[0].subject, "Lake photos");
        assert_eq!(loaded[0].reply_to_message_id.as_deref(), Some("m2"));
        assert_eq!(loaded[0].from.as_deref(), Some("billing@example.org"));
        assert_eq!(loaded[1].body, "later, edited");
        assert_eq!(loaded[1].reply_to_message_id, None);
        assert_eq!(
            loaded[0].remote.as_deref(),
            Some("d_1"),
            "the draft in Drafts it is a change to"
        );
        assert_eq!(loaded[1].remote, None);
        // With what its window first held, and the files still on it: what the change is told against.
        assert_eq!(loaded[0].opened, reply.opened);
        assert_eq!(loaded[0].files, reply.files);
        assert_eq!((loaded[1].opened.clone(), loaded[1].files.len()), (None, 0));

        store.remove(&first).unwrap();
        store.remove(&first).unwrap();
        assert_eq!(store.load().len(), 1);
        store.remove(&second).unwrap();
        assert!(store.load().is_empty());
    }

    #[test]
    fn a_draft_kept_before_bcc_was_shown_opens_with_none() {
        let dir = TestDir::new("before-bcc");
        let store = Store::at(dir.0.join("drafts"));
        std::fs::create_dir_all(dir.0.join("drafts")).unwrap();
        let old = r#"{"to":"a@b.c","cc":"","subject":"s","body":"b","remote":"d_1","opened":{"to":"a@b.c","cc":"","subject":"s","body":"b"}}"#;
        std::fs::write(dir.0.join("drafts").join("a.json"), old).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].bcc, "");
        assert_eq!(
            loaded[0].opened.as_ref().unwrap().fields,
            ["a@b.c", "", "", "s", "b"].map(String::from)
        );
    }

    #[test]
    fn drafts_are_the_user_s_alone_and_other_files_are_left() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TestDir::new("private");
        let store = Store::at(dir.0.join("drafts"));
        store.save("a", &draft("a@b.c", "hi")).unwrap();
        let mode = |p: PathBuf| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(dir.0.join("drafts")), 0o700);
        assert_eq!(mode(dir.0.join("drafts").join("a.json")), 0o600);

        std::fs::write(dir.0.join("drafts").join("b.json"), b"{\"to\": \"cut off").unwrap();
        std::fs::write(dir.0.join("drafts").join("notes.txt"), b"not a draft").unwrap();
        assert_eq!(store.load().len(), 1, "only the whole draft");
        assert!(dir.0.join("drafts").join("b.json").exists(), "skipped, not deleted");
    }
}
