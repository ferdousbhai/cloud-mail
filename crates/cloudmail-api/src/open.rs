//! What `cloudmail open <argument>` is asked to show, told by the argument's shape alone: a `mailto:` link to write
//! to, the Screener, or one item by the ID every command prints for it (and says to a harness, `GHOST_SOURCES`): a
//! thread or a draft.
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
    /// A thread, by its ID: `t_…`.
    Thread(String),
    /// A draft, by its ID: `d_…`.
    Draft(String),
}

impl Target {
    /// Reads an argument, or `None` for one that is none of Cloudmail's.
    pub fn parse(arg: &str) -> Option<Target> {
        if arg.starts_with("mailto:") {
            return Some(Target::Mailto(arg.to_string()));
        }
        if let Some(rest) = arg.strip_prefix("cloudmail:") {
            return (rest == "screener").then_some(Target::Screener);
        }
        if own_id(arg, "t_") {
            return Some(Target::Thread(arg.to_string()));
        }
        own_id(arg, "d_").then(|| Target::Draft(arg.to_string()))
    }

    /// The argument the app is started with for it.
    pub fn link(&self) -> String {
        match self {
            Target::Mailto(link) => link.clone(),
            Target::Screener => "cloudmail:screener".into(),
            Target::Thread(id) => format!("cloudmail:thread/{}", crate::text::percent_encode(id)),
            Target::Draft(id) => format!("cloudmail:draft/{}", crate::text::percent_encode(id)),
        }
    }
}

/// The worker's own ID: the prefix, then letters and digits (`t_4f0c…`).
fn own_id(arg: &str, prefix: &str) -> bool {
    arg.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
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
        let id = crate::text::percent_decode(id).ok()?;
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

    #[test]
    fn an_argument_is_told_by_its_shape() {
        assert_eq!(
            Target::parse("t_4f0c2a9be1d34c7a8b10"),
            Some(Target::Thread("t_4f0c2a9be1d34c7a8b10".into()))
        );
        assert_eq!(
            Target::parse("d_4f0c2a9be1d34c7a8b10"),
            Some(Target::Draft("d_4f0c2a9be1d34c7a8b10".into()))
        );
        let link = "mailto:sam@example.com?subject=Lake%20photos";
        assert_eq!(Target::parse(link), Some(Target::Mailto(link.into())));
        assert_eq!(Target::parse("cloudmail:screener"), Some(Target::Screener));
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
            "t_$(id)",
            "m_4f0c2a9be1d34c7a8b10",
            "a_4f0c2a9be1d34c7a8b10",
            "cloudmail:inbox",
            "cloudmail:",
            "cloudmail:thread/t_1",
            "https://example.com/",
            "file:///etc/passwd",
            "/etc/passwd",
            "work:18c2f0a9b7d1e345",
            ":x",
        ] {
            assert_eq!(Target::parse(other), None, "{other:?}");
        }
    }

    #[test]
    fn an_item_reaches_the_app_as_a_link_it_reads_back() {
        let link = Target::Thread("t_4f0c".into()).link();
        assert_eq!(link, "cloudmail:thread/t_4f0c");
        assert_eq!(Link::parse(&link), Some(Link::Thread("t_4f0c".into())));
        assert_eq!(
            Link::parse(&Target::Draft("d_4f0c".into()).link()),
            Some(Link::Draft("d_4f0c".into()))
        );
        assert_eq!(Target::Screener.link(), "cloudmail:screener");
        // As GIO hands them on: slashes after the colon.
        assert_eq!(Link::parse("cloudmail:///thread/t_1"), Some(Link::Thread("t_1".into())));
        assert_eq!(Link::parse("cloudmail:///draft/d_1"), Some(Link::Draft("d_1".into())));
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
