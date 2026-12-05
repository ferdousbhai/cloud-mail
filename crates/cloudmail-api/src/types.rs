use serde::{Deserialize, Deserializer, Serialize};

fn empty_as_none<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.filter(|s| !s.is_empty()))
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct Address {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: String,
}

impl Address {
    fn trimmed_name(&self) -> Option<&str> {
        self.name.as_deref().map(str::trim).filter(|n| !n.is_empty())
    }

    pub fn display(&self) -> String {
        self.trimmed_name().map_or_else(|| self.email.clone(), str::to_string)
    }

    /// "Name <email>" suitable for an address field.
    pub fn formatted(&self) -> String {
        self.trimmed_name()
            .map_or_else(|| self.email.clone(), |n| format!("{n} <{}>", self.email))
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ThreadSummary {
    pub id: String,
    pub subject: String,
    pub folder: String,
    pub snippet: String,
    pub from: Option<Address>,
    /// The mailbox the thread came to; the worker sends "" when it doesn't know, read as None.
    #[serde(deserialize_with = "empty_as_none")]
    pub to_address: Option<String>,
    pub message_count: i64,
    pub unread: bool,
    pub has_attachments: bool,
    pub last_at: i64,
    /// The linked account the thread lives in (e.g. "hey"); absent for your Cloudmail worker's own mail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl ThreadSummary {
    pub fn sender(&self) -> Option<String> {
        self.from.as_ref().map(Address::display)
    }

    pub fn is_from(&self, email: &str) -> bool {
        self.from.as_ref().is_some_and(|a| a.email.eq_ignore_ascii_case(email))
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Attachment {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub size: i64,
    pub inline: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Message {
    pub id: String,
    pub thread_id: String,
    pub outgoing: bool,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub date: i64,
    pub text: Option<String>,
    pub html: Option<String>,
    pub message_id: Option<String>,
    pub attachments: Vec<Attachment>,
    /// Cloudflare's authentication verdicts for received mail; None for sent mail and older messages.
    pub auth: Option<MessageAuth>,
}

impl Message {
    /// Who a reply goes to: the original recipients of your own message, else Reply-To, else From.
    pub fn reply_recipients(&self) -> &[Address] {
        if self.outgoing {
            &self.to
        } else if !self.reply_to.is_empty() {
            &self.reply_to
        } else {
            std::slice::from_ref(&self.from)
        }
    }

    /// The plain-text body, converted from the HTML when there is no text part.
    pub fn plain_text(&self) -> String {
        match (&self.text, &self.html) {
            (Some(t), _) if !t.trim().is_empty() => t.clone(),
            (_, Some(h)) => crate::text::html_to_text(h),
            _ => String::new(),
        }
    }

    /// The From address may be forged: the worker couldn't authenticate it (see
    /// `MessageAuth::verified`). Older stored mail falls back to "DMARC gave anything but pass or none".
    pub fn unverified(&self) -> bool {
        let Some(auth) = self.auth.as_ref() else { return false };
        match auth.verified {
            Some(verified) => !verified,
            None => auth
                .dmarc
                .as_deref()
                .is_some_and(|d| !d.eq_ignore_ascii_case("pass") && !d.eq_ignore_ascii_case("none")),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct MessageAuth {
    pub dmarc: Option<String>,
    pub spf: Option<String>,
    pub dkim: Option<String>,
    pub spam_score: Option<f64>,
    /// The worker's verdict on the From address: DMARC pass, or (no DMARC policy) aligned DKIM/SPF.
    /// Absent on mail stored by older workers.
    pub verified: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct PendingSender {
    pub email: String,
    pub name: Option<String>,
    pub thread_count: i64,
    pub last_subject: Option<String>,
    pub last_at: i64,
    /// The linked account the sender waits in (e.g. "hey"); absent for your Cloudmail worker's Screener.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// What to pass to `screener approve|block` for a linked account's sender (e.g. "hey:123").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

impl PendingSender {
    pub fn address(&self) -> Address {
        Address {
            name: self.name.clone(),
            email: self.email.clone(),
        }
    }

    pub fn display(&self) -> String {
        self.address().display()
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Sender {
    pub email: String,
    pub name: String,
    pub status: String,
    pub decided_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Counts {
    pub screener: i64,
    pub inbox: i64,
    pub inbox_unread: i64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Identities {
    pub identities: Vec<Address>,
    pub default: Option<Address>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Mailbox {
    pub email: String,
    pub name: String,
    /// true: first-time senders go to the Screener; false: straight to the Inbox.
    pub screen: bool,
    pub position: i64,
    /// Whose mail it is (a user name; "owner" is the admin). Empty from a worker without users.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MailboxUpdate {
    /// Give the mailbox to this user (admin only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<i64>,
}

/// Who the API token belongs to.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Me {
    pub name: String,
    /// "admin" or "user".
    pub role: String,
}

impl Me {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
}

/// Someone who reads their mail on this worker (`cloudmail user list`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct User {
    pub name: String,
    pub role: String,
    pub mailboxes: Vec<String>,
    /// Has a working token (the admin always does).
    pub connected: bool,
    /// When the pending invite expires (Unix ms), if there is one.
    pub invite_expires_at: Option<i64>,
    pub revoked: bool,
    pub created_at: i64,
    /// Where a copy of every message goes (their `forward_to` setting); empty when off.
    pub forward_to: String,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }

    /// Where they stand, as `cloudmail user list` and the app's People window say it.
    pub fn state(&self) -> String {
        if self.revoked {
            "revoked".into()
        } else if let Some(t) = self.invite_expires_at {
            format!("invited (until {})", crate::text::long_time(t))
        } else if self.connected {
            "connected".into()
        } else {
            "not connected".into()
        }
    }
}

/// A machine signed in as you, with a token of its own (`cloudmail machine list`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Machine {
    pub id: String,
    /// What it called itself when it connected (its hostname); may be empty.
    pub name: String,
    pub created_at: i64,
    /// The one this request came from.
    pub current: bool,
}

/// A one-time invite: `cloudmail connect <url>` on the invitee's machine.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Invite {
    pub code: String,
    pub url: String,
    pub expires_at: i64,
}

/// What redeeming an invite returns.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Connected {
    pub token: String,
    pub user: Me,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    /// Verified address that receives a copy of every message; empty when off.
    pub forward_to: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SendRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<OutgoingAttachment>,
}

/// A file sent with a message; `content` is base64 on the wire.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct OutgoingAttachment {
    pub filename: String,
    pub mime_type: String,
    #[serde(with = "base64_content")]
    pub content: Vec<u8>,
}

mod base64_content {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(d)?.trim())
            .map_err(serde::de::Error::custom)
    }
}

/// A message written and not yet sent. It lives where its account keeps drafts (Gmail's Drafts,
/// HEY's, iCloud Mail's Drafts mailbox), or in your worker for your own domains.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Draft {
    pub id: String,
    /// The address it is from ("Name <address>" or an address); empty for the account's usual one.
    pub from: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub text: String,
    /// The thread it answers, when the account says which.
    pub thread_id: Option<String>,
    /// The message it answers (the worker's drafts), so it threads when sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    pub attachments: Vec<Attachment>,
    /// When it was last saved (Unix ms); 0 when the account doesn't say.
    pub updated_at: i64,
    /// The linked account it lives in; absent for your Cloudmail worker's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl Draft {
    pub fn recipients(&self) -> impl Iterator<Item = &Address> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }

    /// Whom it is to, as a row or a card says it: the first recipient and how many more.
    pub fn to_line(&self) -> String {
        let mut all = self.recipients();
        match (all.next(), all.count()) {
            (None, _) => String::new(),
            (Some(first), 0) => first.display(),
            (Some(first), more) => format!("{} +{more}", first.display()),
        }
    }

    /// The draft as a row among threads (folder `drafts`): `from` is whom it is to.
    pub fn summary(&self) -> ThreadSummary {
        ThreadSummary {
            id: self.id.clone(),
            subject: self.subject.clone(),
            folder: "drafts".into(),
            snippet: crate::text::snippet(&self.text, 200),
            from: self.recipients().next().cloned(),
            to_address: Some(crate::text::bare_email(&self.from)).filter(|f| !f.is_empty()),
            message_count: 1,
            unread: false,
            has_attachments: !self.attachments.is_empty(),
            last_at: self.updated_at,
            account: self.account.clone(),
        }
    }
}

/// A change to a draft: only the fields that are set change.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct DraftEdit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cc: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bcc: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The IDs of the draft's files that stay; None keeps them all.
    #[serde(rename = "keep_attachments", skip_serializing_if = "Option::is_none")]
    pub keep: Option<Vec<String>>,
    /// Files to add.
    #[serde(rename = "attachments", skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<OutgoingAttachment>,
}

impl DraftEdit {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether it changes which files the draft carries.
    pub fn changes_files(&self) -> bool {
        self.keep.is_some() || !self.add.is_empty()
    }

    /// The draft as it stands after this change, as a message to save again, and the files of the
    /// draft that stay (for accounts that take a draft whole: Gmail, iCloud Mail). The caller adds the
    /// kept files' bytes and the threading.
    pub fn applied(&self, draft: &Draft) -> (SendRequest, Vec<Attachment>) {
        let list = |edit: &Option<Vec<String>>, now: &[Address]| {
            edit.clone()
                .unwrap_or_else(|| now.iter().map(Address::formatted).collect())
        };
        let from = self.from.clone().unwrap_or_else(|| draft.from.clone());
        let req = SendRequest {
            from: Some(from).filter(|f| !f.trim().is_empty()),
            to: list(&self.to, &draft.to),
            cc: list(&self.cc, &draft.cc),
            bcc: list(&self.bcc, &draft.bcc),
            subject: self.subject.clone().unwrap_or_else(|| draft.subject.clone()),
            text: self.text.clone().unwrap_or_else(|| draft.text.clone()),
            reply_to_message_id: draft.reply_to_message_id.clone(),
            attachments: self.add.clone(),
        };
        let kept = draft
            .attachments
            .iter()
            .filter(|a| self.keep.as_ref().is_none_or(|keep| keep.contains(&a.id)))
            .cloned()
            .collect();
        (req, kept)
    }
}

/// Why a draft that shows files in its text (a picture in the middle of a letter) is not changed
/// here: Gmail and iCloud Mail take a changed draft whole, as plain parts and attached files.
pub fn inline_refusal(id: &str, names: &[String], app: &str) -> String {
    format!(
        "draft {id} shows {} in its text, which a change made here would drop: change it in {app}",
        names.join(", ")
    )
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SendResponse {
    /// The thread the sent message was saved in. If it went out but couldn't be saved (see
    /// `warning`): the replied-to thread, or absent for a new message.
    #[serde(default)]
    pub thread_id: Option<String>,
    pub message: Option<Message>,
    /// Set when the mail was sent but something after sending failed; the send itself succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ThreadDetail {
    pub thread: ThreadSummary,
    pub messages: Vec<Message>,
}

impl ThreadDetail {
    /// The message a reply answers: the latest one you received, else the latest one.
    pub fn reply_target(&self) -> Option<&Message> {
        self.messages
            .iter()
            .rev()
            .find(|m| !m.outgoing)
            .or(self.messages.last())
    }
}

/// Downloaded file contents plus the worker's reported type and name.
#[derive(Debug, Clone)]
pub struct Download {
    pub bytes: Vec<u8>,
    pub content_type: Option<String>,
    pub filename: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_to_address_reads_as_none() {
        let t: ThreadSummary = serde_json::from_str(r#"{"id":"t_1","to_address":""}"#).unwrap();
        assert_eq!(t.to_address, None);
        let t: ThreadSummary = serde_json::from_str(r#"{"id":"t_1","to_address":"hi@example.com"}"#).unwrap();
        assert_eq!(t.to_address.as_deref(), Some("hi@example.com"));
        let t: ThreadSummary = serde_json::from_str(r#"{"id":"t_1"}"#).unwrap();
        assert_eq!(t.to_address, None);
    }

    #[test]
    fn a_draft_change_names_only_what_changes() {
        let who = |email: &str, name: Option<&str>| Address {
            name: name.map(str::to_string),
            email: email.into(),
        };
        let draft = Draft {
            id: "d_1".into(),
            from: "Me <me@example.org>".into(),
            to: vec![who("ann@x.com", Some("Ann")), who("bo@x.com", None)],
            cc: vec![who("cy@x.com", None)],
            subject: "Plan".into(),
            text: "First go.\n\nOn Monday, Ann wrote:\n> what is the plan?".into(),
            reply_to_message_id: Some("m_1".into()),
            attachments: vec![
                Attachment {
                    id: "da_1".into(),
                    filename: "a.pdf".into(),
                    ..Default::default()
                },
                Attachment {
                    id: "da_2".into(),
                    filename: "b.pdf".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(draft.to_line(), "Ann +2");
        let row = draft.summary();
        assert_eq!((row.folder.as_str(), row.snippet.as_str()), ("drafts", "First go."));
        assert_eq!(row.to_address.as_deref(), Some("me@example.org"));
        assert!(row.has_attachments && row.is_from("ann@x.com"));

        // Nothing set: nothing on the wire, and the draft saved again is the draft.
        let none = DraftEdit::default();
        assert!(none.is_empty() && !none.changes_files());
        assert_eq!(serde_json::to_value(&none).unwrap(), serde_json::json!({}));
        let (req, kept) = none.applied(&draft);
        assert_eq!(req.to, ["Ann <ann@x.com>", "bo@x.com"]);
        assert_eq!(
            (req.from.as_deref(), req.subject.as_str()),
            (Some("Me <me@example.org>"), "Plan")
        );
        assert_eq!(req.reply_to_message_id.as_deref(), Some("m_1"));
        assert_eq!(kept.len(), 2);

        let edit = DraftEdit {
            cc: Some(Vec::new()),
            subject: Some("Plan B".into()),
            keep: Some(vec!["da_2".into()]),
            ..Default::default()
        };
        assert!(edit.changes_files());
        assert_eq!(
            serde_json::to_value(&edit).unwrap(),
            serde_json::json!({ "cc": [], "subject": "Plan B", "keep_attachments": ["da_2"] })
        );
        let (req, kept) = edit.applied(&draft);
        assert!(req.cc.is_empty());
        assert_eq!(
            (req.subject.as_str(), req.text.as_str()),
            ("Plan B", draft.text.as_str())
        );
        assert_eq!(kept.iter().map(|a| a.filename.as_str()).collect::<Vec<_>>(), ["b.pdf"]);
    }

    #[test]
    fn attachments_go_as_base64_and_only_when_there_are_some() {
        let mut req = SendRequest {
            to: vec!["a@b.c".into()],
            text: "hi".into(),
            ..Default::default()
        };
        assert!(
            serde_json::to_value(&req).unwrap().get("attachments").is_none(),
            "existing payloads don't change"
        );
        req.attachments.push(OutgoingAttachment {
            filename: "a.bin".into(),
            mime_type: "application/octet-stream".into(),
            content: vec![0, 255, 1],
        });
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(
            v["attachments"],
            serde_json::json!([{ "filename": "a.bin", "mime_type": "application/octet-stream", "content": "AP8B" }])
        );
        let back: OutgoingAttachment = serde_json::from_value(v["attachments"][0].clone()).unwrap();
        assert_eq!(back.content, [0, 255, 1]);
    }
}
