//! What `cloudmail open <argument>` is asked to show, told by the argument's shape alone: a `mailto:` link to write
//! to, the Screener, or one item by the ID every command prints for it (and says to a harness, `GHOST_SOURCES`): a
//! thread or a draft, the worker's or a linked account's.
//!
//! The command line is one program and the app another, reached through GApplication, which takes files and links.
//! So an item goes to the app as a link of Cloudmail's own, `cloudmail:thread/<id>` or `cloudmail:draft/<id>` with
//! the ID percent-encoded ([`Target::link`]), and the app reads it back with [`Link::parse`].

/// What one argument of `cloudmail open` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A `mailto:` link, handed on as it is.
    Mailto(String),
    /// `cloudmail:screener`.
    Screener,
    /// A thread, by its ID: `t_…`, or `<account>:…`.
    Thread(String),
    /// A draft, by its ID: `d_…`, or `<account>:draft:…`.
    Draft(String),
}

impl Target {
    /// Reads an argument, or `None` for one that is none of Cloudmail's. `accounts` are the linked accounts, each
    /// its name, which prefixes its IDs, and its provider, which says what a thread's or a draft's ID looks like
    /// there: `gmail:18c2…` is a thread only where a Gmail account is named `gmail`, and `gmail:18c2…:1`, one of its
    /// attachments, is nothing to open.
    pub fn parse<N: AsRef<str>, P: AsRef<str>>(arg: &str, accounts: &[(N, P)]) -> Option<Target> {
        if arg.starts_with("mailto:") {
            return Some(Target::Mailto(arg.to_string()));
        }
        if let Some(rest) = arg.strip_prefix("cloudmail:") {
            return (rest == "screener").then_some(Target::Screener);
        }
        if own_id(arg, "t_") {
            return Some(Target::Thread(arg.to_string()));
        }
        if own_id(arg, "d_") {
            return Some(Target::Draft(arg.to_string()));
        }
        let (account, rest) = arg.split_once(':')?;
        let provider = accounts.iter().find(|(name, _)| name.as_ref() == account)?.1.as_ref();
        if !printable(rest) || rest == "draft" {
            return None;
        }
        match rest.strip_prefix("draft:") {
            Some(draft) => draft_shape(provider, draft).then(|| Target::Draft(arg.to_string())),
            None => thread_shape(provider, rest).then(|| Target::Thread(arg.to_string())),
        }
    }

    /// The argument the app is started with for it.
    pub fn link(&self) -> String {
        match self {
            Target::Mailto(link) => link.clone(),
            Target::Screener => "cloudmail:screener".into(),
            Target::Thread(id) => format!("cloudmail:thread/{}", urlencoding::encode(id)),
            Target::Draft(id) => format!("cloudmail:draft/{}", urlencoding::encode(id)),
        }
    }
}

/// The worker's own ID: the prefix, then letters and digits (`t_4f0c…`).
fn own_id(arg: &str, prefix: &str) -> bool {
    arg.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Letters, digits, `-` and `_`: Gmail's IDs, and base64url.
fn word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether `id`, an ID without its account's name, is a thread's as that provider's module writes one. A message
/// (`<thread>/<message>`) and an attachment are not what is opened.
fn thread_shape(provider: &str, id: &str) -> bool {
    match provider {
        // `<topic>`, or `<topic>:<its item in a box>`.
        "hey" => id.splitn(2, ':').all(digits),
        // Gmail's thread ID; `<message>:<part>` is an attachment.
        "gmail" => word(id),
        // `t` and base64url; `a…` is an attachment.
        "icloud" => id.strip_prefix('t').is_some_and(word),
        _ => !id.is_empty() && !id.contains('/'),
    }
}

/// The same for a draft's, after `draft:`.
fn draft_shape(provider: &str, id: &str) -> bool {
    match provider {
        "hey" => digits(id),
        "gmail" | "icloud" => word(id),
        _ => !id.is_empty(),
    }
}

/// No spaces and nothing unprintable: an ID is one word. Nor a percent sign, which no ID has: GIO undoes a link's
/// escapes on the way to the app, or does not, and the ID has to read the same either way.
fn printable(id: &str) -> bool {
    id.chars().all(|c| c.is_ascii_graphic() && c != '%')
}

/// A link of Cloudmail's own, as the app is handed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Screener,
    Thread(String),
    Draft(String),
}

impl Link {
    /// Reads `cloudmail:screener`, `cloudmail:thread/<id>` and `cloudmail:draft/<id>`. GIO may hand a link on with
    /// slashes after the colon (`cloudmail:///screener`), as it does a `mailto:`, and with the ID's escapes undone.
    pub fn parse(uri: &str) -> Option<Link> {
        let rest = uri.strip_prefix("cloudmail:")?.trim_start_matches('/');
        if rest.trim_end_matches('/') == "screener" {
            return Some(Link::Screener);
        }
        let (kind, id) = rest.split_once('/')?;
        let id = urlencoding::decode(id).ok()?.into_owned();
        if id.is_empty() || !printable(&id) {
            return None;
        }
        match kind {
            "thread" => Some(Link::Thread(id)),
            "draft" => Some(Link::Draft(id)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNTS: &[(&str, &str)] = &[
        ("hey", "hey"),
        ("gmail", "gmail"),
        ("gmail-2", "gmail"),
        ("icloud", "icloud"),
    ];
    const NONE: &[(&str, &str)] = &[];

    #[test]
    fn an_argument_is_told_by_its_shape() {
        let thread = |id: &str| Some(Target::Thread(id.into()));
        let draft = |id: &str| Some(Target::Draft(id.into()));
        let parse = |arg: &str| Target::parse(arg, ACCOUNTS);
        // Every shape a thread's ID has: the worker's, HEY's in a box and outside one, Gmail's, iCloud Mail's.
        assert_eq!(parse("t_4f0c2a9be1d34c7a8b10"), thread("t_4f0c2a9be1d34c7a8b10"));
        assert_eq!(parse("hey:1234567:89012"), thread("hey:1234567:89012"));
        assert_eq!(parse("hey:1234567"), thread("hey:1234567"));
        assert_eq!(parse("gmail:18c2f0a9b7d1e345"), thread("gmail:18c2f0a9b7d1e345"));
        assert_eq!(parse("gmail-2:18c2f0a9b7d1e345"), thread("gmail-2:18c2f0a9b7d1e345"));
        assert_eq!(
            parse("icloud:teyJtIjoiSU5CT1gifQ-_"),
            thread("icloud:teyJtIjoiSU5CT1gifQ-_")
        );
        // And a draft's.
        assert_eq!(parse("d_4f0c2a9be1d34c7a8b10"), draft("d_4f0c2a9be1d34c7a8b10"));
        assert_eq!(
            parse("gmail:draft:r-8412345678901234567"),
            draft("gmail:draft:r-8412345678901234567")
        );
        assert_eq!(parse("hey:draft:4101"), draft("hey:draft:4101"));
        assert_eq!(parse("icloud:draft:77"), draft("icloud:draft:77"));
        // The links it took before.
        let link = "mailto:sam@example.com?subject=Lake%20photos";
        assert_eq!(parse(link), Some(Target::Mailto(link.into())));
        assert_eq!(parse("cloudmail:screener"), Some(Target::Screener));
    }

    #[test]
    fn what_is_not_cloudmail_s_is_refused() {
        for other in [
            "",
            "screener",
            "inbox",
            "t_",
            "d_",
            "t_1/2",
            "t_a b",
            "m_4f0c2a9be1d34c7a8b10",
            "a_4f0c2a9be1d34c7a8b10",
            "cloudmail:inbox",
            "cloudmail:",
            "cloudmail:thread/t_1",
            "https://example.com/",
            "file:///etc/passwd",
            "/etc/passwd",
            "work:18c2f0a9b7d1e345",
            "gmail:",
            "gmail:draft",
            "gmail:draft:",
            "gmail:18c2f0a9b7d1e345/18c2f0a9b7d1e346",
            "hey:1234567/89",
            "gmail:a b",
            "gmail:18c2%2F",
            ":x",
            // A linked account's IDs that are neither a thread's nor a draft's: an attachment's, a message's, and
            // what no command prints.
            "gmail:18c2f0a9b7d1e345:1",
            "gmail-2:18c2f0a9b7d1e345:0.1",
            "icloud:aeyJmIjoiSU5CT1gifQ",
            "icloud:meyJmIjoiSU5CT1gifQ",
            "icloud:t",
            "hey:1:2:3",
            "hey:abc",
            "hey:$(id)",
            "hey:draft:abc",
            "hey:draft:1:2",
            "gmail:draft:r-1:0",
            "icloud:draft:77:1",
        ] {
            assert_eq!(Target::parse(other, ACCOUNTS), None, "{other:?}");
        }
        // An account's ID is one only where that account is linked.
        assert_eq!(Target::parse("gmail:18c2f0a9b7d1e345", NONE), None);
        assert!(Target::parse("t_4f0c2a9be1d34c7a8b10", NONE).is_some());
        // And it is read as that account's provider writes it, whatever the account is named.
        assert!(Target::parse("work:18c2f0a9b7d1e345", &[("work", "gmail")]).is_some());
        assert_eq!(Target::parse("work:1234567:89012", &[("work", "gmail")]), None);
        assert!(Target::parse("work:1234567:89012", &[("work", "hey")]).is_some());
    }

    #[test]
    fn an_item_reaches_the_app_as_a_link_it_reads_back() {
        for id in ["t_4f0c", "hey:1234567:89012", "gmail-2:18c2", "icloud:teyJtIjoi-_"] {
            let link = Target::Thread(id.into()).link();
            assert!(
                link.starts_with("cloudmail:thread/") && !link["cloudmail:".len()..].contains(':'),
                "{link}"
            );
            assert_eq!(Link::parse(&link), Some(Link::Thread(id.into())), "{link}");
        }
        for id in ["d_4f0c", "gmail:draft:r-84", "hey:draft:4101", "icloud:draft:77"] {
            assert_eq!(
                Link::parse(&Target::Draft(id.into()).link()),
                Some(Link::Draft(id.into()))
            );
        }
        assert_eq!(Target::Screener.link(), "cloudmail:screener");
        // As GIO hands them on: slashes after the colon, the escapes undone or not.
        assert_eq!(
            Link::parse("cloudmail:///thread/hey:1:2"),
            Some(Link::Thread("hey:1:2".into()))
        );
        assert_eq!(
            Link::parse("cloudmail:///draft/gmail%3Adraft%3Ar-1"),
            Some(Link::Draft("gmail:draft:r-1".into()))
        );
        assert_eq!(Link::parse("cloudmail:screener"), Some(Link::Screener));
        assert_eq!(Link::parse("cloudmail:///screener"), Some(Link::Screener));
        assert_eq!(Link::parse("cloudmail:screener/"), Some(Link::Screener));
        for other in [
            "cloudmail:inbox",
            "cloudmail:",
            "cloudmail:thread/",
            "cloudmail:thread",
            "cloudmail:message/m_1",
            "cloudmail:screener?x=1",
            "mailto:screener",
            "screener",
            "",
        ] {
            assert_eq!(Link::parse(other), None, "{other:?}");
        }
    }
}
