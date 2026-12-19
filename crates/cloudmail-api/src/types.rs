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

    pub fn display_str(&self) -> &str {
        self.trimmed_name().unwrap_or(&self.email)
    }

    pub fn display(&self) -> String {
        self.display_str().to_string()
    }

    /// "Name <email>" suitable for an address field.
    pub fn formatted(&self) -> String {
        self.trimmed_name()
            .map_or_else(|| self.email.clone(), |n| format!("{n} <{}>", self.email))
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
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
    /// Starred (a worker from before stars says nothing, read as not).
    pub starred: bool,
    /// A draft answering one of its messages waits in Drafts (a worker from before says nothing, read as not).
    pub has_draft: bool,
    /// The user's labels on it, by name.
    pub labels: Vec<Label>,
}

/// One of the user's own labels. `threads` and `unread` are counted when labels are listed, and absent on a thread's.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Label {
    pub id: String,
    pub name: String,
    /// `#rrggbb`.
    pub color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread: Option<i64>,
}

/// A new draft that forwards a message, or every message of a thread, quoted under `draft.text`, with its files.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ForwardRequest {
    #[serde(flatten)]
    pub draft: SendRequest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forward_message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forward_thread_id: Option<String>,
    /// The IANA zone the quoted dates are written in; the worker writes UTC without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
}

impl ThreadSummary {
    pub fn sender_str(&self) -> Option<&str> {
        self.from.as_ref().map(Address::display_str)
    }

    pub fn sender(&self) -> Option<String> {
        self.sender_str().map(str::to_string)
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

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct PendingSender {
    pub email: String,
    pub name: Option<String>,
    pub thread_count: i64,
    /// The sender's latest thread waiting in the Screener (absent from older workers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_thread_id: Option<String>,
    pub last_subject: Option<String>,
    pub last_at: i64,
}

impl PendingSender {
    pub fn address(&self) -> Address {
        Address {
            name: self.name.clone(),
            email: self.email.clone(),
        }
    }

    pub fn display_str(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&self.email)
    }

    pub fn display(&self) -> String {
        self.display_str().to_string()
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

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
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
    /// Whose mail it is (a user name; "owner" is the admin); in the admin's list of everyone's, its first member.
    /// Empty from a worker without users.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user: String,
    /// What a reply from this address should follow (tone, signature, standard answers); empty when there are none.
    pub reply_notes: String,
    /// Everyone it belongs to (user names): more than one, and it is shared, each with their own copy of its mail.
    /// Empty from a worker without shared mailboxes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_notes: Option<String>,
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

/// An app you let use your mail through MCP (`cloudmail mcp list`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct McpClient {
    /// What `cloudmail mcp revoke` takes.
    pub id: String,
    /// The name the app gave itself; anyone can give any.
    pub name: String,
    /// Where it was sent back when you let it in: a host, or an app's own scheme on a device.
    pub site: String,
    pub client_id: String,
    pub connected_at: i64,
    /// When it last used your mail, to ten minutes or so.
    pub used_at: i64,
}

/// The apps connected through MCP, and the address another connects to.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct McpClients {
    pub clients: Vec<McpClient>,
    /// `https://<web host>/mcp`; none while the web client has no host.
    pub url: Option<String>,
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
    /// The most messages the user may send in an hour, and in a day (the admin sets them). None from a worker from
    /// before sending limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_per_hour: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_per_day: Option<i64>,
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
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::base64::encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        crate::base64::decode(String::deserialize(d)?.trim().as_bytes()).map_err(serde::de::Error::custom)
    }
}

/// A message written and not yet sent, kept in your worker.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Draft {
    pub id: String,
    /// The address it is from ("Name <address>" or an address); empty for your default mailbox.
    pub from: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub text: String,
    /// The thread it answers, if any.
    pub thread_id: Option<String>,
    /// The message it answers, so it threads when sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    pub attachments: Vec<Attachment>,
    /// When it was last saved (Unix ms).
    pub updated_at: i64,
}

/// A draft as a list gives it: its first words and how many files it has. `Client::draft` gives it whole.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct DraftSummary {
    pub id: String,
    pub from: String,
    /// The worker gives at most the first 50 of each list.
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub snippet: String,
    pub thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    pub attachment_count: usize,
    pub updated_at: i64,
}

impl From<&Draft> for DraftSummary {
    fn from(d: &Draft) -> Self {
        Self {
            id: d.id.clone(),
            from: d.from.clone(),
            to: d.to.clone(),
            cc: d.cc.clone(),
            bcc: d.bcc.clone(),
            subject: d.subject.clone(),
            snippet: crate::text::snippet(&d.text, 200),
            thread_id: d.thread_id.clone(),
            reply_to_message_id: d.reply_to_message_id.clone(),
            attachment_count: d.attachments.len(),
            updated_at: d.updated_at,
        }
    }
}

impl DraftSummary {
    fn recipients(&self) -> impl Iterator<Item = &Address> {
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
    pub fn row(&self) -> ThreadSummary {
        ThreadSummary {
            id: self.id.clone(),
            subject: self.subject.clone(),
            folder: "drafts".into(),
            snippet: self.snippet.clone(),
            from: self.recipients().next().cloned(),
            to_address: Some(crate::text::bare_email(&self.from)).filter(|f| !f.is_empty()),
            message_count: 1,
            unread: false,
            has_attachments: self.attachment_count > 0,
            last_at: self.updated_at,
            ..Default::default()
        }
    }
}

/// Some of the drafts, and where those after them begin, when there are more.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DraftPage {
    pub drafts: Vec<DraftSummary>,
    pub next_cursor: Option<String>,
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

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ThreadDetail {
    pub thread: ThreadSummary,
    pub messages: Vec<Message>,
    /// The reply notes of the mailbox the thread came to: what a reply should follow. Empty when it has none (and
    /// from a worker from before them).
    #[serde(default)]
    pub reply_notes: String,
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

/// Single-request bootstrap snapshot returned by `GET /api/boot` (or assembled in parallel from legacy endpoints).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Boot {
    pub user: Option<Me>,
    pub identities: Vec<Address>,
    pub default_identity: Option<Address>,
    pub counts: Counts,
    pub labels: Vec<Label>,
    pub screener: Vec<PendingSender>,
    pub threads: Vec<ThreadSummary>,
}

impl Boot {
    pub fn identities_info(&self) -> Identities {
        Identities {
            identities: self.identities.clone(),
            default: self
                .default_identity
                .clone()
                .or_else(|| self.identities.first().cloned()),
        }
    }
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
        let listed = DraftSummary::from(&draft);
        assert_eq!(listed.to_line(), "Ann +2");
        let row = listed.row();
        assert_eq!((row.folder.as_str(), row.snippet.as_str()), ("drafts", "First go."));
        assert_eq!(row.to_address.as_deref(), Some("me@example.org"));
        assert!(row.has_attachments && row.is_from("ann@x.com"));

        // Nothing set: nothing on the wire, and the draft saved again is the draft.
        let none = DraftEdit::default();
        assert!(none.is_empty());
        assert_eq!(serde_json::to_value(&none).unwrap(), serde_json::json!({}));
        let edit = DraftEdit {
            cc: Some(Vec::new()),
            subject: Some("Plan B".into()),
            keep: Some(vec!["da_2".into()]),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&edit).unwrap(),
            serde_json::json!({ "cc": [], "subject": "Plan B", "keep_attachments": ["da_2"] })
        );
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
