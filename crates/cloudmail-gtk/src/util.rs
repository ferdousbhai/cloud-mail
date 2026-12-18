pub use cloudmail_api::text::{format_addresses, quote, reply_subject, split_addresses, unused_path};
use gtk::{gio, glib, prelude::*};

/// Runs `work` on a worker thread and hands its result to `done` on the GTK main loop.
pub fn run<T, E, W, D>(work: W, done: D)
where
    T: Send + 'static,
    E: Into<String> + Send + 'static,
    W: FnOnce() -> Result<T, E> + Send + 'static,
    D: FnOnce(Result<T, String>) + 'static,
{
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || work().map_err(Into::into))
            .await
            .unwrap_or_else(|_| Err(omui::tr("the background task crashed")));
        done(result);
    });
}

/// Like [`run`], preserving [`cloudmail_api::Error`] so callers can inspect `ErrorKind` (e.g. `Unauthorized`).
pub fn run_api<T, W, D>(work: W, done: D)
where
    T: Send + 'static,
    W: FnOnce() -> cloudmail_api::Result<T> + Send + 'static,
    D: FnOnce(cloudmail_api::Result<T>) + 'static,
{
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(work).await.unwrap_or_else(|_| {
            Err(cloudmail_api::Error::new(
                cloudmail_api::ErrorKind::Api,
                omui::tr("the background task crashed"),
            ))
        });
        done(result);
    });
}

/// As [`run`], for work that sends or changes something (a message, a move, a file): through `omui::background`,
/// which holds the application until `done` has run. Closing the last window ends the main loop under whatever is
/// still running, and the hold keeps the app going, without a window, until the work is finished and its outcome
/// dealt with. Reads go through [`run`] instead, so that a slow one is not a reason to stay running out of sight.
pub fn write<T, E, W, D>(work: W, done: D)
where
    T: Send + 'static,
    E: Into<String> + Send + 'static,
    W: FnOnce() -> Result<T, E> + Send + 'static,
    D: FnOnce(Result<T, String>) + 'static,
{
    omui::background(
        move || work().map_err(Into::into),
        move |result| done(result.and_then(|r| r)),
    );
}

#[derive(Debug, Default, Clone)]
pub struct Draft {
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub reply_to_message_id: Option<String>,
    pub from: Option<String>,
    /// What `drafts::Store` keeps it under, for a draft opened from there; a new message has none yet.
    pub id: Option<String>,
    /// The draft it is in Drafts, which Send and Discard then act on;
    /// none for a message that was never saved there.
    pub remote: Option<String>,
    /// That draft's files, which stay on it unless they are removed.
    pub files: Vec<cloudmail_api::Attachment>,
    /// For a change to that draft kept by `drafts::Store` from an earlier run: what its window first held.
    pub opened: Option<Opened>,
}

/// What the window of a draft from Drafts held as it opened. Only what differs from it is saved to the draft, so a
/// window opened again at the next start has to know it still: against nothing, a field the owner emptied would
/// look untouched, and the draft would be sent with what they had taken out.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Opened {
    /// To, Cc, Bcc, Subject and the text.
    pub fields: [String; 5],
    pub from: Option<String>,
    /// One of the draft's files was taken off it in the window; `Draft::files` are those left.
    pub unkept: bool,
}

impl Draft {
    /// A draft from Drafts, to open in a compose window.
    pub fn from_saved(d: &cloudmail_api::Draft) -> Self {
        Self {
            to: format_addresses(&d.to),
            cc: format_addresses(&d.cc),
            bcc: format_addresses(&d.bcc),
            subject: d.subject.clone(),
            body: d.text.clone(),
            reply_to_message_id: d.reply_to_message_id.clone(),
            from: Some(cloudmail_api::text::bare_email(&d.from)).filter(|f| !f.is_empty()),
            id: None,
            remote: Some(d.id.clone()),
            files: d.attachments.clone(),
            opened: None,
        }
    }
}

pub fn parse_mailto(uri: &str) -> Draft {
    // GIO hands us "mailto:///a@b.com" for URIs passed on the command line.
    let rest = uri.strip_prefix("mailto:").unwrap_or(uri).trim_start_matches('/');
    let (addr, query) = rest.split_once('?').unwrap_or((rest, ""));
    let decode = |s: &str| cloudmail_api::text::percent_decode(s).unwrap_or_else(|_| s.to_string());
    let mut draft = Draft {
        to: decode(addr),
        ..Default::default()
    };
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = decode(v);
        match k.to_ascii_lowercase().as_str() {
            "to" => {
                if draft.to.is_empty() {
                    draft.to = v;
                } else {
                    draft.to = format!("{}, {v}", draft.to);
                }
            }
            "cc" => draft.cc = v,
            "bcc" => draft.bcc = v,
            "subject" => draft.subject = v,
            "body" => draft.body = v,
            _ => {}
        }
    }
    draft
}

/// Builds a native desktop notification with Cloudmail's icon and an optional click-to-open target link.
pub fn build_notification(title: &str, body: &str, link: Option<&str>) -> gio::Notification {
    let notification = gio::Notification::new(title);
    if !body.is_empty() {
        notification.set_body(Some(body));
    }
    notification.set_icon(&gio::ThemedIcon::new(crate::NAME));
    if let Some(link) = link {
        notification.set_default_action_and_target_value("app.open-link", Some(&link.to_variant()));
    }
    notification
}

/// Sends a desktop notification through `GApplication` (no `notify-send` fork). Quietly skips when no
/// registered application or session D-Bus connection is active (such as headless Broadway QA runs).
pub fn notify(title: &str, body: &str, link: Option<&str>) {
    let Some(app) = gio::Application::default() else {
        return;
    };
    if !app.is_registered() || app.dbus_connection().is_none() {
        return;
    }
    app.send_notification(None, &build_notification(title, body, link));
}

pub fn open_uri(uri: &str) {
    if let Err(e) = gio::AppInfo::launch_default_for_uri(uri, gio::AppLaunchContext::NONE) {
        eprintln!("could not open {uri}: {e}");
    }
}

pub fn subject_or_placeholder(subject: &str) -> String {
    if subject.trim().is_empty() {
        omui::tr("(no subject)")
    } else {
        subject.to_owned()
    }
}

pub fn escape_html_into(s: &str, out: &mut String) {
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let rep = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => continue,
        };
        out.push_str(&s[start..i]);
        out.push_str(rep);
        start = i + 1;
    }
    out.push_str(&s[start..]);
}

pub fn escape_html(s: &str) -> String {
    if !s.bytes().any(|b| matches!(b, b'&' | b'<' | b'>' | b'"')) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len() + 16);
    escape_html_into(s, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_from_drafts_opens_with_its_fields_and_files() {
        let who = |name: Option<&str>, email: &str| cloudmail_api::Address {
            name: name.map(str::to_string),
            email: email.into(),
        };
        let saved = cloudmail_api::Draft {
            id: "d_r1".into(),
            from: "Robin Vale <billing@example.org>".into(),
            to: vec![who(Some("Mika"), "mika@example.com"), who(None, "sam@example.com")],
            cc: vec![who(None, "ines@example.net")],
            bcc: vec![who(Some("Ana"), "ana@example.net")],
            subject: "Lake photos".into(),
            text: "All forty.".into(),
            attachments: vec![cloudmail_api::Attachment {
                id: "a_1".into(),
                filename: "lake.jpg".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let d = Draft::from_saved(&saved);
        assert_eq!(d.to, "Mika <mika@example.com>, sam@example.com");
        assert_eq!(d.cc, "ines@example.net");
        assert_eq!(d.bcc, "Ana <ana@example.net>", "shown, as everyone it goes to is");
        assert_eq!((d.subject.as_str(), d.body.as_str()), ("Lake photos", "All forty."));
        assert_eq!(d.from.as_deref(), Some("billing@example.org"));
        assert_eq!(d.remote.as_deref(), Some("d_r1"));
        assert_eq!((d.id, d.files.len()), (None, 1));
        let plain = Draft::from_saved(&cloudmail_api::Draft::default());
        assert_eq!(plain.from, None, "the usual address");
    }

    #[test]
    fn parses_mailto() {
        let d = parse_mailto("mailto:foo@bar.com?subject=Hello%20there&cc=x@y.z&bcc=w@y.z&body=Hi%20you");
        assert_eq!(parse_mailto("mailto:a+tag@b.com").to, "a+tag@b.com");
        assert_eq!(parse_mailto("mailto:///a@b.com?subject=x").to, "a@b.com");
        assert_eq!(d.to, "foo@bar.com");
        assert_eq!(d.subject, "Hello there");
        assert_eq!(d.cc, "x@y.z");
        assert_eq!(d.bcc, "w@y.z");
        assert_eq!(d.body, "Hi you");
    }

    #[test]
    fn builds_gio_notifications_and_skips_safely_without_bus() {
        let _n1 = build_notification("Sam", "Lunch?", Some("cloudmail:thread/t_1"));
        let _n2 = build_notification("3 new emails", "", None);
        // Must be a clean no-op without an active GApplication / D-Bus session.
        notify("Sam", "Lunch?", Some("cloudmail:thread/t_1"));
    }
}
