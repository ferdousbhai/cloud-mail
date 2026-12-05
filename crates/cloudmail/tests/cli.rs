//! End-to-end tests: the real `cloudmail` binary against an in-process mock worker.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

mod support;

const NO_BUS: &str = "unix:path=/nonexistent/cloudmail-test-bus";

#[derive(Debug, Clone)]
struct Req {
    method: String,
    path: String,
    body: Value,
    auth: String,
}

struct Mock {
    url: String,
    log: Arc<Mutex<Vec<Req>>>,
}

fn mock(handler: impl Fn(&Req) -> (u16, Vec<u8>, &'static str) + Send + Sync + 'static) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);
    let log2 = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (handler, log) = (handler.clone(), log2.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let mut parts = line.split_whitespace();
                    let (method, path) = (
                        parts.next().unwrap_or("").to_string(),
                        parts.next().unwrap_or("").to_string(),
                    );
                    let (mut len, mut auth) = (0usize, String::new());
                    loop {
                        let mut h = String::new();
                        reader.read_line(&mut h).unwrap();
                        let h = h.trim_end();
                        if h.is_empty() {
                            break;
                        }
                        let (k, v) = h.split_once(':').unwrap_or((h, ""));
                        match k.to_ascii_lowercase().as_str() {
                            "content-length" => len = v.trim().parse().unwrap_or(0),
                            "authorization" => auth = v.trim().to_string(),
                            _ => {}
                        }
                    }
                    let mut body = vec![0; len];
                    reader.read_exact(&mut body).unwrap();
                    let req = Req {
                        method,
                        path,
                        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
                        auth,
                    };
                    log.lock().unwrap().push(req.clone());
                    // Redeeming an invite is the one call without a token.
                    let (status, bytes, ctype) = if req.auth != "Bearer test-token" && req.path != "/api/connect" {
                        (401, br#"{"error":"unauthorized"}"#.to_vec(), "application/json")
                    } else {
                        handler(&req)
                    };
                    let head = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\ncontent-disposition: attachment; filename*=UTF-8''menu%20card.pdf\r\n\r\n",
                        bytes.len()
                    );
                    if stream
                        .write_all(head.as_bytes())
                        .and_then(|_| stream.write_all(&bytes))
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    Mock { url, log }
}

fn ok(v: Value) -> (u16, Vec<u8>, &'static str) {
    (200, v.to_string().into_bytes(), "application/json")
}

fn thread_summary(id: &str, folder: &str, last_at: i64) -> Value {
    json!({
        "id": id, "subject": format!("Subject {id}"), "folder": folder, "snippet": "hi",
        "from": { "name": "Joe", "email": "joe@x.com" }, "to_address": "support@example.org",
        "message_count": 1, "unread": true, "has_attachments": true, "last_at": last_at
    })
}

fn detail() -> Value {
    json!({
        "thread": thread_summary("t_1", "inbox", 1000),
        "messages": [{
            "id": "m_1", "thread_id": "t_1", "outgoing": false,
            "from": { "name": "Joe", "email": "joe@x.com" },
            "to": [{ "name": "", "email": "support@example.org" }, { "name": "Ops", "email": "ops@x.com" }],
            "cc": [{ "name": "", "email": "hi@example.com" }], "reply_to": [],
            "subject": "Order", "date": 1000, "text": null,
            "html": "<p>Where is <b>it</b>?</p>", "message_id": "<a@x>",
            "attachments": [{ "id": "a_1", "filename": "menu card.pdf", "mime_type": "application/pdf", "size": 4, "inline": false }],
            "auth": { "dmarc": "fail", "spf": "pass", "dkim": null, "spam_score": null }
        }]
    })
}

/// Every sender the fake Gmail and iCloud Mail accounts have.
const APPROVED_SENDERS: &[&str] = &[
    "ana@example.net",
    "joe@x.com",
    "receipts@shop.example",
    "lee@example.org",
    "travel@example.net",
    "bob@example.com",
    "news@example.org",
    "lunch@example.com",
];

fn default_handler(req: &Req) -> (u16, Vec<u8>, &'static str) {
    let p = req.path.as_str();
    match (req.method.as_str(), p) {
        ("POST", "/api/senders/batch") => ok(json!({ "ok": true, "changed": 0 })),
        // What a linked account's lists start from: everyone the fake accounts hear from, approved.
        ("GET", "/api/senders?status=approved") => ok(json!({ "senders": APPROVED_SENDERS
            .iter()
            .map(|e| json!({ "email": e, "name": "", "status": "approved", "decided_at": 1 }))
            .collect::<Vec<_>>() })),
        ("GET", _) if p.starts_with("/api/senders?status=") => ok(json!({ "senders": [] })),
        ("GET", "/api/counts") => ok(json!({ "screener": 1, "inbox": 2, "inbox_unread": 1 })),
        ("GET", _) if p.starts_with("/api/threads?") => {
            if p.contains("since=2000") {
                ok(json!({ "threads": [thread_summary("t_new", "screener", 3000)] }))
            } else if p.contains("since=3000") {
                ok(json!({ "threads": [] }))
            } else if p.contains("limit=1&") || p.ends_with("limit=1") {
                ok(json!({ "threads": [thread_summary("t_top", "inbox", 2000)] }))
            } else if refinements(p).is_empty() {
                ok(json!({ "threads": [thread_summary("t_1", "inbox", 1000), thread_summary("t_2", "inbox", 900)] }))
            } else {
                // A refined search, which a current worker answers naming the refinements it applied.
                ok(json!({ "threads": [thread_summary("t_1", "inbox", 1000)], "refinements": refinements(p) }))
            }
        }
        ("GET", "/api/threads/t_1") => ok(detail()),
        ("GET", "/api/identities") => ok(json!({
            "identities": [{ "name": "Me", "email": "hi@example.com" }, { "name": "Support", "email": "support@example.org" }],
            "default": { "name": "Me", "email": "hi@example.com" }
        })),
        ("GET", "/api/screener") => ok(
            json!({ "senders": [{ "email": "new@y.com", "name": "New", "thread_count": 2, "last_subject": "Hello", "last_at": 5 }] }),
        ),
        ("GET", "/api/mailboxes") => {
            ok(json!({ "mailboxes": [{ "email": "hi@example.com", "name": "Me", "screen": true, "position": 0 }] }))
        }
        ("GET", "/api/settings") => ok(json!({ "settings": { "forward_to": "" } })),
        ("GET", "/api/attachments/a_1") => (200, b"%PDF".to_vec(), "application/pdf"),
        ("POST", "/api/threads/t_1/move") | ("POST", "/api/threads/t_1/read") => ok(json!({ "ok": true })),
        ("POST", "/api/senders/new%40y.com") => ok(json!({ "ok": true, "moved": 2 })),
        ("POST", _) if p.starts_with("/api/senders/") && p != "/api/senders/batch" => {
            ok(json!({ "ok": true, "moved": 0 }))
        }
        ("POST", "/api/send") => ok(json!({ "ok": true, "thread_id": "t_1", "message": null })),
        ("PUT", "/api/mailboxes/support%40x.com") => ok(
            json!({ "ok": true, "mailbox": { "email": "support@x.com", "name": "X", "screen": false, "position": 1 } }),
        ),
        ("PATCH", "/api/settings") => ok(json!({ "ok": true, "settings": { "forward_to": req.body["forward_to"] } })),
        _ => (404, br#"{"error":"not found"}"#.to_vec(), "application/json"),
    }
}

/// The search refinements among a request's parameters, by the worker's names for them.
fn refinements(path: &str) -> Vec<String> {
    let known = [
        "from",
        "to",
        "subject",
        "exact",
        "any",
        "none",
        "date_since",
        "date_before",
        "in",
        "attachment",
    ];
    path.split_once('?')
        .map_or("", |(_, query)| query)
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(name, _)| known.contains(name))
        .map(|(name, _)| name.to_string())
        .collect()
}

/// A worker from before the refinements: it ignores them and names none.
fn older_worker(req: &Req) -> (u16, Vec<u8>, &'static str) {
    if req.method == "GET" && req.path.starts_with("/api/threads?") {
        return ok(json!({ "threads": [thread_summary("t_1", "inbox", 1000), thread_summary("t_2", "inbox", 900)] }));
    }
    default_handler(req)
}

fn temp_home(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cloudmail-it-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn cloudmail(m: &Mock, args: &[&str], stdin: Option<&str>) -> Output {
    cloudmail_env(m, args, stdin, &[])
}

/// `cloudmail` with environment variables changed (Some) or removed (None) after the defaults.
fn cloudmail_env(m: &Mock, args: &[&str], stdin: Option<&str>, env: &[(&str, Option<&str>)]) -> Output {
    let home = temp_home("home");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cloudmail"));
    // Never the real session bus (keyring, icloud-session): a test that needs one gives its own.
    cmd.env("DBUS_SESSION_BUS_ADDRESS", NO_BUS);
    cmd.args(args)
        // Nor the user's data directory: the CLI renames the app's old .desktop file in a mimeapps.list there.
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("HOME", &home)
        .env("CLOUDMAIL_API_URL", &m.url)
        .env("CLOUDMAIL_API_TOKEN", "test-token")
        .env_remove("CLOUD_MAIL_API_URL")
        .env_remove("CLOUD_MAIL_API_TOKEN")
        .current_dir(&home)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        match v {
            Some(v) => cmd.env(k, v),
            None => cmd.env_remove(k),
        };
    }
    let mut child = cmd.spawn().unwrap();
    if let Some(s) = stdin {
        child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
    }
    child.wait_with_output().unwrap()
}

/// The JSON a command printed: its envelope on stdout when it worked, its error at the end of stderr when it failed,
/// with nothing on stdout then, so that a caller reading stdout never takes a failure for a result.
fn json_out(o: &Output) -> Value {
    let printed = if o.status.success() {
        &o.stdout
    } else {
        assert!(
            o.stdout.is_empty(),
            "a failure prints nothing on stdout: {}",
            String::from_utf8_lossy(&o.stdout)
        );
        // What the command said as it went (an install, a sign-in) comes first; the error is the last thing it says.
        let start = o.stderr.windows(2).rposition(|w| w == b"\n{").map_or(0, |i| i + 1);
        &o.stderr[start..]
    };
    serde_json::from_slice(printed).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}

/// Asserts that a command failed as Omarchy's command lines do, with exit 1, and that its error on stderr gives the
/// failure's class as `error.kind`: the old exit codes 2 to 5 are those kinds now.
macro_rules! assert_fails {
    ($o:expr, $kind:expr $(, $($msg:tt)+)?) => {{
        let o: &Output = &$o;
        assert_eq!(o.status.code(), Some(1) $(, $($msg)+)?);
        let v = json_out(o);
        assert_eq!(v["ok"], false, "{v}");
        assert_eq!(v["error"]["kind"], $kind, "{v}");
    }};
}

fn requests(m: &Mock) -> Vec<Req> {
    m.log.lock().unwrap().clone()
}

#[test]
fn inbox_envelope_and_selectors() {
    let m = mock(default_handler);
    let o = cloudmail(&m, &["inbox"], None);
    assert!(o.status.success());
    let v = json_out(&o);
    assert_eq!(v["ok"], true);
    assert_eq!(v["summary"], "2 threads in inbox");
    assert_eq!(v["data"][0]["id"], "t_1");
    assert!(
        v["breadcrumbs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["command"] == "cloudmail thread read <thread-id>")
    );

    let o = cloudmail(&m, &["inbox", "--ids-only"], None);
    assert_eq!(String::from_utf8_lossy(&o.stdout), "t_1\nt_2\n");
    let o = cloudmail(&m, &["inbox", "--count"], None);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "2");
    assert!(
        requests(&m)
            .iter()
            .any(|r| r.path == "/api/threads?folder=inbox&limit=25")
    );
}

#[test]
fn thread_read_strips_html_and_flags_dmarc() {
    let m = mock(default_handler);
    let v = json_out(&cloudmail(&m, &["thread", "read", "t_1"], None));
    let msg = &v["data"]["messages"][0];
    assert_eq!(msg["text"], "Where is it?");
    assert!(msg.get("html").is_none());
    assert_eq!(msg["auth"]["dmarc"], "fail");
    assert!(
        !requests(&m).iter().any(|r| r.path.ends_with("/read")),
        "read must not mark read by default"
    );

    let o = cloudmail(&m, &["thread", "read", "t_1", "--styled"], None);
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(text.contains("sender not verified (its domain"), "{text}");
    assert!(text.contains("menu card.pdf"));

    cloudmail(&m, &["thread", "read", "t_1", "--mark-read"], None);
    assert!(
        requests(&m)
            .iter()
            .any(|r| r.path == "/api/threads/t_1/read" && r.body["unread"] == false)
    );
}

#[test]
fn screener_and_bulk_actions() {
    let m = mock(default_handler);
    let v = json_out(&cloudmail(&m, &["screener"], None));
    assert_eq!(v["data"][0]["email"], "new@y.com");

    let v = json_out(&cloudmail(&m, &["screener", "approve", "New <New@Y.com>"], None));
    assert_eq!(v["data"][0]["moved"], 2);
    let r = requests(&m)
        .into_iter()
        .find(|r| r.path == "/api/senders/new%40y.com")
        .unwrap();
    assert_eq!(r.body["status"], "approved");

    // A bad address anywhere in the list decides nobody.
    let o = cloudmail(&m, &["screener", "block", "other@y.com", "not-an-address"], None);
    assert_fails!(o, "usage");
    assert!(!requests(&m).iter().any(|r| r.path == "/api/senders/other%40y.com"));

    // A partial failure still archives what it can, but exits with the failure's code.
    let o = cloudmail(&m, &["thread", "archive", "t_1", "t_missing"], None);
    assert_fails!(o, "not_found");
    let v = json_out(&o);
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "not_found");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("1 thread archived, 1 failed; t_missing: "),
        "{v}"
    );
    assert_eq!(v["error"]["hint"], "done: t_1");
    assert!(requests(&m).iter().any(|r| r.path == "/api/threads/t_1/move"));

    let o = cloudmail(&m, &["thread", "delete", "t_1"], None);
    assert_fails!(o, "usage");
    assert_eq!(json_out(&o)["error"]["code"], "confirmation_required");
    assert!(!requests(&m).iter().any(|r| r.method == "DELETE"));
}

#[test]
fn reply_uses_receiving_mailbox_and_threads() {
    let m = mock(default_handler);
    let v = json_out(&cloudmail(
        &m,
        &["reply", "t_1", "--all", "-m", "On its way", "--dry-run"],
        None,
    ));
    let req = &v["data"]["request"];
    assert_eq!(req["from"], "support@example.org");
    assert_eq!(req["to"], json!(["Joe <joe@x.com>"]));
    assert_eq!(req["cc"], json!(["Ops <ops@x.com>"]));
    assert_eq!(req["subject"], "Re: Order");
    assert_eq!(req["reply_to_message_id"], "m_1");
    assert!(req["text"].as_str().unwrap().starts_with("On its way\n\nOn "));
    assert!(req["text"].as_str().unwrap().contains("> Where is it?"));
    assert!(
        !requests(&m).iter().any(|r| r.path == "/api/send"),
        "dry run must not send"
    );

    let o = cloudmail(&m, &["reply", "t_1", "--no-quote"], Some("Thanks!\n"));
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let sent = requests(&m).into_iter().find(|r| r.path == "/api/send").unwrap();
    assert_eq!(sent.body["text"], "Thanks!\n");
    assert_eq!(sent.body["reply_to_message_id"], "m_1");
}

#[test]
fn compose_from_stdin_and_mailbox_settings() {
    let m = mock(default_handler);
    let o = cloudmail(
        &m,
        &[
            "compose",
            "--to",
            "a@b.com, \"Last, First\" <c@d.com>",
            "--subject",
            "Hi",
        ],
        Some("Body\n"),
    );
    assert!(o.status.success());
    let sent = requests(&m).into_iter().find(|r| r.path == "/api/send").unwrap();
    assert_eq!(sent.body["to"], json!(["a@b.com", "\"Last, First\" <c@d.com>"]));
    assert_eq!(sent.body["text"], "Body\n");

    let o = cloudmail(
        &m,
        &["mailbox", "add", "support@x.com", "--name", "X", "--direct"],
        None,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let put = requests(&m).into_iter().find(|r| r.method == "PUT").unwrap();
    assert_eq!(put.body, json!({ "name": "X", "screen": false }));

    let v = json_out(&cloudmail(&m, &["settings", "set", "forward-to", ""], None));
    assert_eq!(v["data"]["forward_to"], "");
    assert!(
        requests(&m)
            .iter()
            .any(|r| r.method == "PATCH" && r.body == json!({ "forward_to": "" }))
    );
}

#[test]
fn users_are_invited_listed_and_revoked() {
    let m = mock(|r| match (r.method.as_str(), r.path.as_str()) {
        ("POST", "/api/users") => ok(json!({
            "ok": true,
            "user": { "name": r.body["name"], "role": "user", "mailboxes": r.body["mailboxes"], "connected": false },
            "invite": { "code": "inv_1", "url": "https://w.example/invite/inv_1", "expires_at": 1_800_000_000_000i64 },
        })),
        ("PUT", _) => ok(json!({ "ok": true, "mailbox": { "email": "x", "name": "", "screen": true, "position": 0 } })),
        ("GET", "/api/users") => ok(json!({ "users": [
            { "name": "owner", "role": "admin", "mailboxes": ["me@example.org"], "connected": true, "revoked": false },
            { "name": "sara", "role": "user", "mailboxes": ["sara@example.net"], "connected": true, "revoked": false },
        ] })),
        ("DELETE", _) => ok(json!({ "ok": true })),
        _ => default_handler(r),
    });

    let v = json_out(&cloudmail(
        &m,
        &["user", "invite", "Sara", "--mailbox", "sara@example.net"],
        None,
    ));
    assert_eq!(v["data"]["invite"]["url"], "https://w.example/invite/inv_1");
    let created = requests(&m).into_iter().find(|r| r.path == "/api/users").unwrap();
    assert_eq!(
        created.body,
        json!({ "name": "sara", "mailboxes": ["sara@example.net"] })
    );
    assert!(
        v["breadcrumbs"]
            .to_string()
            .contains("mailbox add sara@example.net --user sara --route")
    );

    let v = json_out(&cloudmail(&m, &["user", "list"], None));
    assert_eq!(v["data"][1]["mailboxes"], json!(["sara@example.net"]));

    let o = cloudmail(&m, &["user", "revoke", "sara"], None);
    assert_eq!(json_out(&o)["error"]["code"], "confirmation_required");
    assert!(
        json_out(&cloudmail(&m, &["user", "revoke", "sara", "--purge", "--yes"], None))["ok"]
            .as_bool()
            .unwrap()
    );
    assert!(
        requests(&m)
            .iter()
            .any(|r| r.method == "DELETE" && r.path == "/api/users/sara?purge=1")
    );
}

#[test]
fn machines_are_added_listed_and_removed() {
    let m = mock(|r| match (r.method.as_str(), r.path.as_str()) {
        ("POST", "/api/machines") => ok(json!({
            "ok": true,
            "invite": { "code": "inv_2", "url": "https://w.example/invite/inv_2", "expires_at": 1_800_000_000_000i64 },
        })),
        ("GET", "/api/machines") => ok(json!({ "machines": [
            { "id": "k_1", "name": "desk", "created_at": 1_700_000_000_000i64, "current": false },
            { "id": "k_2", "name": "laptop", "created_at": 1_700_000_100_000i64, "current": true },
        ] })),
        ("DELETE", _) => ok(json!({ "ok": true })),
        _ => default_handler(r),
    });

    let v = json_out(&cloudmail(&m, &["machine", "add"], None));
    assert_eq!(v["data"]["invite"]["url"], "https://w.example/invite/inv_2");

    let v = json_out(&cloudmail(&m, &["machine", "list"], None));
    assert_eq!(v["data"][1]["current"], true);
    assert_eq!(v["summary"], "2 machines");
    let ids = String::from_utf8(cloudmail(&m, &["machine", "list", "--ids-only"], None).stdout).unwrap();
    assert_eq!(ids, "k_1\nk_2\n");

    let o = cloudmail(&m, &["machine", "remove", "k_1"], None);
    assert_eq!(json_out(&o)["error"]["code"], "confirmation_required");
    assert!(
        json_out(&cloudmail(&m, &["machine", "remove", "k_1", "--yes"], None))["ok"]
            .as_bool()
            .unwrap()
    );
    assert!(
        requests(&m)
            .iter()
            .any(|r| r.method == "DELETE" && r.path == "/api/machines/k_1")
    );
}

#[test]
fn setup_is_only_for_the_admin() {
    let m = mock(|r| match r.path.as_str() {
        "/api/me" => ok(json!({ "user": { "name": "sara", "role": "user" } })),
        _ => default_handler(r),
    });
    let v = json_out(&cloudmail(&m, &["setup", "sara@example.net", "--dry-run"], None));
    assert_eq!(v["error"]["code"], "usage", "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("connected to it as sara")
    );
    // Nothing else was asked of the worker, and cf never ran.
    assert!(requests(&m).iter().all(|r| r.path == "/api/me"));
}

#[test]
fn connect_trades_an_invite_for_a_token_in_the_keyring() {
    let m = mock(|r| match r.path.as_str() {
        "/api/connect" if r.body["code"] == "inv_good" => {
            ok(json!({ "ok": true, "token": "cm_secret", "user": { "name": "sara", "role": "user" } }))
        }
        "/api/connect" => (
            403,
            br#"{"error":"this invite is invalid, used or expired; ask for a new one"}"#.to_vec(),
            "application/json",
        ),
        _ => default_handler(r),
    });
    let home = temp_home("connect");
    let mut bus = support::Bus::start(&home.join("bus"));
    let keyring = support::keyring(&mut bus, &[]);
    let config = home.join("config");
    let run = |args: &[&str]| {
        cloudmail_env(
            &m,
            args,
            None,
            &[
                ("DBUS_SESSION_BUS_ADDRESS", Some(bus.address.as_str())),
                ("XDG_CONFIG_HOME", Some(config.to_str().unwrap())),
                ("CLOUDMAIL_API_URL", None),
                ("CLOUDMAIL_API_TOKEN", None),
            ],
        )
    };

    let o = run(&["connect", "https://example.org/not-an-invite"]);
    assert_eq!(json_out(&o)["error"]["code"], "usage");

    let used = format!("{}/invite/inv_used", m.url);
    let v = json_out(&run(&["connect", &used]));
    assert_eq!(v["error"]["code"], "unauthorized");
    assert!(v["error"]["hint"].as_str().unwrap().contains("new link"));
    assert_eq!(support::secret(&keyring, "api_token"), None);

    let good = format!("{}/invite/inv_good", m.url);
    let v = json_out(&run(&["connect", &good]));
    assert_eq!(v["data"]["user"]["name"], "sara", "{v}");
    assert_eq!(support::secret(&keyring, "api_token").as_deref(), Some("cm_secret"));
    let file = std::fs::read_to_string(config.join("cloudmail/config.toml")).unwrap();
    assert!(
        file.contains(&format!("api_url = \"{}\"", m.url)) && !file.contains("cm_secret"),
        "{file}"
    );

    // Already connected: only with --force.
    let v = json_out(&run(&["connect", &good]));
    assert_eq!(v["error"]["code"], "error");
    assert!(json_out(&run(&["connect", &good, "--force"]))["ok"].as_bool().unwrap());
}

#[test]
fn watch_streams_jsonl_from_newest_activity() {
    let m = mock(default_handler);
    let o = cloudmail(&m, &["watch", "--interval", "0", "--max-polls", "2"], None);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let lines: Vec<Value> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["event"], "thread");
    assert_eq!(lines[0]["thread"]["id"], "t_new");
    let paths: Vec<String> = requests(&m).into_iter().map(|r| r.path).collect();
    assert!(paths.iter().any(|p| p.contains("since=2000")));
    assert!(paths.iter().any(|p| p.contains("since=3000")));
}

#[test]
fn unread_is_filtered_by_the_worker_and_kept_in_the_next_page_hint() {
    // A full page of unread threads, as a worker that honours unread=1 returns it.
    let m = mock(|_: &Req| {
        let threads: Vec<Value> = (1..=2i64)
            .map(|i| thread_summary(&format!("t_{i}"), "inbox", 100 - i))
            .collect();
        ok(json!({ "threads": threads }))
    });
    let v = json_out(&cloudmail(
        &m,
        &["inbox", "--unread", "--limit", "2", "--since", "5"],
        None,
    ));
    let path = requests(&m)
        .into_iter()
        .map(|r| r.path)
        .find(|p| p.starts_with("/api/threads"))
        .unwrap();
    assert!(path.contains("unread=1") && path.contains("since=5"), "{path}");
    let more = v["breadcrumbs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["action"] == "more")
        .expect("a next-page hint");
    let cmd = more["command"].as_str().unwrap();
    assert!(
        cmd.contains("--before 98") && cmd.contains("--unread") && cmd.contains("--since 5"),
        "{cmd}"
    );
}

#[test]
fn watch_pages_back_through_a_burst_larger_than_one_page() {
    // 250 threads changed after `since`; the worker returns at most `limit` per request, newest first.
    let m = mock(|req: &Req| {
        let q = |k: &str| {
            req.path
                .split(['?', '&'])
                .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
                .and_then(|v| v.parse::<i64>().ok())
        };
        let (since, before, limit) = (
            q("since").unwrap_or(0),
            q("before").unwrap_or(i64::MAX),
            q("limit").unwrap_or(50),
        );
        let threads: Vec<Value> = (1..=250i64)
            .rev()
            .filter(|at| *at > since && *at < before)
            .take(limit as usize)
            .map(|at| thread_summary(&format!("t_{at}"), "inbox", at))
            .collect();
        ok(json!({ "threads": threads }))
    });
    let o = cloudmail(
        &m,
        &["watch", "--since", "0", "--interval", "0", "--max-polls", "1"],
        None,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let ids: Vec<String> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["thread"]["id"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(ids.len(), 250);
    assert_eq!(ids.first().map(String::as_str), Some("t_1"));
    assert_eq!(ids.last().map(String::as_str), Some("t_250"));
}

#[test]
fn attachment_save_uses_server_filename() {
    let m = mock(default_handler);
    let dir = temp_home("att");
    let out = format!("{}/", dir.display());
    let v = json_out(&cloudmail(&m, &["attachment", "save", "a_1", "-o", &out], None));
    let path = PathBuf::from(v["data"]["path"].as_str().unwrap());
    assert_eq!(path.file_name().unwrap(), "menu card.pdf");
    assert_eq!(std::fs::read(&path).unwrap(), b"%PDF");
}

#[test]
fn errors_exit_one_on_stderr_with_their_kind() {
    let m = mock(default_handler);
    let o = cloudmail(&m, &["thread", "read", "t_nope"], None);
    assert_fails!(o, "not_found");
    assert_eq!(json_out(&o)["error"]["message"], "no thread t_nope");

    let o = cloudmail_env(&m, &["inbox"], None, &[("CLOUDMAIL_API_TOKEN", Some("wrong"))]);
    assert_fails!(o, "auth");
    assert_eq!(json_out(&o)["error"]["code"], "unauthorized");

    let o = cloudmail_env(
        &m,
        &["status"],
        None,
        &[("CLOUDMAIL_API_URL", None), ("CLOUDMAIL_API_TOKEN", None)],
    );
    assert_fails!(o, "auth");
    assert_eq!(json_out(&o)["error"]["code"], "not_configured");

    // A preview works unconfigured, and says nothing can be sent yet.
    let o = cloudmail_env(
        &m,
        &["compose", "--to", "a@b.com", "--subject", "Hi", "-m", "x", "--dry-run"],
        None,
        &[("CLOUDMAIL_API_URL", None), ("CLOUDMAIL_API_TOKEN", None)],
    );
    assert_eq!(o.status.code(), Some(0));
    let v = json_out(&o);
    assert!(
        v["summary"].as_str().unwrap().ends_with(
            "nothing can be sent until cloudmail is connected (`cloudmail connect <invite link>` or `cloudmail setup`)"
        ),
        "{v}"
    );
    assert_eq!(v["meta"]["warnings"][0]["code"], "not_configured");

    let o = cloudmail(&m, &["inbox", "--nope"], None);
    assert_fails!(o, "usage");
    assert_eq!(json_out(&o)["error"]["code"], "usage");

    // For a person (--styled) the same failures are a line of text on stderr, and still exit 1, never 2 or 4.
    for args in [
        &["thread", "read", "t_nope", "--styled"][..],
        &["inbox", "--nope", "--styled"],
    ] {
        let o = cloudmail(&m, args, None);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        assert!(o.stdout.is_empty(), "{args:?}: {}", String::from_utf8_lossy(&o.stdout));
        assert!(String::from_utf8_lossy(&o.stderr).starts_with("error: "), "{args:?}");
    }
}

#[test]
fn self_documentation() {
    let m = mock(default_handler);
    let v = json_out(&cloudmail(&m, &["commands"], None));
    let cmds: Vec<&str> = v["data"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["command"].as_str().unwrap())
        .collect();
    for c in [
        "cloudmail inbox",
        "cloudmail thread read",
        "cloudmail screener approve",
        "cloudmail reply",
        "cloudmail watch",
        "cloudmail setup",
        "cloudmail mailbox add",
    ] {
        assert!(cmds.contains(&c), "missing {c}");
    }
    let o = cloudmail(&m, &["reply", "--help"], None);
    let help = String::from_utf8_lossy(&o.stdout).to_string();
    for part in [
        "\nUSAGE\n  cloudmail reply",
        "\nARGUMENTS\n",
        "\nFLAGS\n",
        "\nEXAMPLES\n  $ cloudmail reply",
        "\nLEARN MORE\n",
    ] {
        assert!(help.contains(part), "{part:?} in:\n{help}");
    }
    // The root help groups the commands under headings, on stdout, with or without a pipe.
    for args in [&["--help"][..], &["-h"], &["help", "--styled"]] {
        let o = cloudmail(&m, args, None);
        assert!(o.status.success());
        let help = String::from_utf8_lossy(&o.stdout).to_string();
        for part in [
            "\nCORE COMMANDS\n",
            "\nMAIL\n",
            "\nORGANIZE\n",
            "\nACCOUNT & SYSTEM\n",
            "\nHELP TOPICS\n  output",
            "\nFLAGS\n  --json",
            "\nEXAMPLES\n",
            "\nLEARN MORE\n",
        ] {
            assert!(help.contains(part), "{args:?}: {part:?} in:\n{help}");
        }
    }
    // A topic is a part of the guide, printed alone; a command's help is the one `--help` prints.
    let guide = json_out(&cloudmail(&m, &["agent-guide"], None))["data"]
        .as_str()
        .unwrap()
        .to_string();
    for topic in ["output", "exit-codes", "environment"] {
        let v = json_out(&cloudmail(&m, &["help", topic], None));
        let text = v["data"].as_str().unwrap();
        assert!(text.len() > 200 && guide.contains(text), "{topic}");
    }
    let v = json_out(&cloudmail(&m, &["help", "thread", "read"], None));
    assert!(
        v["data"].as_str().unwrap().contains("USAGE\n  cloudmail thread read"),
        "{v}"
    );
    assert_fails!(cloudmail(&m, &["help", "nonsense"], None), "usage");
    let v = json_out(&cloudmail(&m, &["agent-guide"], None));
    assert!(v["data"].as_str().unwrap().contains("# cloudmail for agents"));
    let v = json_out(&cloudmail(&m, &[], None));
    assert_eq!(v["data"]["configured"], true);
}

/// `cloudmail open` starts the desktop app in its place with the links it was given (what `cloudmail.desktop` runs)
/// or the link for the thread or draft whose ID it was given, refuses what is neither, and fails as any command does
/// when there is no app to start.
#[test]
fn open_starts_the_desktop_app_with_its_links() {
    let m = mock(default_handler);
    let dir = temp_home("open");
    let (app, said) = (dir.join("cloudmail-gtk"), dir.join("args"));
    std::fs::write(
        &app,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", said.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
    let link = "mailto:sam@example.com?subject=Lake%20photos";
    let o = cloudmail_env(
        &m,
        &["open", link],
        None,
        &[("CLOUDMAIL_APP", Some(app.to_str().unwrap()))],
    );
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(std::fs::read_to_string(&said).unwrap(), format!("{link}\n"));

    // A thread's or a draft's ID, the worker's or a linked account's, reaches the app as the link it reads the item
    // from; the IDs are those the sources lines carry (`<app> open <id>` is what a card under Ghost's answer runs).
    let config = dir.join("config");
    std::fs::create_dir_all(config.join("cloudmail")).unwrap();
    std::fs::write(
        config.join("cloudmail").join("config.toml"),
        "[accounts.hey]\n\n[accounts.gmail]\n",
    )
    .unwrap();
    let env = [
        ("CLOUDMAIL_APP", Some(app.to_str().unwrap())),
        ("XDG_CONFIG_HOME", Some(config.to_str().unwrap())),
    ];
    for (id, link) in [
        ("t_4f0c2a9be1d34c7a8b10", "cloudmail:thread/t_4f0c2a9be1d34c7a8b10"),
        ("hey:1234567:89012", "cloudmail:thread/hey%3A1234567%3A89012"),
        ("gmail:18c2f0a9b7d1e345", "cloudmail:thread/gmail%3A18c2f0a9b7d1e345"),
        ("d_4f0c2a9be1d34c7a8b10", "cloudmail:draft/d_4f0c2a9be1d34c7a8b10"),
        ("gmail:draft:r-84", "cloudmail:draft/gmail%3Adraft%3Ar-84"),
        ("cloudmail:screener", "cloudmail:screener"),
    ] {
        let o = cloudmail_env(&m, &["open", id], None, &env);
        assert_eq!(o.status.code(), Some(0), "{id}: {}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(std::fs::read_to_string(&said).unwrap(), format!("{link}\n"), "{id}");
    }
    // With no argument the app is started as it is.
    let o = cloudmail_env(&m, &["open"], None, &env);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(std::fs::read_to_string(&said).unwrap(), "\n");
    // What is none of Cloudmail's is a usage error, and the app is not started: an account that is not linked here,
    // a message's ID, a web link, a word.
    std::fs::remove_file(&said).unwrap();
    for other in [
        "icloud:t1",
        "m_4f0c2a9be1d34c7a8b10",
        "https://example.com/",
        "inbox",
        "cloudmail:inbox",
    ] {
        let o = cloudmail_env(&m, &["open", other], None, &env);
        assert_fails!(o, "usage");
        assert!(!said.exists(), "{other} started the app");
    }
    let o = cloudmail_env(&m, &["open", "t_4f0c2a9be1d34c7a8b10", "inbox"], None, &env);
    assert_fails!(o, "usage");
    assert!(!said.exists(), "one bad argument opens nothing");

    let o = cloudmail_env(
        &m,
        &["open", "--json"],
        None,
        &[("CLOUDMAIL_APP", Some(dir.join("missing").to_str().unwrap()))],
    );
    assert_fails!(o, "other");
    assert!(
        json_out(&o)["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("couldn't start "),
        "{}",
        json_out(&o)
    );
}

/// A default mail app chosen before the app was renamed (0.8) names its old `.desktop` file: any run of the CLI points
/// it at `cloudmail.desktop`, once, in both places a mimeapps.list may be, and leaves the rest of the file alone.
#[test]
fn a_mailto_default_follows_the_app_to_its_new_name() {
    let m = mock(default_handler);
    let home = temp_home("mimeapps");
    let (config, data) = (home.join("config"), home.join("data"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(data.join("applications")).unwrap();
    let before = "[Default Applications]\nx-scheme-handler/mailto=com.ferdousbhai.Cloudmail.desktop;\ntext/html=firefox.desktop\n";
    std::fs::write(config.join("mimeapps.list"), before).unwrap();
    std::fs::write(data.join("applications/mimeapps.list"), before).unwrap();
    let env = [
        ("XDG_CONFIG_HOME", Some(config.to_str().unwrap())),
        ("XDG_DATA_HOME", Some(data.to_str().unwrap())),
    ];
    let o = cloudmail_env(&m, &["status", "--json"], None, &env);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let after = "[Default Applications]\nx-scheme-handler/mailto=cloudmail.desktop;\ntext/html=firefox.desktop\n";
    assert_eq!(std::fs::read_to_string(config.join("mimeapps.list")).unwrap(), after);
    assert_eq!(
        std::fs::read_to_string(data.join("applications/mimeapps.list")).unwrap(),
        after
    );
}

/// The command line is GTK-free: it links nothing of GTK, and `--help` and `--version` need no display.
#[test]
fn the_command_line_needs_no_display_and_links_no_gtk() {
    let exe = env!("CARGO_BIN_EXE_cloudmail");
    let libraries = Command::new("ldd").arg(exe).output().expect("ldd runs");
    let libraries = String::from_utf8_lossy(&libraries.stdout);
    for gui in ["libgtk", "libgdk", "libwebkit", "libadwaita"] {
        assert!(!libraries.contains(gui), "cloudmail links {gui}:\n{libraries}");
    }
    for flag in ["--help", "--version"] {
        let o = Command::new(exe)
            .arg(flag)
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env("DBUS_SESSION_BUS_ADDRESS", NO_BUS)
            .env("HOME", temp_home("nodisplay"))
            .env("XDG_CONFIG_HOME", temp_home("nodisplay").join("config"))
            .env("XDG_DATA_HOME", temp_home("nodisplay").join("data"))
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0), "{flag}");
        assert!(String::from_utf8_lossy(&o.stdout).contains("cloudmail"), "{flag}");
    }
}

// ---------- linked HEY account, through tests/fake-hey ----------

/// A home whose config links HEY, served by the fake `hey` (which logs every call).
struct HeyHome {
    home: PathBuf,
    log: PathBuf,
}

fn hey_home(tag: &str) -> HeyHome {
    let home = temp_home(&format!("hey-{tag}"));
    let cfg = home.join("config").join("cloudmail");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), "poll_seconds = 60\n\n[accounts.hey]\n").unwrap();
    let log = home.join("hey.log");
    let _ = std::fs::remove_file(&log);
    HeyHome { home, log }
}

fn fake_hey() -> String {
    format!("{}/tests/fake-hey", env!("CARGO_MANIFEST_DIR"))
}

impl HeyHome {
    fn run(&self, m: &Mock, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cloudmail"));
        // Never the real session bus (keyring, icloud-session): a test that needs one gives its own.
        cmd.env("DBUS_SESSION_BUS_ADDRESS", NO_BUS);
        cmd.args(args)
            .env("XDG_CONFIG_HOME", self.home.join("config"))
            .env("XDG_DATA_HOME", self.home.join("data"))
            .env("HOME", &self.home)
            .env("CLOUDMAIL_API_URL", &m.url)
            .env("CLOUDMAIL_API_TOKEN", "test-token")
            .env("CLOUDMAIL_HEY_COMMAND", fake_hey())
            .env("FAKE_HEY_LOG", &self.log)
            .env_remove("FAKE_HEY_MODE")
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }

    /// Each `hey` invocation, arguments joined by spaces.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| l.replace('\t', " "))
            .collect()
    }
}

fn ids(v: &Value) -> Vec<String> {
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn hey_inbox_merges_by_time_and_hides_forwarded_copies() {
    let m = mock(default_handler);
    let h = hey_home("inbox");
    let o = h.run(&m, &["inbox"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json_out(&o);
    // HEY's copy of t_1 (same sender and subject, same time) is hidden; the bundle row is skipped.
    assert_eq!(ids(&v), ["hey:9001:7001", "t_1", "t_2"]);
    assert_eq!(v["meta"]["duplicates_hidden"], 1);
    let hey = &v["data"][0];
    assert_eq!(hey["account"], "hey");
    assert_eq!(hey["folder"], "inbox");
    assert_eq!(hey["unread"], true);
    assert_eq!(hey["from"]["name"], "Carol Chen");
    assert!(
        v["data"][1].get("account").is_none(),
        "worker threads keep their JSON shape"
    );
    assert!(
        h.calls().iter().any(|c| c.starts_with("box view imbox --limit 25")),
        "{:?}",
        h.calls()
    );

    let o = h.run(&m, &["inbox", "--styled"], &[]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("HEY"));
}

#[test]
fn inbox_without_accounts_is_unchanged() {
    let m = mock(default_handler);
    let o = cloudmail(&m, &["inbox"], None);
    let v = json_out(&o);
    assert_eq!(ids(&v), ["t_1", "t_2"]);
    assert!(v["meta"].get("warnings").is_none() && v["meta"].get("duplicates_hidden").is_none());
    let o = cloudmail(&m, &["threads", "list", "--folder", "feed"], None);
    assert_fails!(o, "usage");
    assert_eq!(
        json_out(&o)["error"]["hint"],
        "link one with `cloudmail account add hey`"
    );
}

#[test]
fn hey_boxes_are_extra_folders() {
    let m = mock(default_handler);
    let h = hey_home("boxes");
    let v = json_out(&h.run(&m, &["threads", "list", "--folder", "feed"], &[]));
    assert_eq!(ids(&v), ["hey:9004:7004"]);
    assert!(
        !requests(&m).iter().any(|r| r.path.contains("folder=feed")),
        "the worker has no Feed"
    );
    // Archive is the worker's archive plus HEY's Paper Trail.
    let v = json_out(&h.run(&m, &["archive"], &[]));
    assert!(ids(&v).contains(&"hey:9003:7003".to_string()), "{v}");
    assert_eq!(v["data"][0]["folder"], "paper_trail");
}

#[test]
fn hey_thread_read_attachments_and_reply() {
    let m = mock(default_handler);
    let h = hey_home("read");
    let v = json_out(&h.run(&m, &["thread", "read", "hey:9001:7001"], &[]));
    let t = &v["data"]["thread"];
    assert_eq!(
        t["subject"], "Quarterly numbers",
        "from hey reply --dry-run, since thread read has none"
    );
    assert_eq!(t["account"], "hey");
    let msgs = v["data"]["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["id"], "hey:9001/8001");
    assert_eq!(msgs[0]["from"]["name"], "Carol Chen");
    assert_eq!(msgs[0]["text"], "Here are the **numbers**.");
    assert_eq!(msgs[1]["outgoing"], true);
    assert_eq!(msgs[0]["attachments"][0]["id"], "hey:8001:1");
    assert_eq!(msgs[0]["attachments"][1]["inline"], true);
    // Reading changes nothing in HEY, and never sends.
    let calls = h.calls();
    assert!(calls.iter().any(|c| c == "thread read 9001"), "{calls:?}");
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("seen") || (c.starts_with("reply") && !c.contains("--dry-run"))),
        "{calls:?}"
    );

    let v = json_out(&h.run(&m, &["attachment", "list", "hey:9001:7001"], &[]));
    assert_eq!(v["data"].as_array().unwrap().len(), 1, "inline images aren't listed");
    let dir = h.home.join("dl");
    std::fs::create_dir_all(&dir).unwrap();
    let v = json_out(&h.run(
        &m,
        &["attachment", "save", "hey:8001:1", "-o", &format!("{}/", dir.display())],
        &[],
    ));
    assert_eq!(std::fs::read(dir.join("numbers.pdf")).unwrap(), b"%PDF-", "{v}");

    let v = json_out(&h.run(
        &m,
        &["reply", "hey:9001:7001", "--all", "-m", "On it", "--dry-run"],
        &[],
    ));
    let req = &v["data"]["request"];
    assert_eq!(req["to"], json!(["Carol Chen <carol@example.net>"]));
    assert_eq!(
        req["cc"],
        json!(["Ops <ops@example.net>"]),
        "your own HEY address is left out"
    );
    assert_eq!(req["from"], "me@hey.example");
    assert_eq!(req["reply_to_message_id"], "hey:9001/8001");

    let o = h.run(&m, &["reply", "hey:9001:7001", "-m", "On it"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let sent = h
        .calls()
        .into_iter()
        .find(|c| c.starts_with("reply 9001 --replace-recipients"))
        .expect("sent through hey reply");
    assert!(
        sent.contains("--to carol@example.net") && sent.contains("--message-html <div>On it<br><br>On "),
        "{sent}"
    );
    assert!(
        !requests(&m).iter().any(|r| r.path == "/api/send"),
        "a HEY reply never goes through the worker"
    );
}

#[test]
fn hey_moves_marks_and_composes() {
    let m = mock(default_handler);
    let h = hey_home("actions");
    for args in [
        &["thread", "archive", "hey:9001:7001"][..],
        &["thread", "unarchive", "hey:9003:7003"],
        &["thread", "markread", "hey:9001:7001"],
        &["thread", "unread", "hey:9001:7001"],
    ] {
        let o = h.run(&m, args, &[]);
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stdout));
    }
    let calls = h.calls();
    for want in [
        "move 7001 --to trailbox",
        "move 7003 --to imbox",
        "seen 7001",
        "unseen 7001",
    ] {
        assert!(calls.iter().any(|c| c == want), "missing `{want}` in {calls:?}");
    }
    // Mixed IDs go to their own providers.
    let o = h.run(&m, &["thread", "archive", "t_1", "hey:9004:7004"], &[]);
    assert!(o.status.success());
    assert!(requests(&m).iter().any(|r| r.path == "/api/threads/t_1/move"));
    // A search hit outside any box has no box item to move.
    let o = h.run(&m, &["thread", "archive", "hey:9010"], &[]);
    assert_fails!(o, "usage");
    // Deleting a HEY thread moves it to HEY's Trash; no --yes, since it can be restored there.
    let o = h.run(&m, &["thread", "delete", "hey:9001:7001"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(json_out(&o)["summary"].as_str().unwrap().contains("moved to the Trash"));
    assert!(h.calls().iter().any(|c| c == "trash 7001"), "{:?}", h.calls());
    assert!(
        !requests(&m).iter().any(|r| r.method == "DELETE"),
        "nothing of the worker's is deleted"
    );

    let o = h.run(
        &m,
        &[
            "compose",
            "--from",
            "me@hey.example",
            "--to",
            "Al <a@b.com>, c@d.com",
            "--subject",
            "Hi",
            "-m",
            "Hello",
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(
        h.calls()
            .iter()
            .any(|c| c
                == "compose --to a@b.com,c@d.com --subject Hi --from me@hey.example --message-html <div>Hello</div>"),
        "{:?}",
        h.calls()
    );
    assert!(!requests(&m).iter().any(|r| r.path == "/api/send"));
    let o = h.run(
        &m,
        &["compose", "--to", "a@b.com", "--subject", "Hi", "-m", "Hello"],
        &[],
    );
    assert!(o.status.success());
    assert!(
        requests(&m).iter().any(|r| r.path == "/api/send"),
        "no --from: your worker sends, as before"
    );
}

#[test]
fn hey_screener_merges_and_decides_by_address_or_id() {
    let m = mock(default_handler);
    let h = hey_home("screener");
    let v = json_out(&h.run(&m, &["screener"], &[]));
    let emails: Vec<&str> = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["email"].as_str().unwrap())
        .collect();
    assert_eq!(
        emails,
        ["new@y.com", "dana@example.org"],
        "HEY's copy of a sender waiting in both shows once"
    );
    assert_eq!(v["data"][1]["id"], "hey:5001");
    assert!(v["data"][0].get("id").is_none());

    let o = h.run(&m, &["screener", "approve", "hey:5001"], &[]);
    assert!(o.status.success());
    assert!(h.calls().iter().any(|c| c == "screener approve 5001"));
    assert!(
        !requests(&m).iter().any(|r| r.path.starts_with("/api/senders/")),
        "a HEY-only decision leaves the worker alone"
    );

    // An address is decided everywhere it waits.
    let o = h.run(&m, &["screener", "block", "new@y.com"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(
        requests(&m)
            .iter()
            .any(|r| r.path == "/api/senders/new%40y.com" && r.body["status"] == "blocked")
    );
    assert!(h.calls().iter().any(|c| c == "screener deny 5002"), "{:?}", h.calls());

    let v = json_out(&h.run(&m, &["threads", "list", "--folder", "screener"], &[]));
    assert!(ids(&v).contains(&"hey:9005".to_string()), "{v}");
}

#[test]
fn hey_search_spans_accounts() {
    let m = mock(default_handler);
    let h = hey_home("search");
    let v = json_out(&h.run(&m, &["search", "numbers"], &[]));
    assert_eq!(ids(&v), ["hey:9001:7001", "hey:9010", "t_1", "t_2"]);
    assert!(h.calls().iter().any(|c| c == "search numbers"));
}

#[test]
fn a_failing_hey_never_breaks_your_own_mail() {
    let m = mock(default_handler);
    let h = hey_home("isolation");
    for (mode, code) in [
        ("logged_out", "account_unauthorized"),
        ("crash", "account_unavailable"),
        ("garbage", "account_unavailable"),
    ] {
        let o = h.run(&m, &["inbox"], &[("FAKE_HEY_MODE", mode)]);
        assert!(o.status.success(), "{mode}: {}", String::from_utf8_lossy(&o.stdout));
        let v = json_out(&o);
        assert_eq!(ids(&v), ["t_1", "t_2"], "{mode}");
        assert_eq!(v["meta"]["warnings"][0]["account"], "hey", "{mode}");
        assert_eq!(v["meta"]["warnings"][0]["code"], code, "{mode}");
        let v = json_out(&h.run(&m, &["screener"], &[("FAKE_HEY_MODE", mode)]));
        assert_eq!(v["data"][0]["email"], "new@y.com", "{mode}");
    }
    let o = h.run(
        &m,
        &["inbox", "--styled"],
        &[("CLOUDMAIL_HEY_COMMAND", "/nonexistent/hey")],
    );
    assert!(o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("the hey CLI isn't installed"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(String::from_utf8_lossy(&o.stdout).contains("t_1"));

    // Asking HEY itself for something does fail, with HEY's reason and exit code.
    let o = h.run(
        &m,
        &["thread", "read", "hey:9001:7001"],
        &[("FAKE_HEY_MODE", "logged_out")],
    );
    assert_fails!(o, "auth");
    let v = json_out(&o);
    assert_eq!(v["error"]["code"], "account_unauthorized");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cloudmail account login hey")
    );
    let o = h.run(&m, &["thread", "read", "hey:1234"], &[]);
    assert_fails!(o, "not_found");
}

#[test]
fn init_reports_then_links_what_it_is_asked_to() {
    let m = mock(default_handler);
    let h = hey_home("init");
    let cfg = h.home.join("config/cloudmail/config.toml");
    std::fs::write(&cfg, "poll_seconds = 30\n").unwrap();

    // Piped with no flags: nothing changes, it says what's there and what's next.
    let v = json_out(&h.run(&m, &["init"], &[]));
    assert_eq!(v["ok"], true);
    assert_eq!(v["data"]["steps"], json!([]));
    let hey = v["data"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["provider"] == "hey")
        .unwrap()
        .clone();
    assert_eq!(
        (hey["ready"].clone(), hey["signed_in"].clone(), hey["linked"].clone()),
        (json!(true), json!(true), json!(false))
    );
    let icloud = v["data"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["provider"] == "icloud")
        .unwrap()
        .clone();
    assert_eq!(icloud["ready"], false, "no icloud-session on the test bus");
    assert!(icloud["hint"].as_str().unwrap().contains("icloud-for-omarchy"));
    let link = v["breadcrumbs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["action"] == "link")
        .unwrap()
        .clone();
    assert!(link["command"].as_str().unwrap().contains("hey"), "{link}");
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("accounts"));

    // `--link all` skips what isn't ready here; a named one that isn't ready says why.
    let v = json_out(&h.run(
        &m,
        &["init", "--link", "all", "--json"],
        &[("CLOUDMAIL_GWS_COMMAND", "/nonexistent/gws")],
    ));
    let steps = v["data"]["steps"].as_array().unwrap();
    assert!(
        steps.iter().any(|s| s["step"] == "link hey" && s["ok"] == true),
        "{steps:?}"
    );
    assert!(!steps.iter().any(|s| s["step"] == "link icloud"), "{steps:?}");
    assert!(std::fs::read_to_string(&cfg).unwrap().contains("[accounts.hey]"));
    assert!(v["summary"].as_str().unwrap().contains("HEY"), "{}", v["summary"]);

    let v = json_out(&h.run(&m, &["init", "--link", "hey,icloud"], &[]));
    let steps = v["data"]["steps"].as_array().unwrap();
    assert!(
        !steps.iter().any(|s| s["step"] == "link hey"),
        "already linked: {steps:?}"
    );
    let icloud = steps.iter().find(|s| s["step"] == "link icloud").unwrap();
    assert_eq!(icloud["ok"], false);
    assert_eq!(icloud["error"]["code"], "not_installed");
    assert!(
        v["summary"].as_str().unwrap().contains("1 step failed"),
        "{}",
        v["summary"]
    );
}

#[test]
fn account_add_list_remove() {
    let m = mock(default_handler);
    let h = hey_home("accounts");
    let cfg = h.home.join("config/cloudmail/config.toml");
    std::fs::write(&cfg, "poll_seconds = 30\n").unwrap();

    let o = h.run(&m, &["account", "add", "hey"], &[("FAKE_HEY_MODE", "logged_out")]);
    assert_fails!(o, "auth", "no terminal: no browser login, just the hint");
    let v = json_out(&o);
    assert_eq!(v["error"]["code"], "not_logged_in");
    assert!(v["error"]["hint"].as_str().unwrap().contains("auth login"));
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("accounts"));

    let o = h.run(
        &m,
        &["account", "add", "hey"],
        &[("CLOUDMAIL_HEY_COMMAND", "/nonexistent/hey")],
    );
    assert_fails!(o, "other");
    assert_eq!(json_out(&o)["error"]["code"], "not_installed");

    // hey's error envelope on stderr comes through whole, not as its last line ("}").
    let o = h.run(&m, &["account", "add", "hey"], &[("FAKE_HEY_MODE", "keyring")]);
    assert!(!o.status.success());
    let message = json_out(&o)["error"]["message"].as_str().unwrap().to_string();
    assert!(message.contains("read credentials from system keyring"), "{message}");
    assert!(message.contains("HEY_NO_KEYRING"), "{message}");

    let o = h.run(&m, &["account", "add", "hey"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let v = json_out(&o);
    assert_eq!(v["data"]["addresses"], json!(["me@hey.example"]));
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        text.contains("poll_seconds = 30") && text.contains("[accounts.hey]"),
        "{text}"
    );
    assert!(!h.calls().iter().any(|c| c.starts_with("auth login")));

    let v = json_out(&h.run(&m, &["account", "list"], &[]));
    assert_eq!(v["data"]["accounts"][0]["name"], "hey");
    assert_eq!(v["data"]["accounts"][0]["ok"], true);
    let v = json_out(&h.run(&m, &["status"], &[]));
    assert_eq!(v["data"]["accounts"][0]["label"], "HEY");

    // `config set` rewrites the file and must keep the account.
    assert!(
        h.run(&m, &["config", "set", "poll-seconds", "45"], &[])
            .status
            .success()
    );
    assert!(std::fs::read_to_string(&cfg).unwrap().contains("[accounts.hey]"));

    assert!(h.run(&m, &["account", "remove", "hey"], &[]).status.success());
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("accounts"));
    assert_fails!(h.run(&m, &["account", "remove", "hey"], &[]), "not_found");
}

// ---------- linked Gmail account, through tests/fake-gws ----------

/// A home whose config links Gmail, served by the fake `gws` (which logs every call).
struct GmailHome {
    home: PathBuf,
    log: PathBuf,
}

fn gmail_home(tag: &str, config: &str, signed_in: bool) -> GmailHome {
    let home = temp_home(&format!("gmail-{tag}"));
    let cfg = home.join("config").join("cloudmail");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), config).unwrap();
    let gws = cfg.join("gws").join("gmail");
    if signed_in {
        std::fs::create_dir_all(&gws).unwrap();
        std::fs::write(gws.join("credentials.enc"), "fake").unwrap();
    } else {
        let _ = std::fs::remove_dir_all(&gws);
    }
    let log = home.join("gws.log");
    for f in [log.clone(), home.join("gws.log.env"), home.join("gws.log.sent")] {
        let _ = std::fs::remove_file(f);
    }
    GmailHome { home, log }
}

fn fake_gws() -> String {
    format!("{}/tests/fake-gws", env!("CARGO_MANIFEST_DIR"))
}

impl GmailHome {
    fn run(&self, m: &Mock, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cloudmail"));
        // Never the real session bus (keyring, icloud-session): a test that needs one gives its own.
        cmd.env("DBUS_SESSION_BUS_ADDRESS", NO_BUS);
        cmd.args(args)
            .env("XDG_CONFIG_HOME", self.home.join("config"))
            .env("XDG_DATA_HOME", self.home.join("data"))
            .env("HOME", &self.home)
            .env("CLOUDMAIL_API_URL", &m.url)
            .env("CLOUDMAIL_API_TOKEN", "test-token")
            .env("CLOUDMAIL_GWS_COMMAND", fake_gws())
            .env("CLOUDMAIL_HEY_COMMAND", fake_hey())
            .env("CLOUDMAIL_BROWSER", fake_gws())
            .env("FAKE_GWS_LOG", &self.log)
            .env("FAKE_HEY_LOG", self.home.join("hey.log"))
            // A gws of your own must never stand in for cloudmail's.
            .env("GOOGLE_WORKSPACE_CLI_TOKEN", "a-token-from-your-own-shell")
            .env_remove("FAKE_GWS_MODE")
            .env_remove("FAKE_GWS_SCOPE")
            .env_remove("FAKE_HEY_MODE")
            .env_remove("CLOUDMAIL_GOOGLE_CLIENT_ID")
            .env_remove("CLOUDMAIL_GOOGLE_CLIENT_SECRET")
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }

    /// Each `gws` invocation, arguments joined by spaces.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| l.replace('\t', " "))
            .collect()
    }

    /// The environment each `gws` invocation ran with, as fake-gws recorded it.
    fn envs(&self) -> Vec<String> {
        std::fs::read_to_string(self.home.join("gws.log.env"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Every message sent through `gws gmail users messages send`, decoded.
    fn sent(&self) -> String {
        std::fs::read_to_string(self.home.join("gws.log.sent")).unwrap_or_default()
    }

    fn gws_dir(&self) -> PathBuf {
        self.home.join("config/cloudmail/gws/gmail")
    }
}

const GMAIL: &str = "poll_seconds = 60\n\n[accounts.gmail]\n";

/// The default worker, plus a readable t_2 whose message isn't the one Gmail has.
fn gmail_handler(req: &Req) -> (u16, Vec<u8>, &'static str) {
    if req.method == "GET" && req.path == "/api/threads/t_2" {
        let mut d = detail();
        d["thread"] = thread_summary("t_2", "inbox", 900);
        d["messages"][0]["id"] = json!("m_2");
        d["messages"][0]["message_id"] = json!("<t2@x>");
        return ok(d);
    }
    default_handler(req)
}

#[test]
fn gmail_inbox_merges_by_time_and_hides_exact_copies() {
    let m = mock(gmail_handler);
    let h = gmail_home("inbox", GMAIL, true);
    let o = h.run(&m, &["inbox"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json_out(&o);
    // t-a2 carries t_1's Message-ID (hidden although far apart in time); t-a3 has t_2's sender,
    // subject and time but another Message-ID, so it stays.
    assert_eq!(ids(&v), ["gmail:t-a1", "t_1", "gmail:t-a3", "t_2"]);
    assert_eq!(v["meta"]["duplicates_hidden"], 1);
    let g = &v["data"][0];
    assert_eq!(g["account"], "gmail");
    assert_eq!(g["folder"], "inbox");
    assert_eq!(g["unread"], true);
    assert_eq!(g["has_attachments"], true);
    assert_eq!(g["message_count"], 2);
    assert_eq!(
        g["from"]["name"], "Ana Alvarez",
        "the latest mail you received, not your reply"
    );
    assert_eq!(g["subject"], "Trip itinerary");
    assert_eq!(g["to_address"], "me@gmail.example");
    let calls = h.calls();
    assert!(
        calls.iter().any(|c| c.starts_with("gmail users threads list --params")
            && c.contains(r#""labelIds":["INBOX"]"#)
            && c.contains(r#""maxResults":25"#)),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c.contains("threads get") && c.contains(r#""format":"metadata""#) && c.contains("Message-ID")),
        "{calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| c.contains("modify") || c.contains("messages send")),
        "listing changes nothing"
    );
    // Every run is confined to cloudmail's own gws directory and sign-in.
    let dir = h.gws_dir().display().to_string();
    for e in h.envs() {
        assert!(
            e.contains(&format!("config_dir={dir} "))
                && e.contains("keyring=file")
                && e.contains("token=unset")
                && e.contains(&format!("adc={dir}/"))
                && e.ends_with(&format!("cwd={dir}")),
            "{e}"
        );
    }

    // Without the worker's message to compare, the sender + subject + time match decides.
    let v = json_out(&h.run(&mock(default_handler), &["inbox"], &[]));
    assert_eq!(ids(&v), ["gmail:t-a1", "t_1", "t_2"]);

    let o = h.run(&m, &["inbox", "--styled"], &[]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("Gmail"));
}

#[test]
fn linked_accounts_work_without_a_worker() {
    let m = mock(gmail_handler);
    let h = gmail_home("no-worker", GMAIL, true);
    let no_worker = [("CLOUDMAIL_API_URL", ""), ("CLOUDMAIL_API_TOKEN", "")];
    let run = |args: &[&str]| h.run(&m, args, &no_worker);

    // Gmail's mail, unscreened: everything in its Inbox shows, and no worker is asked anything.
    let o = run(&["inbox"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let v = json_out(&o);
    assert!(
        !ids(&v).is_empty() && ids(&v).iter().all(|id| id.starts_with("gmail:")),
        "{v}"
    );

    let v = json_out(&run(&["status"]));
    assert_eq!(
        (v["data"]["healthy"].as_bool(), &v["data"]["api_url"]),
        (Some(true), &Value::Null),
        "{v}"
    );
    assert_eq!(v["data"]["accounts"][0]["name"], "gmail");

    // New mail goes out through Gmail.
    let o = run(&["compose", "--to", "bob@example.net", "--subject", "Hi", "-m", "Hello"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(h.sent().contains("bob@example.net"));

    // The Screener lives in Gmail: a no is a filter there, which keeps their mail out of the Inbox.
    let v = json_out(&run(&["screener", "block", "spam@bad.example"]));
    assert_eq!(v["ok"], true, "{v}");
    let filters = std::fs::read_to_string(h.gws_dir().join("fake-filters.json")).unwrap();
    assert!(
        filters.contains("spam@bad.example") && filters.contains(r#""removeLabelIds": ["INBOX"]"#),
        "{filters}"
    );

    // What only a worker has says so.
    let v = json_out(&run(&["mailbox", "list"]));
    assert_eq!(v["error"]["code"], "not_configured", "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("needs a Cloudmail worker")
    );
    assert!(requests(&m).is_empty(), "{:?}", requests(&m));
}

#[test]
fn gmail_listings_fetch_only_changed_threads_across_runs() {
    let m = mock(gmail_handler);
    let h = gmail_home("cache", GMAIL, true);
    let gets = |h: &GmailHome| h.calls().iter().filter(|c| c.contains("threads get")).count();
    let first = json_out(&h.run(&m, &["inbox"], &[]));
    assert!(gets(&h) > 0);
    let file = h.gws_dir().join("threads.json");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

    std::fs::remove_file(&h.log).unwrap();
    let again = json_out(&h.run(&m, &["inbox"], &[]));
    assert_eq!(
        gets(&h),
        0,
        "unchanged historyIds come from the last run: {:?}",
        h.calls()
    );
    assert_eq!(ids(&again), ids(&first));

    // A garbled cache is just a cold one.
    std::fs::write(&file, "not json").unwrap();
    std::fs::remove_file(&h.log).unwrap();
    assert_eq!(ids(&json_out(&h.run(&m, &["inbox"], &[]))), ids(&first));
    assert!(gets(&h) > 0);
}

#[test]
fn gmail_screener_hides_copies_like_the_inbox() {
    // Joe is undecided; t-a2 is a copy of the worker's t_1 (same Message-ID), t-a3 isn't.
    fn handler(req: &Req) -> (u16, Vec<u8>, &'static str) {
        if req.method == "GET" && req.path == "/api/senders?status=approved" {
            let all: Vec<Value> = APPROVED_SENDERS
                .iter()
                .filter(|e| **e != "joe@x.com")
                .map(|e| json!({ "email": e, "name": "", "status": "approved", "decided_at": 1 }))
                .collect();
            return ok(json!({ "senders": all }));
        }
        gmail_handler(req)
    }
    let m = mock(handler);
    let h = gmail_home("screener-copies", GMAIL, true);
    let v = json_out(&h.run(&m, &["threads", "list", "--folder", "screener"], &[]));
    let waiting: Vec<String> = ids(&v).into_iter().filter(|i| i.starts_with("gmail:")).collect();
    assert_eq!(waiting, ["gmail:t-a3"], "{v}");
    let v = json_out(&h.run(&m, &["screener"], &[]));
    let joe = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["email"] == "joe@x.com")
        .expect("Joe waits");
    assert_eq!(joe["thread_count"], 1, "the copy isn't counted: {v}");
}

#[test]
fn gmail_screener_decisions_live_in_its_filters() {
    let m = mock(gmail_handler);
    let h = gmail_home("screen-filters", GMAIL, true);
    // A filter of your own, which Cloudmail leaves alone.
    std::fs::write(
        h.gws_dir().join("fake-filters.json"),
        r#"[{"id": "yours", "criteria": {"from": "boss@work.example"}, "action": {"addLabelIds": ["STARRED"]}}]"#,
    )
    .unwrap();
    let filters = || -> Vec<Value> {
        serde_json::from_str(&std::fs::read_to_string(h.gws_dir().join("fake-filters.json")).unwrap()).unwrap()
    };
    let labels = || -> Vec<Value> {
        serde_json::from_str(&std::fs::read_to_string(h.gws_dir().join("fake-labels.json")).unwrap()).unwrap()
    };
    let label = |name: &str| -> String {
        labels()
            .iter()
            .find(|l| l["name"] == name)
            .map(|l| l["id"].as_str().unwrap().to_string())
            .expect(name)
    };
    let list = |name: &str| -> Vec<String> {
        let id = label(name);
        filters()
            .iter()
            .filter(|f| {
                f["action"]["addLabelIds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|l| l == &json!(id))
            })
            .flat_map(|f| {
                f["criteria"]["from"]
                    .as_str()
                    .unwrap()
                    .split(" OR ")
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .collect()
    };

    // The first listing starts the lists: your address and the worker's decisions, screened in.
    assert_eq!(h.run(&m, &["inbox"], &[]).status.code(), Some(0));
    assert!(list("Cloudmail/Screened in").contains(&"me@gmail.example".to_string()));
    let hidden = labels().into_iter().find(|l| l["name"] == "Cloudmail/Blocked");
    assert!(hidden.is_none(), "no blocked list until someone is blocked");

    let v = json_out(&h.run(&m, &["screener", "block", "joe@x.com"], &[]));
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(list("Cloudmail/Blocked"), ["joe@x.com"]);
    let blocked = filters()
        .into_iter()
        .find(|f| f["criteria"]["from"] == "joe@x.com")
        .unwrap();
    assert_eq!(
        blocked["action"]["removeLabelIds"],
        json!(["INBOX"]),
        "their mail skips the Inbox"
    );
    let l = labels().into_iter().find(|l| l["name"] == "Cloudmail/Blocked").unwrap();
    assert_eq!(
        (l["labelListVisibility"].as_str(), l["messageListVisibility"].as_str()),
        (Some("labelHide"), Some("hide"))
    );
    assert!(!list("Cloudmail/Screened in").contains(&"joe@x.com".to_string()));
    let v = json_out(&h.run(&m, &["inbox"], &[]));
    assert!(!ids(&v).contains(&"gmail:t-a3".to_string()), "Joe's mail is out: {v}");

    h.run(&m, &["screener", "approve", "joe@x.com"], &[]);
    assert!(list("Cloudmail/Blocked").is_empty());
    assert!(list("Cloudmail/Screened in").contains(&"joe@x.com".to_string()));
    assert!(
        filters().iter().any(|f| f["id"] == "yours"),
        "your own filter is untouched"
    );

    // Several at once: one change to the filters, not one per sender.
    let creates = || {
        h.calls()
            .iter()
            .filter(|c| c.contains("settings filters create"))
            .count()
    };
    let before = creates();
    let v = json_out(&h.run(&m, &["screener", "block", "a@spam.example", "b@spam.example"], &[]));
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(creates() - before, 1, "{:?}", h.calls());
    assert!(list("Cloudmail/Blocked").contains(&"b@spam.example".to_string()));
}

#[test]
fn senders_lists_every_decision_and_where_it_is_kept() {
    let m = mock(gmail_handler);
    let h = gmail_home("senders", GMAIL, true);
    h.run(&m, &["inbox"], &[]);
    // Blocked in Gmail; this mock worker keeps saying Joe is approved, so the two disagree.
    h.run(&m, &["screener", "block", "joe@x.com"], &[]);
    let emails = |v: &Value| -> Vec<String> {
        v["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["email"].as_str().unwrap().to_string())
            .collect()
    };
    let find = |v: &Value, email: &str| {
        v["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["email"] == email)
            .cloned()
    };

    let v = json_out(&h.run(&m, &["senders"], &[]));
    let joe = find(&v, "joe@x.com").expect("Joe is listed");
    assert_eq!(joe["status"], "blocked", "a block anywhere wins: {joe}");
    assert_eq!(joe["in"], json!({ "worker": "approved", "gmail": "blocked" }));
    assert_eq!(joe["disagrees"], true);
    let ana = find(&v, "ana@example.net").unwrap();
    assert_eq!(
        (ana["status"].as_str(), ana["disagrees"].as_bool()),
        (Some("approved"), Some(false)),
        "{ana}"
    );
    assert_eq!(v["data"][0]["email"], "joe@x.com", "blocked first");
    assert!(v["summary"].as_str().unwrap().contains("1 disagree"), "{v}");
    assert!(v["breadcrumbs"].to_string().contains("screener approve|block"));

    let v = json_out(&h.run(&m, &["senders", "--disagreeing"], &[]));
    assert_eq!(emails(&v), ["joe@x.com"]);
    let v = json_out(&h.run(&m, &["senders", "--account", "worker", "--search", "JOE"], &[]));
    assert_eq!(v["data"][0]["status"], "approved", "as the worker has it: {v}");
    let v = json_out(&h.run(&m, &["senders", "--status", "approved", "--search", "example.net"], &[]));
    assert!(emails(&v).contains(&"ana@example.net".to_string()) && !emails(&v).contains(&"joe@x.com".to_string()));
    let v = json_out(&h.run(&m, &["senders", "--account", "hey"], &[]));
    assert_eq!(v["error"]["code"], "usage");

    // Without a worker: just what the account keeps.
    let v = json_out(&h.run(
        &m,
        &["senders"],
        &[("CLOUDMAIL_API_URL", ""), ("CLOUDMAIL_API_TOKEN", "")],
    ));
    assert_eq!(
        find(&v, "joe@x.com").unwrap()["in"],
        json!({ "gmail": "blocked" }),
        "{v}"
    );
}

#[test]
fn gmail_signed_in_before_filters_says_to_sign_in_again() {
    let m = mock(gmail_handler);
    let h = gmail_home("old-scope", GMAIL, true);
    let v = json_out(&h.run(&m, &["inbox"], &[("FAKE_GWS_SCOPE", "modify")]));
    assert!(ids(&v).iter().all(|i| !i.starts_with("gmail:")), "{v}");
    let w = &v["meta"]["warnings"][0];
    assert_eq!(
        (w["account"].as_str(), w["code"].as_str()),
        (Some("gmail"), Some("account_unauthorized")),
        "{v}"
    );
    assert!(
        w["message"].as_str().unwrap().contains("cloudmail account login gmail"),
        "{v}"
    );
}

#[test]
fn gmail_folders_map_to_labels() {
    let m = mock(default_handler);
    let h = gmail_home("folders", GMAIL, true);
    let v = json_out(&h.run(&m, &["archive"], &[]));
    assert!(ids(&v).contains(&"gmail:t-a4".to_string()), "{v}");
    assert!(
        !ids(&v).contains(&"gmail:t-a1".to_string()),
        "a thread still in the Inbox isn't archived: {v}"
    );
    assert_eq!(v["data"][0]["folder"], "archive");
    let v = json_out(&h.run(&m, &["sent"], &[]));
    assert!(ids(&v).contains(&"gmail:t-a5".to_string()), "{v}");
    assert!(h.calls().iter().any(|c| c.contains(r#""labelIds":["SENT"]"#)));
    let v = json_out(&h.run(&m, &["threads", "list", "--folder", "screener"], &[]));
    assert!(
        !ids(&v).iter().any(|i| i.starts_with("gmail:")),
        "every sender is approved here, so nothing waits: {v}"
    );
    let o = h.run(&m, &["threads", "list", "--folder", "feed"], &[]);
    assert_fails!(o, "usage", "HEY's boxes need HEY");
}

#[test]
fn gmail_thread_read_attachments_raw_and_reply() {
    let m = mock(default_handler);
    let h = gmail_home("read", GMAIL, true);
    let v = json_out(&h.run(&m, &["thread", "read", "gmail:t-a1"], &[]));
    let t = &v["data"]["thread"];
    assert_eq!(t["subject"], "Trip itinerary");
    assert_eq!(t["account"], "gmail");
    let msgs = v["data"]["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["id"], "gmail:t-a1/m-a1-1");
    assert_eq!(msgs[0]["from"]["email"], "ana@example.net");
    assert_eq!(msgs[0]["cc"][0]["name"], "Ops, Travel");
    assert_eq!(msgs[0]["message_id"], "<trip-1@example.net>");
    assert!(
        msgs[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Here is the plan for Friday."),
        "{}",
        msgs[0]["text"]
    );
    let v = json_out(&h.run(&m, &["thread", "read", "gmail:t-a1", "--html"], &[]));
    assert!(
        v["data"]["messages"][0]["html"]
            .as_str()
            .unwrap()
            .contains("<b>Friday</b>"),
        "{v}"
    );
    assert_eq!(msgs[0]["attachments"][0]["id"], "gmail:m-a1-1:1");
    assert_eq!(msgs[0]["attachments"][0]["filename"], "itinerary.pdf");
    assert_eq!(msgs[0]["attachments"][1]["inline"], true);
    assert_eq!(msgs[1]["outgoing"], true);
    assert!(
        h.calls()
            .iter()
            .any(|c| c.contains("threads get") && c.contains(r#""format":"full""#))
    );
    assert!(
        !h.calls().iter().any(|c| c.contains("modify")),
        "reading doesn't mark read unless asked"
    );
    let v = json_out(&h.run(&m, &["thread", "read", "gmail:t-a1", "--mark-read"], &[]));
    assert_eq!(v["data"]["thread"]["unread"], false);
    assert!(
        h.calls()
            .iter()
            .any(|c| c.contains("threads modify") && c.contains(r#""removeLabelIds":["UNREAD"]"#))
    );

    let v = json_out(&h.run(&m, &["attachment", "list", "gmail:t-a1"], &[]));
    assert_eq!(v["data"].as_array().unwrap().len(), 1, "inline images aren't listed");
    let dir = h.home.join("dl");
    std::fs::create_dir_all(&dir).unwrap();
    let o = h.run(
        &m,
        &[
            "attachment",
            "save",
            "gmail:m-a1-1:1",
            "-o",
            &format!("{}/", dir.display()),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert_eq!(std::fs::read(dir.join("itinerary.pdf")).unwrap(), b"%PDF-");
    assert!(
        h.calls()
            .iter()
            .any(|c| c.contains("messages attachments get") && c.contains(r#""messageId":"m-a1-1""#))
    );
    let o = h.run(
        &m,
        &["raw", "gmail:t-a1/m-a1-1", "-o", &format!("{}/", dir.display())],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(
        std::fs::read_to_string(dir.join("gmail_t-a1_m-a1-1.eml"))
            .unwrap()
            .contains("Subject: Trip itinerary")
    );

    let v = json_out(&h.run(
        &m,
        &["reply", "gmail:t-a1", "--all", "-m", "See you there", "--dry-run"],
        &[],
    ));
    let req = &v["data"]["request"];
    assert_eq!(req["to"], json!(["Ana Alvarez <ana@example.net>"]));
    assert_eq!(
        req["cc"],
        json!(["Ops, Travel <travel@example.net>"]),
        "your own Gmail address is left out"
    );
    assert_eq!(req["from"], "me@gmail.example");
    assert_eq!(req["reply_to_message_id"], "gmail:t-a1/m-a1-1");

    let o = h.run(&m, &["reply", "gmail:t-a1", "-m", "See you there"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert_eq!(json_out(&o)["data"]["thread_id"], "gmail:t-a1");
    let sent = h.sent();
    for want in [
        "From: Sam Sample <me@gmail.example>\r\n",
        "To: Ana Alvarez <ana@example.net>\r\n",
        "Subject: Re: Trip itinerary\r\n",
        "In-Reply-To: <trip-1@example.net>\r\n",
        "References: <trip-0@example.net> <trip-1@example.net>\r\n",
    ] {
        assert!(sent.contains(want), "missing {want:?} in\n{sent}");
    }
    assert!(
        h.calls()
            .iter()
            .any(|c| c.contains("messages send") && c.contains(r#""threadId":"t-a1""#)),
        "{:?}",
        h.calls()
    );
    assert!(
        !requests(&m).iter().any(|r| r.path == "/api/send"),
        "a Gmail reply never goes through the worker"
    );
}

#[test]
fn gmail_moves_marks_and_composes() {
    let m = mock(default_handler);
    let h = gmail_home("actions", GMAIL, true);
    for (args, body) in [
        (
            &["thread", "archive", "gmail:t-a1"][..],
            r#"{"addLabelIds":[],"removeLabelIds":["INBOX"]}"#,
        ),
        (
            &["thread", "unarchive", "gmail:t-a4"],
            r#"{"addLabelIds":["INBOX"],"removeLabelIds":[]}"#,
        ),
        (
            &["thread", "markread", "gmail:t-a1"],
            r#"{"addLabelIds":[],"removeLabelIds":["UNREAD"]}"#,
        ),
        (
            &["thread", "unread", "gmail:t-a1"],
            r#"{"addLabelIds":["UNREAD"],"removeLabelIds":[]}"#,
        ),
    ] {
        let o = h.run(&m, args, &[]);
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stdout));
        assert!(
            h.calls().last().unwrap().ends_with(&format!("--json {body}")),
            "{args:?}: {:?}",
            h.calls().last()
        );
    }
    let o = h.run(&m, &["thread", "archive", "t_1", "gmail:t-a2"], &[]);
    assert!(o.status.success());
    assert!(requests(&m).iter().any(|r| r.path == "/api/threads/t_1/move"));
    assert_fails!(h.run(&m, &["thread", "archive", "gmail:nope"], &[]), "not_found");
    // A Gmail thread goes to Gmail's Trash, without asking; a worker thread with it is deleted
    // for good, which needs --yes off a terminal.
    let o = h.run(&m, &["thread", "delete", "gmail:t-a1"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(
        h.calls()
            .iter()
            .any(|c| c.starts_with("gmail users threads trash") && c.contains(r#""id":"t-a1""#))
    );
    let trashed = h.calls().iter().filter(|c| c.contains("threads trash")).count();
    let o = h.run(&m, &["thread", "delete", "gmail:t-a1", "t_1"], &[]);
    assert_eq!(json_out(&o)["error"]["code"], "confirmation_required");
    assert_eq!(
        h.calls().iter().filter(|c| c.contains("threads trash")).count(),
        trashed,
        "asked before anything"
    );
    assert!(!requests(&m).iter().any(|r| r.method == "DELETE"));

    let o = h.run(
        &m,
        &[
            "compose",
            "--from",
            "sam@alias.example",
            "--to",
            "Lee <lee@example.org>",
            "--subject",
            "Lunch",
            "-m",
            "Thursday?",
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let sent = h.sent();
    assert!(
        sent.contains("From: Sam at Alias <sam@alias.example>\r\n")
            && sent.contains("To: Lee <lee@example.org>\r\n")
            && !sent.contains("In-Reply-To"),
        "{sent}"
    );
    assert!(
        !h.calls().iter().any(|c| c.contains("threadId")),
        "a new message starts its own thread"
    );
    assert!(!requests(&m).iter().any(|r| r.path == "/api/send"));
    let o = h.run(
        &m,
        &["compose", "--to", "a@b.com", "--subject", "Hi", "-m", "Hello"],
        &[],
    );
    assert!(o.status.success());
    assert!(
        requests(&m).iter().any(|r| r.path == "/api/send"),
        "no --from: your worker sends, as before"
    );
}

#[test]
fn gmail_search_uses_gmail_queries() {
    let m = mock(default_handler);
    let h = gmail_home("search", GMAIL, true);
    let v = json_out(&h.run(&m, &["search", "trip", "from:ana"], &[]));
    assert_eq!(ids(&v), ["gmail:t-a1", "gmail:t-a6", "t_1", "t_2"]);
    assert!(
        h.calls()
            .iter()
            .any(|c| c.contains("threads list") && c.contains(r#""q":"trip from:ana""#)),
        "{:?}",
        h.calls()
    );
}

#[test]
fn a_failing_gmail_never_breaks_your_own_mail() {
    let m = mock(default_handler);
    let h = gmail_home("isolation", GMAIL, true);
    for (mode, code) in [
        ("expired", "account_unauthorized"),
        ("revoked", "account_unauthorized"),
        ("offline", "account_unavailable"),
        ("crash", "account_unavailable"),
        ("garbage", "account_unavailable"),
    ] {
        let o = h.run(&m, &["inbox"], &[("FAKE_GWS_MODE", mode)]);
        assert!(o.status.success(), "{mode}: {}", String::from_utf8_lossy(&o.stdout));
        let v = json_out(&o);
        assert_eq!(ids(&v), ["t_1", "t_2"], "{mode}");
        assert_eq!(v["meta"]["warnings"][0]["account"], "gmail", "{mode}");
        assert_eq!(v["meta"]["warnings"][0]["code"], code, "{mode}: {v}");
    }
    let v = json_out(&h.run(&m, &["inbox"], &[("FAKE_GWS_MODE", "expired")]));
    assert!(
        v["meta"]["warnings"][0]["message"]
            .as_str()
            .unwrap()
            .contains("run `cloudmail account login gmail` to sign in again"),
        "{v}"
    );
    let o = h.run(
        &m,
        &["inbox", "--styled"],
        &[("CLOUDMAIL_GWS_COMMAND", "/nonexistent/gws")],
    );
    assert!(o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("Google's Workspace CLI isn't installed"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );

    // Signed out: gws isn't even run.
    let h = gmail_home("signed-out", GMAIL, false);
    let v = json_out(&h.run(&m, &["inbox"], &[]));
    assert_eq!(ids(&v), ["t_1", "t_2"]);
    assert_eq!(v["meta"]["warnings"][0]["code"], "account_unauthorized");
    assert!(h.calls().is_empty(), "{:?}", h.calls());

    // Asking Gmail itself for something does fail, with Gmail's reason and exit code.
    let h = gmail_home("isolation2", GMAIL, true);
    let o = h.run(&m, &["thread", "read", "gmail:t-a1"], &[("FAKE_GWS_MODE", "expired")]);
    assert_fails!(o, "auth");
    let v = json_out(&o);
    assert_eq!(v["error"]["code"], "account_unauthorized");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cloudmail account login gmail")
    );
    assert_fails!(h.run(&m, &["thread", "read", "gmail:nope"], &[]), "not_found");
    assert_fails!(
        h.run(&m, &["thread", "read", "gmail:t-a1"], &[("FAKE_GWS_MODE", "offline")]),
        "unavailable"
    );
}

#[test]
fn gmail_account_add_installs_gws_when_missing() {
    let m = mock(default_handler);
    let h = gmail_home("install-gws", "poll_seconds = 30\n", false);
    // A PATH with only a fake npm, which "installs" a gws that is the fake one.
    let bin = h.home.join("npm-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let npm = bin.join("npm");
    std::fs::write(
        &npm,
        format!(
            "#!/bin/sh\nPATH=/usr/bin:/bin\necho \"$@\" >> {log}\nwhile [ $# -gt 0 ]; do [ \"$1\" = --prefix ] && p=$2; shift; done\n\
             mkdir -p \"$p/bin\"\nprintf '#!/bin/sh\\nPATH=/usr/bin:/bin exec {gws} \"$@\"\\n' > \"$p/bin/gws\"\nchmod +x \"$p/bin/gws\"\n",
            log = h.home.join("npm.log").display(),
            gws = fake_gws(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&npm, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let data = h.home.join("data");
    let env = [
        ("CLOUDMAIL_GWS_COMMAND", ""),
        ("PATH", bin.to_str().unwrap()),
        ("XDG_DATA_HOME", data.to_str().unwrap()),
    ];

    let o = h.run(&m, &["account", "add", "gmail"], &env);
    // Installed, then on to the sign-in, which needs a terminal.
    assert_eq!(
        json_out(&o)["error"]["code"],
        "not_logged_in",
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("Installing Google's Workspace CLI (gws)"));
    let installs = std::fs::read_to_string(h.home.join("npm.log")).unwrap();
    assert_eq!(
        installs.trim(),
        format!(
            "install --global --no-audit --no-fund --prefix {} @googleworkspace/cli",
            data.join("cloudmail/gws").display()
        )
    );
    assert!(
        h.calls().iter().any(|c| c == "--version"),
        "the installed gws runs: {:?}",
        h.calls()
    );

    // Installed once: the next run uses it without npm.
    std::fs::remove_file(&npm).unwrap();
    let o = h.run(&m, &["account", "add", "gmail"], &env);
    assert_eq!(json_out(&o)["error"]["code"], "not_logged_in");

    // No npm either: say how to get it.
    std::fs::remove_dir_all(&data).unwrap();
    let o = h.run(&m, &["account", "add", "gmail"], &env);
    let v = json_out(&o);
    assert_eq!(v["error"]["code"], "not_installed");
    assert!(v["error"]["hint"].as_str().unwrap().contains("pacman -S npm"), "{v}");
}

#[test]
fn gmail_takes_over_another_cloud_apps_sign_in() {
    let m = mock(default_handler);
    let h = gmail_home("adopt", "poll_seconds = 30\n", false);
    // A Google sign-in as fake-gws keeps one, in another Cloud app's directory.
    let sibling = |app_account: &str, status: &Value| {
        let dir = h.home.join("config").join(app_account);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".encryption_key"), "key").unwrap();
        std::fs::write(dir.join("credentials.enc"), status.to_string()).unwrap();
    };
    let mail = [
        "https://www.googleapis.com/auth/gmail.modify",
        "https://www.googleapis.com/auth/gmail.settings.basic",
    ];
    let sam = json!({"token_valid": true, "user": "Sam@Gmail.example", "scopes": mail});
    let logins = || h.calls().iter().filter(|c| c.starts_with("auth login")).count();
    let client = [
        ("CLOUDMAIL_GOOGLE_CLIENT_ID", "test-client.apps.googleusercontent.com"),
        ("CLOUDMAIL_GOOGLE_CLIENT_SECRET", "test-secret"),
    ];
    // One Google no longer takes, and one without the filters permission: neither counts.
    sibling("cloud-contacts/gws/google", &json!({"token_valid": false}));
    sibling(
        "cloud-contacts/gws/work",
        &json!({"token_valid": true, "user": "other@gmail.example", "scopes": [mail[0]]}),
    );
    let o = h.run(&m, &["account", "add", "gmail"], &[]);
    assert_eq!(json_out(&o)["error"]["code"], "not_logged_in");

    sibling("cloud-calendar/gws/google", &sam);
    // A client of your own never takes over a sign-in made with the built-in one.
    let o = h.run(&m, &["account", "add", "gmail"], &client);
    assert_eq!(json_out(&o)["error"]["code"], "not_logged_in");

    // With the built-in client it does, and needs no terminal: there is no browser sign-in.
    let o = h.run(&m, &["account", "add", "gmail"], &[]);
    assert!(
        o.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        String::from_utf8_lossy(&o.stderr)
            .contains("Using the Google sign-in Cloud Calendar has on this computer (sam@gmail.example)"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(logins(), 0);
    assert_eq!(
        std::fs::read_to_string(h.gws_dir().join("credentials.enc")).unwrap(),
        sam.to_string()
    );
    assert_eq!(
        std::fs::read_to_string(h.gws_dir().join(".encryption_key")).unwrap(),
        "key"
    );
    assert!(ids(&json_out(&h.run(&m, &["inbox"], &[]))).contains(&"gmail:t-a1".to_string()));

    // Signing in again to an account whose sign-in works is a browser sign-in: the way to another address.
    let o = h.run(
        &m,
        &["account", "login", "gmail"],
        &[("FAKE_GWS_USER", "sam@gmail.example")],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(logins(), 1);
    assert_eq!(
        std::fs::read_to_string(h.gws_dir().join("address")).unwrap(),
        "sam@gmail.example"
    );

    // One Google stopped taking is replaced by the other app's without the browser.
    std::fs::write(h.gws_dir().join("credentials.enc"), r#"{"token_valid": false}"#).unwrap();
    let o = h.run(&m, &["account", "login", "gmail"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(logins(), 1);
    assert_eq!(
        std::fs::read_to_string(h.gws_dir().join("credentials.enc")).unwrap(),
        sam.to_string()
    );

    // Another address in another app: the next account takes it over, under its own name.
    sibling(
        "cloud-contacts/gws/work",
        &json!({"token_valid": true, "user": "work@gmail.example", "scopes": mail}),
    );
    // `--address` says which one a new account is for; here, one that is linked already, then one no app has.
    let o = h.run(
        &m,
        &[
            "account",
            "add",
            "gmail",
            "--name",
            "x",
            "--address",
            "Sam@gmail.example",
        ],
        &[],
    );
    assert_fails!(o, "usage");
    assert!(
        json_out(&o)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("sam@gmail.example is already linked here as gmail"),
        "{}",
        json_out(&o)
    );
    let o = h.run(&m, &["account", "add", "hey", "--address", "a@b.c"], &[]);
    assert_fails!(o, "usage");
    let o = h.run(
        &m,
        &[
            "account",
            "add",
            "gmail",
            "--name",
            "x",
            "--address",
            "new@gmail.example",
            "--login",
        ],
        &[("FAKE_GWS_USER", "else@gmail.example")],
    );
    assert_fails!(o, "usage");
    assert!(
        json_out(&o)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("the browser signed in to else@gmail.example, not new@gmail.example"),
        "{}",
        json_out(&o)
    );
    assert!(!h.home.join("config/cloudmail/gws/x").exists());
    assert_eq!(logins(), 2);
    let o = h.run(
        &m,
        &[
            "account",
            "add",
            "gmail",
            "--name",
            "picked",
            "--address",
            "Work@Gmail.example",
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(
        std::fs::read_to_string(h.home.join("config/cloudmail/gws/picked/address")).unwrap(),
        "work@gmail.example"
    );
    assert!(h.run(&m, &["account", "remove", "picked"], &[]).status.success());
    let o = h.run(&m, &["account", "add", "gmail", "--name", "work"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("Cloud Contacts has on this computer (work@gmail.example)"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(logins(), 2);
    // An account Google stopped taking is signed in again with its own address's sign-in, not the first there is.
    let dead = h.home.join("config/cloudmail/gws/work/credentials.enc");
    std::fs::write(&dead, r#"{"token_valid": false}"#).unwrap();
    let o = h.run(&m, &["account", "login", "work"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(logins(), 2);
    assert!(std::fs::read_to_string(&dead).unwrap().contains("work@gmail.example"));

    // Unlinking removes the copy only.
    let o = h.run(&m, &["account", "remove", "gmail"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!h.gws_dir().exists());
    assert!(
        h.home
            .join("config/cloud-calendar/gws/google/credentials.enc")
            .is_file()
    );
}

#[test]
fn gmail_says_which_addresses_it_could_take_over_and_can_be_told_the_browser() {
    let m = mock(default_handler);
    let h = gmail_home("adopt-choices", "poll_seconds = 30\n", false);
    let mail = [
        "https://www.googleapis.com/auth/gmail.modify",
        "https://www.googleapis.com/auth/gmail.settings.basic",
    ];
    for (dir, user) in [
        ("cloud-calendar/gws/google", "sam@gmail.example"),
        ("cloud-contacts/gws/google", "Sam@gmail.example"),
        ("cloud-contacts/gws/work", "work@gmail.example"),
    ] {
        let dir = h.home.join("config").join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".encryption_key"), "key").unwrap();
        std::fs::write(
            dir.join("credentials.enc"),
            json!({"token_valid": true, "user": user, "scopes": mail}).to_string(),
        )
        .unwrap();
    }
    let logins = || h.calls().iter().filter(|c| c.starts_with("auth login")).count();
    let address =
        |name: &str| std::fs::read_to_string(h.home.join(format!("config/cloudmail/gws/{name}/address"))).unwrap();

    // --browser: a sign-in in the browser, whatever the other apps have.
    let o = h.run(&m, &["account", "add", "gmail", "--browser", "--login"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!String::from_utf8_lossy(&o.stderr).contains("Using the Google sign-in"));
    assert_eq!((logins(), address("gmail")), (1, "me@gmail.example".to_string()));
    let o = h.run(&m, &["account", "add", "hey", "--browser"], &[]);
    assert_fails!(o, "usage");

    // The first of two addresses is taken over, and the other is named (once, though two apps have the first).
    let o = h.run(&m, &["account", "add", "gmail", "--name", "second"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let said = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(
        said.contains("Cloud Calendar has on this computer (sam@gmail.example)")
            && said.contains("It could also have been work@gmail.example: link that one with --name and --address."),
        "{said}"
    );
    // The last one is the only one: nothing else to name.
    let o = h.run(&m, &["account", "add", "gmail", "--name", "third"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        !String::from_utf8_lossy(&o.stderr).contains("could also"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!((logins(), address("third")), (1, "work@gmail.example".to_string()));
}

#[test]
fn gmail_account_add_list_remove() {
    let m = mock(default_handler);
    let h = gmail_home("accounts", "poll_seconds = 30\n", false);
    let cfg = h.home.join("config/cloudmail/config.toml");
    let client = [
        ("CLOUDMAIL_GOOGLE_CLIENT_ID", "test-client.apps.googleusercontent.com"),
        ("CLOUDMAIL_GOOGLE_CLIENT_SECRET", "test-secret"),
    ];

    // The build's own client needs nothing set: without a terminal it goes straight to the sign-in hint.
    let o = h.run(&m, &["account", "add", "gmail"], &[]);
    assert_fails!(o, "auth", "{}", String::from_utf8_lossy(&o.stdout));
    assert_eq!(json_out(&o)["error"]["code"], "not_logged_in");

    let o = h.run(&m, &["account", "add", "gmail"], &client);
    assert_fails!(o, "auth", "no terminal: no browser sign-in, just the hint");
    let v = json_out(&o);
    assert_eq!(v["error"]["code"], "not_logged_in");
    assert!(v["error"]["hint"].as_str().unwrap().contains("at a terminal"));

    let o = h.run(
        &m,
        &["account", "add", "gmail"],
        &[("CLOUDMAIL_GWS_COMMAND", "/nonexistent/gws")],
    );
    assert_fails!(o, "other");
    assert_eq!(json_out(&o)["error"]["code"], "not_installed");
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("accounts"));

    let o = h.run(
        &m,
        &["account", "add", "gmail", "--login"],
        &[client[0], client[1], ("FAKE_GWS_MODE", "deny")],
    );
    assert_fails!(o, "auth");
    assert!(
        json_out(&o)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("access_denied")
    );

    // An access token gws cached for an earlier sign-in, which would keep its old permissions.
    std::fs::create_dir_all(h.gws_dir()).unwrap();
    std::fs::write(h.gws_dir().join("token_cache.json"), "{}").unwrap();
    let o = h.run(&m, &["account", "add", "gmail", "--login"], &client);
    assert!(
        !h.gws_dir().join("token_cache.json").exists(),
        "the old access token is dropped"
    );
    assert!(
        o.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let v = json_out(&o);
    assert_eq!(
        v["data"]["addresses"],
        json!(["me@gmail.example", "sam@alias.example"]),
        "verified send-as addresses, default first"
    );
    assert!(
        v["summary"]
            .as_str()
            .unwrap()
            .contains("Your Screener decides its new senders"),
        "{v}"
    );
    let batch = requests(&m)
        .into_iter()
        .find(|r| r.path == "/api/senders/batch")
        .expect("its correspondents are screened in");
    assert_eq!(
        (batch.body["status"].as_str(), batch.body["only_undecided"].as_bool()),
        (Some("approved"), Some(true))
    );
    // In Gmail itself too: a hidden label marks Cloudmail's filter, which lists them.
    let filters = std::fs::read_to_string(h.gws_dir().join("fake-filters.json")).unwrap();
    assert!(
        filters.contains("ana@example.net") && filters.contains(r#""removeLabelIds": ["SPAM"]"#),
        "{filters}"
    );
    let calls = h.calls();
    assert!(
        calls
            .iter()
            .any(|c| *c == format!("auth login --scopes {}", cloudmail_api::gmail::SIGN_IN_SCOPES)),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("browser https://accounts.google.com/o/oauth2/auth?")
                && c.contains("client_id=test-client")),
        "the link opens in the browser: {calls:?}"
    );
    assert!(
        h.envs()
            .iter()
            .any(|e| e.contains("client_id=test-client.apps.googleusercontent.com"))
    );
    assert!(h.gws_dir().join("credentials.enc").is_file());
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        text.contains("poll_seconds = 30") && text.contains("[accounts.gmail]") && !text.contains("client"),
        "{text}"
    );

    // Already signed in: nothing to do in the browser, even with no client configured.
    let logins = || h.calls().iter().filter(|c| c.starts_with("auth login")).count();
    let before = logins();
    let o = h.run(&m, &["account", "add", "gmail"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert_eq!(logins(), before);
    // A sign-in Google no longer accepts has to be done again.
    let o = h.run(
        &m,
        &["account", "add", "gmail"],
        &[client[0], client[1], ("FAKE_GWS_MODE", "expired")],
    );
    assert_fails!(o, "auth");
    assert!(
        json_out(&o)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("needs signing in again")
    );
    // `account login` signs a linked account in again, whatever the terminal.
    let before = logins();
    let o = h.run(&m, &["account", "login", "gmail"], &client);
    assert!(
        o.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(logins(), before + 1);
    assert!(
        json_out(&o)["summary"]
            .as_str()
            .unwrap()
            .starts_with("Signed in to Gmail again")
    );
    let o = h.run(&m, &["account", "login", "nope"], &[]);
    assert_eq!(json_out(&o)["error"]["code"], "not_found");

    let v = json_out(&h.run(&m, &["account", "list"], &[]));
    assert_eq!(v["data"]["accounts"][0]["name"], "gmail");
    assert_eq!(v["data"]["accounts"][0]["ok"], true);
    assert_eq!(v["data"]["accounts"][0]["addresses"][0], "me@gmail.example");
    let v = json_out(&h.run(&m, &["status"], &[]));
    assert_eq!(v["data"]["accounts"][0]["label"], "Gmail");

    // Another Gmail account under its own name, with its own client (its secret in the keyring),
    // directory and ID prefix.
    let mut bus = support::Bus::start(&h.home.join("bus"));
    let keyring = support::keyring(&mut bus, &[]);
    let on_bus = [("DBUS_SESSION_BUS_ADDRESS", bus.address.as_str())];
    let work = [
        "account",
        "add",
        "gmail",
        "--name",
        "work",
        "--client-id",
        "own-id",
        "--client-secret",
        "own-secret",
        "--login",
    ];
    // Not of the address the first one has: its mail would show twice.
    let o = h.run(&m, &work, &on_bus);
    assert_fails!(o, "usage");
    assert!(
        json_out(&o)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("me@gmail.example is already linked here as gmail")
    );
    assert!(!h.home.join("config/cloudmail/gws/work").exists());
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("work"));
    let o = h.run(&m, &work, &[on_bus[0], ("FAKE_GWS_USER", "work@gmail.example")]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert_eq!(
        std::fs::read_to_string(h.home.join("config/cloudmail/gws/work/address")).unwrap(),
        "work@gmail.example"
    );
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        text.contains("[accounts.work]")
            && text.contains("provider = \"gmail\"")
            && text.contains("client_id = \"own-id\"")
            && !text.contains("own-secret"),
        "{text}"
    );
    assert_eq!(
        support::secret(&keyring, "client_secret:work").as_deref(),
        Some("own-secret")
    );
    assert!(h.home.join("config/cloudmail/gws/work/credentials.enc").is_file());
    let v = json_out(&h.run(&m, &["inbox"], &on_bus));
    assert!(
        ids(&v).contains(&"work:t-a1".to_string()) && ids(&v).contains(&"gmail:t-a1".to_string()),
        "{v}"
    );
    let o = h.run(&m, &["account", "remove", "work"], &on_bus);
    assert!(o.status.success());
    assert_eq!(
        support::secret(&keyring, "client_secret:work"),
        None,
        "its secret goes with it"
    );

    let o = h.run(&m, &["account", "remove", "gmail"], &[]);
    assert!(o.status.success());
    assert_eq!(json_out(&o)["data"]["signed_out"], true);
    assert!(
        !h.gws_dir().exists(),
        "cloudmail's own Gmail sign-in goes with the account"
    );
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("[accounts.gmail]"));
    assert_fails!(h.run(&m, &["account", "remove", "gmail"], &[]), "not_found");
    assert!(
        !h.calls().iter().any(|c| c.starts_with("auth logout")),
        "signing out is removing cloudmail's own directory"
    );
}

#[test]
fn gmail_and_hey_together() {
    let m = mock(gmail_handler);
    let h = gmail_home("both", "[accounts.gmail]\n\n[accounts.hey]\n", true);
    let v = json_out(&h.run(&m, &["inbox"], &[]));
    assert_eq!(ids(&v), ["gmail:t-a1", "hey:9001:7001", "t_1", "gmail:t-a3", "t_2"]);
    assert_eq!(v["meta"]["duplicates_hidden"], 2, "one copy each");
    let o = h.run(&m, &["archive", "--styled"], &[]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("Gmail") && out.contains("HEY"), "{out}");
}

/// Files to attach, in a directory of their own: report.pdf (binary), notes.txt, and a second notes.txt.
fn attachment_files(tag: &str) -> PathBuf {
    let dir = temp_home(&format!("files-{tag}"));
    std::fs::write(dir.join("report.pdf"), [0x25, 0x50, 0x44, 0x46, 0x00, 0xff, 0x10]).unwrap();
    std::fs::write(dir.join("notes.txt"), "first").unwrap();
    std::fs::create_dir_all(dir.join("other")).unwrap();
    std::fs::write(dir.join("other/notes.txt"), "second").unwrap();
    dir
}

fn path_arg(dir: &std::path::Path, name: &str) -> String {
    dir.join(name).display().to_string()
}

#[test]
fn compose_and_reply_attach_files_through_the_worker() {
    let m = mock(default_handler);
    let files = attachment_files("worker");
    let (pdf, notes) = (path_arg(&files, "report.pdf"), path_arg(&files, "notes.txt"));
    let o = cloudmail(
        &m,
        &[
            "compose",
            "--to",
            "a@b.com",
            "--subject",
            "Files",
            "-m",
            "Attached",
            "--attach",
            &pdf,
            "--attach",
            &notes,
        ],
        None,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert_eq!(json_out(&o)["summary"], "Sent \"Files\" to a@b.com with 2 attachments");
    let sent = requests(&m).into_iter().find(|r| r.path == "/api/send").unwrap();
    assert_eq!(
        sent.body["attachments"],
        json!([
            { "filename": "report.pdf", "mime_type": "application/pdf", "content": "JVBERgD/EA==" },
            { "filename": "notes.txt", "mime_type": "text/plain", "content": "Zmlyc3Q=" },
        ])
    );

    // A dry run lists the files instead of carrying them.
    let v = json_out(&cloudmail(
        &m,
        &[
            "compose",
            "--to",
            "a@b.com",
            "--subject",
            "Files",
            "-m",
            "x",
            "--attach",
            &pdf,
            "--dry-run",
        ],
        None,
    ));
    assert_eq!(
        v["data"]["request"]["attachments"],
        json!([{ "filename": "report.pdf", "mime_type": "application/pdf", "size": 7 }])
    );
    assert_eq!(
        v["summary"],
        "Would send \"Files\" to a@b.com with 1 attachment (dry run)"
    );

    let o = cloudmail(
        &m,
        &["reply", "t_1", "--no-quote", "-m", "Here", "--attach", &notes],
        None,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let sent = requests(&m).into_iter().rfind(|r| r.path == "/api/send").unwrap();
    assert_eq!(sent.body["reply_to_message_id"], "m_1");
    assert_eq!(sent.body["attachments"][0]["filename"], "notes.txt");

    // Without --attach the request is as it always was.
    let o = cloudmail(
        &m,
        &["compose", "--to", "a@b.com", "--subject", "Plain", "-m", "x"],
        None,
    );
    assert!(o.status.success());
    assert!(
        requests(&m)
            .into_iter()
            .rfind(|r| r.path == "/api/send")
            .unwrap()
            .body
            .get("attachments")
            .is_none()
    );
    assert_eq!(requests(&m).iter().filter(|r| r.path == "/api/send").count(), 3);
}

#[test]
fn bad_attachments_fail_before_anything_is_sent() {
    let m = mock(default_handler);
    let files = attachment_files("bad");
    let missing = path_arg(&files, "nope.pdf");
    let o = cloudmail(
        &m,
        &[
            "compose",
            "--to",
            "a@b.com",
            "--subject",
            "x",
            "-m",
            "x",
            "--attach",
            &missing,
        ],
        None,
    );
    assert_fails!(o, "usage");
    assert_eq!(
        json_out(&o)["error"]["message"],
        format!("can't attach {missing}: no such file")
    );
    let o = cloudmail(
        &m,
        &["reply", "t_1", "-m", "x", "--attach", &files.display().to_string()],
        None,
    );
    assert_fails!(o, "usage");
    assert!(
        json_out(&o)["error"]["message"]
            .as_str()
            .unwrap()
            .ends_with("it's a directory")
    );

    // Over the worker's limit: refused here, with the limit in the message, even on a dry run.
    let big = files.join("big.bin");
    std::fs::write(&big, vec![0u8; 3700 * 1024]).unwrap();
    for extra in [&[][..], &["--dry-run"]] {
        let mut args = vec![
            "compose",
            "--to",
            "a@b.com",
            "--subject",
            "x",
            "-m",
            "x",
            "--attach",
            big.to_str().unwrap(),
        ];
        args.extend(extra);
        let o = cloudmail(&m, &args, None);
        assert_fails!(o, "usage", "{extra:?}");
        let v = json_out(&o);
        assert_eq!(v["error"]["code"], "bad_request");
        assert_eq!(
            v["error"]["message"],
            "the attachments are too large to send through Cloudmail: 3.6 MB in all, and it takes at most 3.5 MB"
        );
    }
    assert!(!requests(&m).iter().any(|r| r.path == "/api/send"));

    // The worker's own refusal (413) is a bad request too.
    let m = mock(|req| {
        if req.path == "/api/send" {
            (
                413,
                br#"{"error":"the attachments are too large"}"#.to_vec(),
                "application/json",
            )
        } else {
            default_handler(req)
        }
    });
    let o = cloudmail(
        &m,
        &[
            "compose",
            "--to",
            "a@b.com",
            "--subject",
            "x",
            "-m",
            "x",
            "--attach",
            &path_arg(&files, "notes.txt"),
        ],
        None,
    );
    assert_fails!(o, "usage");
    assert_eq!(json_out(&o)["error"]["message"], "the attachments are too large");
}

#[test]
fn hey_sends_attachments_by_path_from_a_private_directory() {
    let m = mock(default_handler);
    let h = hey_home("attach");
    let files = attachment_files("hey");
    let _ = std::fs::remove_file(h.home.join("hey.log.attached"));
    let o = h.run(
        &m,
        &[
            "compose",
            "--from",
            "me@hey.example",
            "--to",
            "a@b.com",
            "--subject",
            "Hi",
            "-m",
            "Hello",
            "--attach",
            &path_arg(&files, "report.pdf"),
            "--attach",
            &path_arg(&files, "notes.txt"),
            "--attach",
            &path_arg(&files, "other/notes.txt"),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let call = h.calls().into_iter().find(|c| c.starts_with("compose ")).unwrap();
    assert!(
        call.starts_with(
            "compose --to a@b.com --subject Hi --from me@hey.example --message-html <div>Hello</div> --attach "
        ),
        "{call}"
    );
    let paths: Vec<&str> = call.split(" --attach ").skip(1).collect();
    assert_eq!(paths.len(), 3);
    assert!(
        paths[0].ends_with("/0/report.pdf") && paths[1].ends_with("/1/notes.txt") && paths[2].ends_with("/2/notes.txt"),
        "{paths:?}"
    );
    assert!(
        paths.iter().all(|p| !std::path::Path::new(p).exists()),
        "removed once hey has run"
    );
    let attached = std::fs::read_to_string(h.home.join("hey.log.attached")).unwrap();
    assert_eq!(
        attached,
        "report.pdf\t700\t600\tJVBERgD/EA==\nnotes.txt\t700\t600\tZmlyc3Q=\nnotes.txt\t700\t600\tc2Vjb25k\n"
    );
    assert!(!requests(&m).iter().any(|r| r.path == "/api/send"));

    let o = h.run(
        &m,
        &[
            "reply",
            "hey:9001:7001",
            "-m",
            "On it",
            "--attach",
            &path_arg(&files, "notes.txt"),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let call = h
        .calls()
        .into_iter()
        .find(|c| c.starts_with("reply 9001 --replace-recipients"))
        .unwrap();
    assert!(call.contains(" --attach ") && call.ends_with("/0/notes.txt"), "{call}");
}

#[test]
fn gmail_sends_attachments_as_an_uploaded_multipart_message() {
    let m = mock(default_handler);
    let h = gmail_home("attach", GMAIL, true);
    let _ = std::fs::remove_file(h.home.join("gws.log.upload"));
    let files = attachment_files("gmail");
    let o = h.run(
        &m,
        &[
            "reply",
            "gmail:t-a1",
            "--no-quote",
            "-m",
            "Both attached",
            "--attach",
            &path_arg(&files, "report.pdf"),
            "--attach",
            &path_arg(&files, "notes.txt"),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let call = h.calls().into_iter().find(|c| c.contains("messages send")).unwrap();
    assert!(
        call.contains(r#"--json {"threadId":"t-a1"} --upload .outgoing-"#)
            && call.ends_with("/0/message.eml --upload-content-type message/rfc822"),
        "{call}"
    );
    assert!(
        !call.contains("raw"),
        "the message is uploaded, not passed as an argument"
    );
    assert_eq!(
        std::fs::read_to_string(h.home.join("gws.log.upload")).unwrap(),
        "700 600\n"
    );
    assert!(
        std::fs::read_dir(h.gws_dir()).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".outgoing")),
        "removed after sending"
    );

    let sent = h.sent();
    let (head, body) = sent.split_once("\r\n\r\n").unwrap();
    assert!(
        head.contains("In-Reply-To: <trip-1@example.net>\r\nReferences: <trip-0@example.net> <trip-1@example.net>\r\n"),
        "{head}"
    );
    let boundary = head
        .split("multipart/mixed; boundary=\"")
        .nth(1)
        .expect(head)
        .split('"')
        .next()
        .unwrap();
    let parts: Vec<&str> = body.split(&format!("--{boundary}")).collect();
    assert_eq!(parts.len(), 5, "{body}");
    assert!(parts[1].starts_with("\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\nQm90aCBhdHRhY2hlZA==\r\n"), "{}", parts[1]);
    assert_eq!(
        parts[2],
        "\r\nContent-Type: application/pdf; name=\"report.pdf\"\r\nContent-Disposition: attachment; filename=\"report.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERgD/EA==\r\n"
    );
    assert_eq!(
        parts[3],
        "\r\nContent-Type: text/plain; name=\"notes.txt\"\r\nContent-Disposition: attachment; filename=\"notes.txt\"\r\nContent-Transfer-Encoding: base64\r\n\r\nZmlyc3Q=\r\n"
    );
    assert_eq!(parts[4], "--\r\n");
    assert!(
        !requests(&m).iter().any(|r| r.path == "/api/send"),
        "a Gmail reply never goes through the worker"
    );

    // A body far past what one argument could carry goes through too.
    std::fs::write(files.join("long.txt"), "x".repeat(300 * 1024)).unwrap();
    let o = h.run(
        &m,
        &[
            "compose",
            "--from",
            "me@gmail.example",
            "--to",
            "a@b.com",
            "--subject",
            "Long",
            "--message-file",
            &path_arg(&files, "long.txt"),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(h.sent().len() > 400 * 1024);
}

// ---------- iCloud Mail through icloud-session, and the keyring (tests/support) ----------

use support::{FMessage, FakeMail, Keyring, SessionShared};

/// A home on a private bus with a keyring, icloud-session and iCloud Mail's web services.
struct IcloudHome {
    home: PathBuf,
    bus: support::Bus,
    keyring: Keyring,
    session: SessionShared,
    mail: FakeMail,
}

const T0: i64 = 1_790_000_000_000;
const HOUR: i64 = 3_600_000;

/// Bob's lunch conversation (his message, your reply in Sent, his answer with a PDF), a newsletter
/// from a sender nobody decided on, mail from a blocked sender, and an archived receipt.
fn icloud_messages() -> Vec<FMessage> {
    let bob = "Bob Lee <bob@example.com>";
    let mut reply = FMessage::new(
        "11",
        "Sent Messages",
        "t-lunch",
        "Ann Example <ann@icloud.com>",
        "Re: Lunch?",
        T0 + HOUR,
    );
    reply.to = vec![bob.into()];
    let mut answer = FMessage::new("12", "INBOX", "t-lunch", bob, "Re: Lunch?", T0 + 2 * HOUR);
    answer.seen = false;
    answer.html = Some("<p>See the <b>menu</b>.</p>".into());
    answer.attachment = Some((
        "3".into(),
        "menu.pdf".into(),
        "application/pdf".into(),
        b"%PDF-1.4 fake".to_vec(),
    ));
    answer.references = "<10.t-lunch@example.com> <11.t-lunch@example.com>".into();
    let mut news = FMessage::new(
        "20",
        "INBOX",
        "t-news",
        "News <news@example.org>",
        "Weekly news",
        T0 + 3 * HOUR,
    );
    news.seen = false;
    vec![
        FMessage::new("10", "INBOX", "t-lunch", bob, "Lunch?", T0),
        reply,
        answer,
        news,
        FMessage::new(
            "30",
            "INBOX",
            "t-spam",
            "Spam <spam@bad.example>",
            "Win big",
            T0 + 4 * HOUR,
        ),
        FMessage::new(
            "50",
            "Archive",
            "t-receipt",
            "Shop <shop@example.com>",
            "Your receipt",
            T0 - HOUR,
        ),
    ]
}

fn icloud_home(tag: &str, linked: bool, signed_in: bool) -> IcloudHome {
    let home = temp_home(&format!("icloud-{tag}"));
    let _ = std::fs::remove_dir_all(home.join("config"));
    std::fs::create_dir_all(home.join("config/cloudmail")).unwrap();
    std::fs::write(
        home.join("config/cloudmail/config.toml"),
        if linked { "[accounts.icloud]\n" } else { "" },
    )
    .unwrap();
    let mut bus = support::Bus::start(&home.join("bus"));
    let keyring = support::keyring(&mut bus, &[]);
    let mail = support::icloud_mail(icloud_messages());
    let session = support::icloud_session(&mut bus, &mail.url, signed_in);
    IcloudHome {
        home,
        bus,
        keyring,
        session,
        mail,
    }
}

/// Your worker's Screener: Bob and the shop approved, the spammer blocked, the newsletter undecided.
fn screening(
    decisions: Arc<Mutex<HashMap<String, String>>>,
) -> impl Fn(&Req) -> (u16, Vec<u8>, &'static str) + Send + Sync + 'static {
    {
        let mut d = decisions.lock().unwrap();
        for (e, s) in [
            ("bob@example.com", "approved"),
            ("shop@example.com", "approved"),
            ("spam@bad.example", "blocked"),
        ] {
            d.insert(e.into(), s.into());
        }
    }
    move |req: &Req| {
        let p = req.path.as_str();
        match (req.method.as_str(), p) {
            ("GET", _) if p.starts_with("/api/senders?status=") => {
                let status = &p["/api/senders?status=".len()..];
                let d = decisions.lock().unwrap();
                let found: Vec<Value> = d
                    .iter()
                    .filter(|(_, s)| s.as_str() == status)
                    .map(|(e, s)| json!({ "email": e, "name": "", "status": s, "decided_at": 1 }))
                    .collect();
                ok(json!({ "senders": found }))
            }
            ("POST", "/api/senders/batch") => {
                let mut d = decisions.lock().unwrap();
                let status = req.body["status"].as_str().unwrap().to_string();
                for s in req.body["senders"].as_array().into_iter().flatten() {
                    let e = s["email"].as_str().unwrap().to_ascii_lowercase();
                    if !(req.body["only_undecided"] == json!(true) && d.contains_key(&e)) {
                        d.insert(e, status.clone());
                    }
                }
                ok(json!({ "ok": true, "changed": 1 }))
            }
            ("POST", _) if p.starts_with("/api/senders/") => {
                let e = urlencoding::decode(&p["/api/senders/".len()..]).unwrap().into_owned();
                decisions
                    .lock()
                    .unwrap()
                    .insert(e, req.body["status"].as_str().unwrap().into());
                ok(json!({ "ok": true, "moved": 0 }))
            }
            _ => default_handler(req),
        }
    }
}

impl IcloudHome {
    fn run(&self, m: &Mock, args: &[&str]) -> Output {
        self.run_env(m, args, &[])
    }

    fn run_env(&self, m: &Mock, args: &[&str], env: &[(&str, Option<&str>)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cloudmail"));
        cmd.args(args)
            .env("DBUS_SESSION_BUS_ADDRESS", &self.bus.address)
            .env("XDG_CONFIG_HOME", self.home.join("config"))
            .env("XDG_DATA_HOME", self.home.join("data"))
            .env("HOME", &self.home)
            .env("CLOUDMAIL_API_URL", &m.url)
            .env("CLOUDMAIL_API_TOKEN", "test-token")
            .current_dir(&self.home)
            .stdin(Stdio::null());
        for (k, v) in env {
            match v {
                Some(v) => cmd.env(k, v),
                None => cmd.env_remove(k),
            };
        }
        cmd.output().unwrap()
    }

    fn json(&self, m: &Mock, args: &[&str]) -> Value {
        let o = self.run(m, args);
        assert!(
            o.status.success(),
            "{args:?}: {}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        json_out(&o)
    }

    fn calls(&self) -> Vec<String> {
        self.session.lock().unwrap().calls.clone()
    }
}

fn id_of(v: &Value, subject: &str) -> String {
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["subject"] == subject)
        .unwrap_or_else(|| panic!("no {subject} in {v}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn subjects(v: &Value) -> Vec<String> {
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["subject"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn icloud_links_through_icloud_session() {
    let decisions = Arc::new(Mutex::new(HashMap::new()));
    let m = mock(screening(decisions.clone()));
    let h = icloud_home("link", false, false);
    let cfg = h.home.join("config/cloudmail/config.toml");

    // No icloud-session on the bus at all.
    let mut lonely = support::Bus::start(&h.home.join("lonely-bus"));
    let _ = support::keyring(&mut lonely, &[]);
    let o = h.run_env(
        &m,
        &["account", "add", "icloud"],
        &[("DBUS_SESSION_BUS_ADDRESS", Some(&lonely.address))],
    );
    assert_fails!(o, "other", "{}", String::from_utf8_lossy(&o.stdout));
    let v = json_out(&o);
    assert_eq!(v["error"]["code"], "not_installed");
    assert!(
        v["error"]["hint"].as_str().unwrap().contains("icloud-for-omarchy"),
        "{v}"
    );

    let o = h.run(&m, &["account", "add", "icloud"]);
    assert_fails!(o, "auth", "signed out and no terminal: nothing opens");
    assert_eq!(json_out(&o)["error"]["code"], "not_logged_in");
    assert!(!h.calls().contains(&"SignIn".to_string()));

    let v = h.json(&m, &["account", "add", "icloud", "--login"]);
    assert!(
        h.calls().contains(&"SignIn".to_string()),
        "icloud-session's own sign-in window"
    );
    assert_eq!(
        v["data"]["addresses"],
        json!(["ann@icloud.com", "hi@ann.dev"]),
        "the addresses Mail sends from"
    );
    assert_eq!(
        std::fs::read_to_string(&cfg).unwrap().trim(),
        "[accounts.icloud]",
        "nothing else to keep"
    );
    // Its correspondents (Inbox senders, recipients of sent mail) are screened in, a no kept.
    let batch = requests(&m)
        .into_iter()
        .find(|r| r.path == "/api/senders/batch")
        .unwrap();
    assert_eq!(batch.body["only_undecided"], true);
    let emails: Vec<&str> = batch.body["senders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["email"].as_str().unwrap())
        .collect();
    assert!(
        emails.contains(&"news@example.org")
            && emails.contains(&"bob@example.com")
            && !emails.iter().any(|e| e.ends_with("icloud.com")),
        "{emails:?}"
    );
    assert_eq!(decisions.lock().unwrap()["spam@bad.example"], "blocked");
    // The account keeps them in its own rules, starting from the worker's decisions and its own addresses.
    let approved = h.mail.screen_list("approved");
    for e in [
        "ann@icloud.com",
        "bob@example.com",
        "news@example.org",
        "shop@example.com",
    ] {
        assert!(approved.contains(&e.to_string()), "{e}: {approved:?}");
    }
    assert_eq!(h.mail.screen_list("blocked"), ["spam@bad.example"]);

    let v = h.json(&m, &["account", "list"]);
    assert_eq!(
        (
            v["data"]["accounts"][0]["label"].as_str(),
            v["data"]["accounts"][0]["ok"].as_bool()
        ),
        (Some("iCloud Mail"), Some(true)),
        "{v}"
    );
    h.json(&m, &["account", "remove", "icloud"]);
    assert!(
        !h.calls().contains(&"SignOut".to_string()),
        "icloud-session stays signed in for the other apps"
    );
    assert!(h.keyring.lock().unwrap().is_empty(), "no secret of cloudmail's own");
}

#[test]
fn icloud_mail_is_screened_from_its_own_rules() {
    let decisions = Arc::new(Mutex::new(HashMap::new()));
    let m = mock(screening(decisions.clone()));
    let h = icloud_home("screen", true, true);
    // A rule of your own, which Cloudmail leaves alone.
    let mine = json!({ "ruleId": "yours", "ruleName": "Receipts", "tag": "AUTOMATION", "actionTime": "DAY_30", "action": "ARCHIVE",
        "predicate": { "type": "AND", "conditions": [{ "prefix": "FROM_EMAIL", "conditionType": "EQUALS", "body": "shop@example.com" }] } });
    h.mail.state.lock().unwrap().rules.push(mine.clone());
    let v = h.json(&m, &["inbox"]);
    assert_eq!(
        subjects(&v),
        ["Lunch?", "Subject t_1", "Subject t_2"],
        "the newsletter waits, the spammer is out"
    );
    let lunch = &v["data"][0];
    assert_eq!(
        (
            lunch["account"].as_str(),
            lunch["folder"].as_str(),
            lunch["unread"].as_bool(),
            lunch["has_attachments"].as_bool()
        ),
        (Some("icloud"), Some("inbox"), Some(true), Some(true))
    );
    assert_eq!(lunch["from"]["email"], "bob@example.com");
    let search = h.mail.log("/mailws2/v1/thread/search");
    let r = &search[0];
    assert_eq!(r.cookie, support::COOKIE);
    assert_eq!(
        (r.query["dsid"].as_str(), r.query["clientBuildNumber"].as_str()),
        ("1234", "2636Hotfix65")
    );
    assert_eq!(
        r.body["sessionHeaders"],
        json!({ "folder": "INBOX", "modseq": null, "threadmodseq": null, "condstore": 1, "qresync": 1, "threadmode": 1 })
    );
    assert_eq!(r.body["responseType"], "THREAD_DIGEST");
    assert!(
        h.mail.log("/thread/flag").is_empty() && !h.mail.seen("12"),
        "listing leaves mail unread"
    );

    let v = h.json(&m, &["screener"]);
    let waiting: Vec<&Value> = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["account"] == "icloud")
        .collect();
    assert_eq!(waiting.len(), 1, "{v}");
    assert_eq!(
        (waiting[0]["email"].as_str(), waiting[0]["last_subject"].as_str()),
        (Some("news@example.org"), Some("Weekly news"))
    );
    let v = h.json(&m, &["threads", "list", "--folder", "screener"]);
    assert!(
        v["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["subject"] == "Weekly news" && t["folder"] == "screener"),
        "{v}"
    );
    let v = h.json(&m, &["search", "win"]);
    assert!(
        !subjects(&v).contains(&"Win big".to_string()),
        "a blocked sender stays out of search"
    );
    let v = h.json(&m, &["archive"]);
    assert!(subjects(&v).contains(&"Your receipt".to_string()), "{v}");

    // The first look started iCloud's rules from the worker's decisions and your own addresses.
    assert_eq!(h.mail.screen_list("blocked"), ["spam@bad.example"]);
    assert!(h.mail.screen_list("approved").contains(&"bob@example.com".to_string()));

    // A no: a rule in iCloud (later mail is archived as it arrives, on every device), in the worker
    // too, and the sender's Inbox threads archived now.
    h.json(&m, &["screener", "block", "news@example.org"]);
    assert_eq!(h.mail.screen_list("blocked"), ["news@example.org", "spam@bad.example"]);
    assert_eq!(decisions.lock().unwrap()["news@example.org"], "blocked");
    let mv = h.mail.log("/thread/move");
    assert_eq!(mv.len(), 1);
    assert_eq!(
        (mv[0].body["destFolder"].as_str(), mv[0].body["threadIds"][0].as_str()),
        (Some("Archive"), Some("t-news"))
    );
    assert_eq!(h.mail.folder_of("20"), "Archive");
    let rules = h.mail.state.lock().unwrap().rules.clone();
    let blocked = rules
        .iter()
        .find(|r| r["ruleName"] == "Cloudmail Screener: blocked 1")
        .unwrap();
    assert_eq!(
        (
            blocked["tag"].as_str(),
            blocked["action"].as_str(),
            blocked["target"].as_str()
        ),
        (Some("BLOCK"), Some("MOVE"), Some("Archive"))
    );

    // Changing your mind moves them between the lists; the rule is changed in place.
    h.json(&m, &["screener", "approve", "news@example.org"]);
    assert_eq!(h.mail.screen_list("blocked"), ["spam@bad.example"]);
    assert!(h.mail.screen_list("approved").contains(&"news@example.org".to_string()));
    assert!(!h.mail.log("/unified/rule").iter().any(|r| r.method == "DELETE"));
    assert!(
        h.mail.state.lock().unwrap().rules.contains(&mine),
        "your own rule is untouched"
    );
}

#[test]
fn a_long_screener_list_spreads_over_icloud_rules() {
    let decisions = Arc::new(Mutex::new(HashMap::new()));
    {
        let mut d = decisions.lock().unwrap();
        for i in 0..700 {
            d.insert(format!("friend{i}@example.com"), "approved".to_string());
        }
        // A one-off bounce address with a local part iCloud refuses (over 64 characters).
        d.insert(format!("{}@bounce.example", "x".repeat(70)), "approved".to_string());
    }
    let m = mock(screening(decisions.clone()));
    let h = icloud_home("long-list", true, true);
    h.json(&m, &["inbox"]);
    let names: Vec<String> = h
        .mail
        .state
        .lock()
        .unwrap()
        .rules
        .iter()
        .map(|r| r["ruleName"].as_str().unwrap().to_string())
        .collect();
    assert!(
        names.contains(&"Cloudmail Screener: approved 1".to_string())
            && names.contains(&"Cloudmail Screener: approved 2".to_string()),
        "{names:?}"
    );
    let approved = h.mail.screen_list("approved");
    assert!(approved.len() > 700 && !approved.iter().any(|e| e.ends_with("@bounce.example")));
}

#[test]
fn icloud_threads_read_and_reply_like_the_web_app() {
    let decisions = Arc::new(Mutex::new(HashMap::new()));
    let m = mock(screening(decisions.clone()));
    let h = icloud_home("read", true, true);
    let id = id_of(&h.json(&m, &["inbox"]), "Lunch?");
    let v = h.json(&m, &["thread", "read", &id, "--html"]);
    let msgs = v["data"]["messages"].as_array().unwrap();
    assert_eq!(
        msgs.iter()
            .map(|m| m["outgoing"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        [false, true, false],
        "your reply from Sent Messages in between"
    );
    assert_eq!(msgs[2]["html"], "<p>See the <b>menu</b>.</p>");
    let att = &msgs[2]["attachments"][0];
    assert_eq!(
        (
            att["filename"].as_str(),
            att["mime_type"].as_str(),
            att["size"].as_i64()
        ),
        (Some("menu.pdf"), Some("application/pdf"), Some(13))
    );
    assert!(
        h.mail
            .log("/message/get")
            .iter()
            .all(|r| r.body["dontMarkAsRead"] == true),
        "reading never marks read"
    );
    assert!(!h.mail.seen("12"), "`thread read` leaves it unread");

    let o = h.run(&m, &["attachment", "save", att["id"].as_str().unwrap(), "-o", "-"]);
    assert_eq!(o.stdout, b"%PDF-1.4 fake", "{}", String::from_utf8_lossy(&o.stderr));
    let o = h.run(&m, &["raw", msgs[0]["id"].as_str().unwrap()]);
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("Text of Lunch?"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );

    let v = h.json(&m, &["reply", &id, "--no-quote", "-m", "Friday it is"]);
    assert_eq!(v["data"]["thread_id"], id.as_str());
    let st = h.mail.state.lock().unwrap();
    let d = &st.drafts[0];
    assert_eq!(
        d["from"], "Ann Example <ann@icloud.com>",
        "named by icloud-session's FullName, as Mail names you"
    );
    assert_eq!(d["to"], json!(["Bob Lee <bob@example.com>"]));
    assert_eq!(d["headerInReplyTo"], "<12.t-lunch@example.com>");
    assert_eq!(
        d["headerReferences"],
        "<10.t-lunch@example.com> <11.t-lunch@example.com> <12.t-lunch@example.com>"
    );
    assert_eq!(
        (d["subject"].as_str(), d["textBody"].as_str()),
        (Some("Re: Lunch?"), Some("Friday it is"))
    );
    assert_eq!(st.sent.len(), 1, "sent by draft/send of Drafts/<uid>");
    drop(st);
    let batch = requests(&m)
        .into_iter()
        .find(|r| r.path == "/api/senders/batch")
        .expect("whoever you write to is screened in");
    assert_eq!(
        (batch.body["status"].as_str(), batch.body["only_undecided"].as_bool()),
        (Some("approved"), Some(false))
    );

    let file = h.home.join("plan.txt");
    std::fs::write(&file, "the plan").unwrap();
    h.json(
        &m,
        &[
            "compose",
            "--from",
            "hi@ann.dev",
            "--to",
            "carol@z.com",
            "--bcc",
            "dave@w.com",
            "--subject",
            "Plan",
            "-m",
            "Attached.",
            "--attach",
            file.to_str().unwrap(),
        ],
    );
    let st = h.mail.state.lock().unwrap();
    let (q, bytes) = &st.uploads[0];
    assert_eq!(
        (q["X-name"].as_str(), q["X-type"].as_str(), bytes.as_slice()),
        ("plan.txt", "text/plain", &b"the plan"[..])
    );
    let d = &st.drafts[1];
    assert_eq!(d["from"], "Ann at Home <hi@ann.dev>");
    assert_eq!(
        (d["bcc"].clone(), d["attachments"][0]["guid"].clone()),
        (json!(["dave@w.com"]), json!("cachedpart:1"))
    );
    assert_eq!(st.sent.len(), 2);
}

#[test]
fn icloud_moves_and_marks() {
    let m = mock(screening(Arc::new(Mutex::new(HashMap::new()))));
    let h = icloud_home("moves", true, true);
    let id = id_of(&h.json(&m, &["inbox"]), "Lunch?");
    h.json(&m, &["thread", "markread", &id]);
    let flag = h.mail.log("/thread/flag");
    assert_eq!(
        (
            flag[0].body["method"].as_str(),
            flag[0].body["sessionHeaders"]["folder"].as_str()
        ),
        (Some("ADD"), Some("INBOX"))
    );
    assert!(h.mail.seen("12"));
    h.json(&m, &["thread", "unread", &id]);
    assert!(!h.mail.seen("12"));
    h.json(&m, &["thread", "archive", &id]);
    assert_eq!(
        (h.mail.folder_of("10"), h.mail.folder_of("12"), h.mail.folder_of("11")),
        ("Archive".into(), "Archive".into(), "Sent Messages".into()),
        "your reply stays in Sent"
    );
    let archived = id_of(&h.json(&m, &["archive"]), "Lunch?");
    h.json(&m, &["thread", "unarchive", &archived]);
    assert_eq!(h.mail.folder_of("12"), "INBOX");
    // Deleting moves it to iCloud's Trash, where it can be restored for 30 days.
    assert!(h.run(&m, &["thread", "delete", &id]).status.success());
    assert_eq!(h.mail.folder_of("12"), "Deleted Messages");
}

#[test]
fn a_failing_icloud_never_breaks_your_own_mail() {
    let m = mock(screening(Arc::new(Mutex::new(HashMap::new()))));
    let h = icloud_home("failing", true, true);
    let lunch = id_of(&h.json(&m, &["inbox"]), "Lunch?");
    let warning = |h: &IcloudHome| {
        let o = h.run(&m, &["inbox"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        let v = json_out(&o);
        assert_eq!(ids(&v), ["t_1", "t_2"]);
        v["meta"]["warnings"][0].clone()
    };
    h.mail.state.lock().unwrap().rotate_cookie = true;
    h.json(&m, &["inbox"]);
    assert!(
        h.session
            .lock()
            .unwrap()
            .merged
            .iter()
            .any(|c| c.starts_with("X-APPLE-WEBAUTH-TOKEN=rotated")),
        "rotated cookies go back to icloud-session"
    );

    h.session.lock().unwrap().keyring_locked = true;
    let w = warning(&h);
    assert_eq!(w["code"], "account_unavailable");
    assert!(w["message"].as_str().unwrap().contains("keyring"), "{w}");
    h.session.lock().unwrap().keyring_locked = false;

    h.mail.state.lock().unwrap().garbage = true;
    let w = warning(&h);
    assert!(w["message"].as_str().unwrap().contains("doesn't understand"), "{w}");
    h.mail.state.lock().unwrap().garbage = false;

    // Apple says the session ended, and icloud-session confirms it.
    {
        h.mail.state.lock().unwrap().status = Some(421);
        h.session.lock().unwrap().still_signed_in = false;
    }
    let w = warning(&h);
    assert_eq!(w["code"], "account_unauthorized");
    assert!(
        w["message"]
            .as_str()
            .unwrap()
            .contains("cloudmail account login icloud"),
        "{w}"
    );
    assert!(h.calls().contains(&"ReportSignInRequired".to_string()));
    let o = h.run(&m, &["thread", "read", &lunch]);
    assert_fails!(o, "auth", "{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn secrets_live_in_the_keyring() {
    let m = mock(default_handler);
    let h = icloud_home("keyring", false, true);
    let cfg = h.home.join("config/cloudmail/config.toml");
    std::fs::write(&cfg, format!("api_url = \"{}\"\napi_token = \"test-token\"\n", m.url)).unwrap();
    let no_env = [("CLOUDMAIL_API_URL", None), ("CLOUDMAIL_API_TOKEN", None)];
    let o = h.run_env(&m, &["inbox"], &no_env);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert_eq!(
        support::secret(&h.keyring, "api_token").as_deref(),
        Some("test-token"),
        "an older config's token moves to the keyring"
    );
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("api_token"));
    assert!(
        h.run_env(&m, &["inbox"], &no_env).status.success(),
        "and is read from there"
    );

    let o = h.run_env(&m, &["config", "set", "api-token", "rotated"], &no_env);
    assert!(o.status.success());
    assert_eq!(support::secret(&h.keyring, "api_token").as_deref(), Some("rotated"));
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("rotated"));

    // No Secret Service: a clear error, never a file.
    let lonely = support::Bus::start(&h.home.join("lonely-bus"));
    let o = h.run_env(
        &m,
        &["inbox"],
        &[
            no_env[0],
            no_env[1],
            ("DBUS_SESSION_BUS_ADDRESS", Some(&lonely.address)),
        ],
    );
    assert_fails!(o, "auth");
    let v = json_out(&o);
    assert_eq!(v["error"]["code"], "not_configured");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("keyring (Secret Service) isn't available"),
        "{v}"
    );
}

#[test]
fn search_refinements_reach_the_worker() {
    let m = mock(default_handler);
    let sources = temp_home("search-sources").join("sources.jsonl");
    let _ = std::fs::remove_file(&sources);
    let args = [
        "search",
        "invoice",
        "march",
        "--from",
        "Jane Doe",
        "--to",
        "me@example.org",
        "--subject",
        "invoice",
        "--exact",
        "find attached",
        "--any",
        "pdf scan",
        "--none",
        "draft",
        "--since",
        "1000",
        "--before",
        "2000",
        "--in",
        "sent",
        "--attachment",
        "calendar_invites",
        "--limit",
        "7",
    ];
    let o = cloudmail_env(&m, &args, None, &[("GHOST_SOURCES", Some(sources.to_str().unwrap()))]);
    let v = json_out(&o);
    assert_eq!(ids(&v), ["t_1"]);
    let asked = requests(&m)
        .into_iter()
        .find(|r| r.path.starts_with("/api/threads?"))
        .unwrap();
    assert_eq!(
        asked.path,
        "/api/threads?folder=all&limit=7&q=invoice%20march&from=Jane%20Doe&to=me%40example.org&subject=invoice&exact=find%20attached&any=pdf%20scan&none=draft&date_since=1000&date_before=2000&in=sent&attachment=calendar_invites"
    );
    assert_eq!(
        v["summary"],
        r#"1 thread matching "invoice march", from "Jane Doe", to "me@example.org", subject "invoice", exactly "find attached", any of "pdf scan", none of "draft", since 1000, before 2000, in sent, attachment calendar_invites"#
    );
    assert_eq!(v["meta"]["query"], "invoice march");
    assert_eq!(v["meta"]["refinements"]["in"], "sent");
    assert_eq!(v["meta"]["refinements"]["date_since"], "1000");
    // What a search printed is said where a harness asked, refined or not.
    let said = std::fs::read_to_string(&sources).unwrap();
    let line: Value = serde_json::from_str(said.lines().next().unwrap()).unwrap();
    assert_eq!(
        (said.lines().count(), &line["id"], &line["how"]),
        (1, &json!("t_1"), &json!("listed"))
    );

    // A refinement is enough to search by, and a named range is times to the worker.
    let v = json_out(&cloudmail(
        &m,
        &["search", "--date", "2025", "--attachment", "pdfs"],
        None,
    ));
    assert_eq!(v["summary"], "1 thread matching date 2025, attachment pdfs");
    let asked = requests(&m).last().unwrap().path.clone();
    assert!(
        !asked.contains("&q=") && asked.contains("&date_since=") && asked.contains("&date_before="),
        "{asked}"
    );
    let o = cloudmail(&m, &["search", "--date", "last_30_days", "--count"], None);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "1");
    assert!(!requests(&m).last().unwrap().path.contains("date_before"));
}

#[test]
fn search_refused_before_anything_is_asked() {
    let m = mock(default_handler);
    for args in [
        &["search"][..],
        &["search", "--date", "yesterday"],
        &["search", "--date", "2025", "--since", "5"],
        &["search", "x", "--in", "screener"],
        &["search", "x", "--attachment", "fonts"],
    ] {
        let o = cloudmail(&m, &[args, &["--json"]].concat(), None);
        assert_fails!(o, "usage", "{args:?}");
    }
    assert!(requests(&m).is_empty());
    let v = json_out(&cloudmail(&m, &["search", "--json"], None));
    assert!(v["error"]["hint"].as_str().unwrap().contains("--from"), "{v}");
}

#[test]
fn an_older_worker_says_it_needs_updating() {
    let m = mock(older_worker);
    // Words alone are asked for as they always were.
    let v = json_out(&cloudmail(&m, &["search", "invoice"], None));
    assert_eq!(ids(&v), ["t_1", "t_2"]);
    let o = cloudmail(&m, &["search", "invoice", "--from", "jane"], None);
    assert_fails!(o, "unavailable");
    let v = json_out(&o);
    let message = v["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("older than this cloudmail") && message.contains("--from"),
        "{v}"
    );
    assert!(message.contains("`cloudmail setup`"), "{v}");
    assert_eq!(v["error"]["code"], "worker_outdated");
    let v = json_out(&cloudmail(&m, &["search", "--date", "2025"], None));
    assert!(v["error"]["message"].as_str().unwrap().contains("--date"), "{v}");

    // With a linked account its mail is still found, and the summary says whose is missing.
    let h = hey_home("search-older-worker");
    let v = json_out(&h.run(&m, &["search", "numbers", "--from", "carol"], &[]));
    assert_eq!(ids(&v), ["hey:9001:7001", "hey:9010"]);
    let summary = v["summary"].as_str().unwrap();
    assert!(
        summary.contains("your own mail was not searched") && summary.contains("`cloudmail setup`"),
        "{v}"
    );
}

#[test]
fn hey_search_takes_the_refinements_as_its_own_flags() {
    let m = mock(default_handler);
    let h = hey_home("search-refined");
    let args = [
        "search",
        "numbers",
        "--from",
        "carol",
        "--to",
        "me",
        "--subject",
        "quarterly",
        "--exact",
        "the numbers",
        "--any",
        "a b",
        "--none",
        "c",
        "--date",
        "last_30_days",
        "--in",
        "archive",
        "--attachment",
        "zip_files",
    ];
    let v = json_out(&h.run(&m, &args, &[]));
    assert!(ids(&v).contains(&"hey:9001:7001".to_string()), "{v}");
    assert!(
        h.calls().iter().any(|c| c
            == "search numbers --from carol --to me --subject quarterly --exact the numbers --any a b --none c --date last_30_days --in papertrail --attachment zip_files"),
        "{:?}",
        h.calls()
    );
    assert!(v["meta"].get("notes").is_none(), "{v}");

    // HEY has no Sent box: it is not searched, and the summary says so.
    let before = h.calls().len();
    let v = json_out(&h.run(&m, &["search", "numbers", "--in", "sent"], &[]));
    assert_eq!(ids(&v), ["t_1"]);
    assert!(!h.calls()[before..].iter().any(|c| c.starts_with("search")));
    assert!(
        v["summary"]
            .as_str()
            .unwrap()
            .ends_with("; HEY has no sent folder, so it was not searched"),
        "{v}"
    );
    assert_eq!(v["meta"]["notes"].as_array().unwrap().len(), 1);

    // Times HEY has no range for are held to the hits' own messages here, and that is said.
    let v = json_out(&h.run(&m, &["search", "numbers", "--since", "1767225600000"], &[]));
    assert_eq!(ids(&v), ["hey:9001:7001", "t_1"], "the hit of 2025 is left out");
    assert!(h.calls().last().unwrap() == "search numbers", "{:?}", h.calls());
    assert!(
        v["summary"]
            .as_str()
            .unwrap()
            .contains("HEY searches by named date ranges only"),
        "{v}"
    );
    let v = json_out(&h.run(&m, &["search", "numbers", "--date", "2025"], &[]));
    assert!(ids(&v).contains(&"hey:9010".to_string()), "{v}");
    assert!(h.calls().last().unwrap() == "search numbers --date 2025");
}

#[test]
fn gmail_search_refinements_are_gmail_operators() {
    let m = mock(default_handler);
    let h = gmail_home("search-refined", GMAIL, true);
    let args = [
        "search",
        "trip",
        "--from",
        "Ana Alvarez",
        "--to",
        "sam",
        "--subject",
        "old (notes)",
        "--exact",
        "last year",
        "--any",
        "a b",
        "--none",
        "x y",
        "--since",
        "5000",
        "--before",
        "9000",
        "--attachment",
        "pdfs",
        "--in",
        "sent",
    ];
    let v = json_out(&h.run(&m, &args, &[]));
    assert!(ids(&v).contains(&"gmail:t-a5".to_string()), "{v}");
    let call = h
        .calls()
        .into_iter()
        .find(|c| c.contains("threads list") && c.contains("from:"))
        .unwrap();
    assert!(
        call.contains(
            r#""q":"trip from:(Ana Alvarez) to:(sam) subject:(old notes) \"last year\" {a b} -x -y after:5 before:10 has:attachment filename:pdf""#
        ),
        "{call}"
    );
    assert!(call.contains(r#""labelIds":["SENT"]"#), "{call}");

    h.run(&m, &["search", "--attachment", "spreadsheets", "--in", "archive"], &[]);
    let call = h.calls().into_iter().rfind(|c| c.contains("threads list")).unwrap();
    assert!(
        call.contains(r#""q":"-in:inbox -in:sent -in:draft -in:chats has:attachment {filename:xls filename:xlsx filename:ods filename:csv filename:numbers}""#),
        "{call}"
    );
}

#[test]
fn icloud_search_asks_a_field_at_a_time() {
    let decisions = Arc::new(Mutex::new(HashMap::new()));
    let m = mock(screening(decisions));
    let h = icloud_home("search-refined", true, true);
    let found = |args: &[&str]| {
        let v = h.json(&m, &[&["search"], args].concat());
        let mut list: Vec<String> = v["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["account"] == "icloud")
            .map(|t| {
                format!(
                    "{} in {}",
                    t["subject"].as_str().unwrap(),
                    t["folder"].as_str().unwrap()
                )
            })
            .collect();
        list.sort();
        (list, v)
    };
    let asked = |from: usize| -> Vec<(String, String, String)> {
        h.mail.log("/mailws2/v1/thread/search")[from..]
            .iter()
            .filter_map(|r| {
                Some((
                    r.body["sessionHeaders"]["folder"].as_str()?.to_string(),
                    r.body["searchType"].as_str()?.to_string(),
                    r.body["searchText"].as_str()?.to_string(),
                ))
            })
            .collect()
    };

    // A sender and words in the subject: a request each, and a thread both found.
    let start = h.mail.log("/mailws2/v1/thread/search").len();
    let (list, _) = found(&["--from", "shop", "--subject", "receipt"]);
    assert_eq!(list, ["Your receipt in archive"]);
    let requests = asked(start);
    assert!(
        requests.contains(&("Archive".into(), "from".into(), "shop".into())),
        "{requests:?}"
    );
    assert!(
        requests.contains(&("Archive".into(), "subject".into(), "receipt".into())),
        "{requests:?}"
    );
    assert_eq!(found(&["--from", "bob", "--subject", "receipt"]).0, [] as [&str; 0]);

    // A recipient, in one mailbox.
    let start = h.mail.log("/mailws2/v1/thread/search").len();
    assert_eq!(found(&["--to", "bob", "--in", "sent"]).0, ["Lunch? in sent"]);
    assert_eq!(
        asked(start),
        [("Sent Messages".to_string(), "recipient".to_string(), "bob".to_string())]
    );

    // One of several words, less what other words find.
    assert_eq!(
        found(&["--any", "news receipt"]).0,
        ["Weekly news in inbox", "Your receipt in archive"]
    );
    assert_eq!(
        found(&["--any", "news receipt", "--none", "weekly"]).0,
        ["Your receipt in archive"]
    );

    // The kind of a file is read from the thread's parts; a time is the service's own.
    let read = h.mail.log("/mailws2/v1/thread/get").len();
    assert_eq!(
        found(&["lunch", "--attachment", "pdfs", "--in", "inbox"]).0,
        ["Lunch? in inbox"]
    );
    assert!(h.mail.log("/mailws2/v1/thread/get").len() > read);
    assert_eq!(
        found(&["lunch", "--attachment", "images", "--in", "inbox"]).0,
        [] as [&str; 0]
    );
    assert_eq!(found(&["--attachment", "any", "--in", "inbox"]).0, ["Lunch? in inbox"]);
    let (list, v) = found(&[
        "--in",
        "archive",
        "--since",
        &(T0 - 2 * HOUR).to_string(),
        "--before",
        &T0.to_string(),
    ]);
    assert_eq!(list, ["Your receipt in archive"]);
    let last = h.mail.log("/mailws2/v1/thread/search").pop().unwrap();
    assert_eq!(
        (last.body["since"].as_i64(), last.body["before"].as_i64()),
        (Some(T0 - 2 * HOUR), Some(T0))
    );
    assert!(v["meta"].get("notes").is_none(), "{v}");
    // What the service cannot hold to is said.
    let (_, v) = found(&["--exact", "weekly news"]);
    assert!(
        v["summary"]
            .as_str()
            .unwrap()
            .contains("iCloud Mail finds the words of --exact in any order"),
        "{v}"
    );
}

#[test]
fn markdown_is_a_table_for_a_list_and_a_document_for_a_thread() {
    let m = mock(default_handler);
    for args in [&["inbox", "--markdown"][..], &["search", "x", "--markdown"]] {
        let o = cloudmail(&m, args, None);
        assert!(o.status.success());
        let out = String::from_utf8_lossy(&o.stdout).to_string();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "| ID | From | Subject | Folder | Date |", "{out}");
        assert_eq!(lines[1], "|---|---|---|---|---|");
        assert!(
            lines[2].starts_with("| `t_1` | Joe | **Subject t\\_1** | inbox | "),
            "{out}"
        );
        assert_eq!(lines.len(), 4, "{out}");
    }
    let o = cloudmail(&m, &["thread", "read", "t_1", "--markdown"], None);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        out.starts_with("# Subject t\\_1\n\n`t_1`\n\n## Joe \\<joe@x.com\\>\n\n"),
        "{out}"
    );
    assert!(out.contains("**Sender not verified"), "{out}");
    assert!(out.contains("- Attachment: menu card.pdf (4 B) `a_1`\n"), "{out}");
    assert!(out.trim_end().ends_with("Where is it?"), "{out}");
    // A command with neither prints what it prints for people.
    let o = cloudmail(&m, &["thread", "archive", "t_1", "--markdown"], None);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "1 thread archived");
}

// ---------- drafts ----------

/// The default worker, keeping drafts as a current worker does.
fn drafts_worker() -> impl Fn(&Req) -> (u16, Vec<u8>, &'static str) + Send + Sync + 'static {
    let kept: Arc<Mutex<(usize, Vec<Value>)>> = Default::default();
    move |req: &Req| {
        let p = req.path.as_str();
        if p != "/api/drafts" && !p.starts_with("/api/drafts/") {
            return default_handler(req);
        }
        let people = |v: &Value| -> Value {
            v.as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|a| match a.split_once(" <") {
                    Some((name, email)) => json!({ "name": name, "email": email.trim_end_matches('>') }),
                    None => json!({ "name": "", "email": a }),
                })
                .collect()
        };
        let files = |v: &Value, n: &mut usize| -> Vec<Value> {
            v.as_array()
                .into_iter()
                .flatten()
                .map(|a| {
                    *n += 1;
                    let content = a["content"].as_str().unwrap_or("");
                    let size = content.len() / 4 * 3 - content.bytes().rev().take_while(|b| *b == b'=').count();
                    json!({ "id": format!("da_{n}"), "filename": a["filename"], "mime_type": a["mime_type"], "size": size, "inline": false })
                })
                .collect()
        };
        let missing = (404, br#"{"error":"draft not found"}"#.to_vec(), "application/json");
        let mut kept = kept.lock().unwrap();
        let (n, drafts) = &mut *kept;
        match (req.method.as_str(), p) {
            ("GET", "/api/drafts") => ok(json!({ "drafts": drafts })),
            ("POST", "/api/drafts") => {
                *n += 1;
                let b = &req.body;
                let at = 1_790_000_000_000i64 + *n as i64;
                let draft = json!({
                    "id": format!("d_{n}"), "from": b["from"].as_str().unwrap_or(""), "to": people(&b["to"]), "cc": people(&b["cc"]),
                    "bcc": people(&b["bcc"]), "subject": b["subject"], "text": b["text"], "reply_to_message_id": b["reply_to_message_id"],
                    "thread_id": if b["reply_to_message_id"].is_string() { json!("t_1") } else { Value::Null },
                    "attachments": files(&b["attachments"], n), "updated_at": at,
                });
                drafts.insert(0, draft.clone());
                ok(json!({ "ok": true, "draft": draft }))
            }
            (method, _) => {
                let rest = &p["/api/drafts/".len()..];
                let (id, send) = rest.strip_suffix("/send").map_or((rest, false), |id| (id, true));
                let Some(at) = drafts.iter().position(|d| d["id"] == id) else {
                    return missing;
                };
                match (method, send) {
                    ("POST", true) => {
                        drafts.remove(at);
                        ok(json!({ "ok": true, "thread_id": "t_sent", "message": null }))
                    }
                    ("GET", false) => ok(json!({ "draft": drafts[at] })),
                    ("DELETE", false) => {
                        drafts.remove(at);
                        ok(json!({ "ok": true }))
                    }
                    ("PATCH", false) => {
                        let b = &req.body;
                        let added = files(&b["attachments"], n);
                        let d = &mut drafts[at];
                        for name in ["to", "cc", "bcc"] {
                            if !b[name].is_null() {
                                d[name] = people(&b[name]);
                            }
                        }
                        for name in ["from", "subject", "text"] {
                            if !b[name].is_null() {
                                d[name] = b[name].clone();
                            }
                        }
                        let mut now: Vec<Value> = d["attachments"].as_array().cloned().unwrap_or_default();
                        if let Some(keep) = b["keep_attachments"].as_array() {
                            now.retain(|f| keep.contains(&f["id"]));
                        }
                        now.extend(added);
                        d["attachments"] = json!(now);
                        ok(json!({ "ok": true, "draft": d }))
                    }
                    _ => missing,
                }
            }
        }
    }
}

/// Every ID a command says it showed (`GHOST_SOURCES`) is one `cloudmail open <id>` takes: a thread's opens in the
/// window and a draft's in the composer, the worker's and each linked account's. Ghost's bar runs exactly that for
/// the card of a line.
#[test]
fn every_id_a_command_says_is_one_open_takes() {
    let m = mock(drafts_worker());
    let h = gmail_home(
        "open-said",
        "poll_seconds = 60\n\n[accounts.gmail]\n\n[accounts.hey]\n",
        true,
    );
    let sources = h.home.join("sources.jsonl");
    let _ = std::fs::remove_file(&sources);
    let (app, started) = (h.home.join("cloudmail-gtk"), h.home.join("args"));
    std::fs::write(
        &app,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", started.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = [
        ("GHOST_SOURCES", sources.to_str().unwrap()),
        ("CLOUDMAIL_APP", app.to_str().unwrap()),
    ];
    // A draft kept in the worker and one in Gmail, beside those the stand-in HEY has.
    for from in ["me@example.org", "me@gmail.example"] {
        let o = h.run(
            &m,
            &["draft", "create", "--to", "al@b.com", "--from", from, "-m", "Soon."],
            &[],
        );
        assert!(o.status.success(), "{from}: {}", String::from_utf8_lossy(&o.stderr));
    }
    for shown in [&["inbox"][..], &["archive"], &["sent"], &["draft", "list"]] {
        let o = h.run(&m, shown, &env);
        assert!(o.status.success(), "{shown:?}: {}", String::from_utf8_lossy(&o.stderr));
    }
    let ids: Vec<String> = said(&sources)
        .iter()
        .map(|line| line["id"].as_str().unwrap().to_string())
        .collect();
    for kind in ["t_", "gmail:", "hey:", "d_", "gmail:draft:", "hey:draft:"] {
        assert!(ids.iter().any(|id| id.starts_with(kind)), "no {kind} among {ids:?}");
    }
    for id in &ids {
        let _ = std::fs::remove_file(&started);
        let o = h.run(&m, &["open", id], &env);
        assert_eq!(o.status.code(), Some(0), "{id}: {}", String::from_utf8_lossy(&o.stderr));
        let draft = id.starts_with("d_") || id.split(':').nth(1) == Some("draft");
        let link = format!(
            "cloudmail:{}/{}\n",
            if draft { "draft" } else { "thread" },
            id.replace(':', "%3A")
        );
        assert_eq!(std::fs::read_to_string(&started).unwrap(), link, "{id}");
    }
}

/// What a command said it showed, where `GHOST_SOURCES` named a file.
fn said(file: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn a_draft_is_written_shown_changed_and_sent_only_when_asked() {
    let m = mock(drafts_worker());
    let files = attachment_files("drafts");
    let (pdf, notes) = (path_arg(&files, "report.pdf"), path_arg(&files, "notes.txt"));
    let sources = temp_home("drafts-sources").join("sources.jsonl");
    let _ = std::fs::remove_file(&sources);
    let env = [("GHOST_SOURCES", sources.to_str())];
    let run = |args: &[&str]| cloudmail_env(&m, args, None, &env);
    let last = |method: &str| requests(&m).into_iter().rfind(|r| r.method == method).unwrap();

    // Written with compose's flags, and kept: nothing is sent.
    let o = run(&[
        "draft",
        "create",
        "--to",
        "Al <al@b.com>",
        "--subject",
        "Plan",
        "-m",
        "First go.",
        "--attach",
        &pdf,
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json_out(&o);
    assert_eq!(v["data"]["id"], "d_1");
    assert_eq!(
        v["summary"],
        "Draft saved, not sent: \"Plan\" to Al with 1 attachment (d_1)"
    );
    assert!(
        v["breadcrumbs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["command"] == "cloudmail draft send d_1")
    );
    let made = last("POST");
    assert_eq!(made.path, "/api/drafts");
    assert_eq!(made.body["to"], json!(["Al <al@b.com>"]));
    assert_eq!(
        made.body["attachments"],
        json!([{ "filename": "report.pdf", "mime_type": "application/pdf", "content": "JVBERgD/EA==" }])
    );
    assert!(
        said(&sources).is_empty(),
        "writing a draft shows nothing of the owner's"
    );

    // Listed with its first words, and said as listed.
    let v = json_out(&run(&["draft", "list"]));
    assert_eq!(ids(&v), ["d_1"]);
    assert_eq!(v["summary"], "1 draft");
    assert_eq!(v["data"][0]["snippet"], "First go.");
    assert!(v["data"][0].get("text").is_none(), "a listing carries no whole text");
    assert_eq!(
        said(&sources),
        [
            json!({ "app": "cloudmail", "id": "d_1", "how": "listed", "title": "Plan", "from": "Draft to Al", "at": 1_790_000_000_001i64, "text": "First go." })
        ]
    );
    assert_eq!(
        String::from_utf8_lossy(&run(&["draft", "list", "--ids-only"]).stdout),
        "d_1\n"
    );
    assert_eq!(
        String::from_utf8_lossy(&run(&["draft", "list", "--count"]).stdout),
        "1\n"
    );

    // Shown whole, with its file, and said as read.
    let v = json_out(&run(&["draft", "show", "d_1"]));
    assert_eq!(v["data"]["text"], "First go.");
    assert_eq!(v["data"]["to"], json!([{ "name": "Al", "email": "al@b.com" }]));
    assert_eq!(v["data"]["attachments"][0]["filename"], "report.pdf");
    assert_eq!(v["data"]["attachments"][0]["size"], 7);
    let lines = said(&sources);
    assert_eq!(
        (
            lines.last().unwrap()["how"].as_str(),
            lines.last().unwrap()["id"].as_str()
        ),
        (Some("read"), Some("d_1"))
    );
    let styled = run(&["draft", "show", "d_1", "--styled"]);
    let text = String::from_utf8_lossy(&styled.stdout);
    assert!(
        text.contains("To: Al <al@b.com>") && text.contains("First go.") && text.contains("📎 report.pdf"),
        "{text}"
    );

    // A change names what changes, and nothing else is sent to the worker.
    let o = run(&["draft", "edit", "d_1", "--subject", "Plan B"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(last("PATCH").body, json!({ "subject": "Plan B" }));
    let v = json_out(&o);
    assert_eq!(v["data"]["to"][0]["email"], "al@b.com", "the recipients stay");
    assert_eq!(v["data"]["attachments"][0]["filename"], "report.pdf", "and the file");
    let o = run(&[
        "draft",
        "edit",
        "d_1",
        "--to",
        "",
        "-m",
        "Second go.",
        "--detach",
        "report.pdf",
        "--attach",
        &notes,
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(
        last("PATCH").body,
        json!({ "to": [], "text": "Second go.", "keep_attachments": [], "attachments": [{ "filename": "notes.txt", "mime_type": "text/plain", "content": "Zmlyc3Q=" }] })
    );
    let patches = requests(&m).iter().filter(|r| r.method == "PATCH").count();
    assert_fails!(run(&["draft", "edit", "d_1"]), "usage");
    let o = run(&["draft", "edit", "d_1", "--detach", "nope.pdf"]);
    assert_fails!(o, "usage");
    assert!(json_out(&o)["error"]["hint"].as_str().unwrap().contains("notes.txt"));
    assert_eq!(requests(&m).iter().filter(|r| r.method == "PATCH").count(), patches);

    // Sent only by `draft send`, and not while nobody is named.
    let o = run(&["draft", "send", "d_1"]);
    assert_fails!(o, "usage");
    let v = json_out(&o);
    assert!(v["error"]["message"].as_str().unwrap().contains("no recipient"), "{v}");
    assert!(
        v["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("cloudmail draft edit d_1 --to"),
        "{v}"
    );
    assert!(run(&["draft", "edit", "d_1", "--to", "al@b.com"]).status.success());
    assert!(
        !requests(&m)
            .iter()
            .any(|r| r.path.ends_with("/send") || r.path == "/api/send")
    );
    let o = run(&["draft", "send", "d_1"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json_out(&o);
    assert_eq!(v["summary"], "Sent draft d_1");
    assert_eq!(v["data"]["thread_id"], "t_sent");
    assert_eq!(last("POST").path, "/api/drafts/d_1/send");
    assert!(!requests(&m).iter().any(|r| r.path == "/api/send"));
    let o = run(&["draft", "show", "d_1"]);
    assert_fails!(o, "not_found");
    assert_eq!(json_out(&o)["error"]["message"], "no draft d_1");
    assert_fails!(run(&["draft", "send", "d_1"]), "not_found");

    // A reply's draft is addressed, quoted and threaded as `reply` does it.
    let o = run(&["draft", "create", "--reply-to", "t_1", "-m", "Thursday works."]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let made = last("POST");
    assert_eq!(made.path, "/api/drafts");
    assert_eq!(made.body["reply_to_message_id"], "m_1");
    assert_eq!(made.body["to"], json!(["Joe <joe@x.com>"]));
    assert_eq!(made.body["subject"], "Re: Order");
    assert_eq!(made.body["from"], "support@example.org");
    let text = made.body["text"].as_str().unwrap();
    assert!(
        text.starts_with("Thursday works.\n\nOn ") && text.contains("> Where is"),
        "{text}"
    );
    let reply = json_out(&o);
    assert_eq!(reply["data"]["thread_id"], "t_1");
    let reply = reply["data"]["id"].as_str().unwrap();
    assert_fails!(run(&["draft", "create", "--all", "-m", "x"]), "usage");
    assert_fails!(run(&["draft", "create", "--to", "a@b.com", "-m", " "]), "usage");

    // Deleting asks first, and says which draft isn't there.
    let o = run(&["draft", "delete", reply]);
    assert_fails!(o, "usage");
    assert_eq!(json_out(&o)["error"]["code"], "confirmation_required");
    let v = json_out(&run(&["draft", "delete", reply, "--yes"]));
    assert_eq!(v["summary"], "1 draft deleted");
    assert_fails!(run(&["draft", "delete", reply, "--yes"]), "not_found");
    assert_eq!(json_out(&run(&["draft", "list"]))["summary"], "0 drafts");
}

#[test]
fn an_older_worker_says_it_keeps_no_drafts() {
    // The worker from before drafts answers every /api/drafts path with a plain 404.
    let m = mock(default_handler);
    for args in [
        &["draft", "list"][..],
        &["draft", "create", "--to", "a@b.com", "--subject", "Hi", "-m", "Hello"],
        &["draft", "show", "d_1"],
        &["draft", "edit", "d_1", "--subject", "Hi"],
        &["draft", "send", "d_1"],
        &["draft", "delete", "d_1", "--yes"],
    ] {
        let o = cloudmail(&m, args, None);
        assert_fails!(o, "unavailable", "{args:?}");
        let v = json_out(&o);
        assert_eq!(v["error"]["code"], "worker_outdated", "{args:?}: {v}");
        let message = v["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("older than this cloudmail") && message.contains("`cloudmail setup`"),
            "{v}"
        );
    }
    assert!(!requests(&m).iter().any(|r| r.path == "/api/send"));

    // A linked account's drafts are still listed, with whose are missing and how to get them.
    let h = hey_home("drafts-older-worker");
    let v = json_out(&h.run(&m, &["draft", "list"], &[]));
    assert_eq!(ids(&v), ["hey:draft:4101", "hey:draft:4102"]);
    let warning = &v["meta"]["warnings"][0];
    assert_eq!(warning["code"], "worker_outdated", "{v}");
}

/// Only the old worker's own answer, a plain "not found", says the worker is old. A current worker's other 404s on
/// these paths are what they say they are.
#[test]
fn a_current_worker_s_not_found_is_not_an_older_worker() {
    let m = mock(|req: &Req| {
        let p = req.path.as_str();
        let json = "application/json";
        if p == "/api/drafts" && req.method == "POST" {
            (404, br#"{"error":"reply_to_message_id not found"}"#.to_vec(), json)
        } else if p.starts_with("/api/drafts/") {
            (404, br#"{"error":"draft not found"}"#.to_vec(), json)
        } else {
            default_handler(req)
        }
    });
    for args in [
        &["draft", "show", "hey:draft:5"][..],
        &["draft", "show", "my draft"],
        &["draft", "edit", "d_abc.", "--subject", "Hi"],
        &["draft", "send", "d_gone"],
        &["draft", "delete", "gmial:draft:r-1", "--yes"],
        &["draft", "create", "--to", "a@b.com", "--subject", "Hi", "-m", "Hello"],
    ] {
        let o = cloudmail(&m, args, None);
        assert_fails!(o, "not_found", "{args:?}");
        let v = json_out(&o);
        assert_ne!(v["error"]["code"], "worker_outdated", "{args:?}: {v}");
        assert!(
            !v["error"]["message"].as_str().unwrap().contains("cloudmail setup"),
            "{v}"
        );
    }
}

#[test]
fn hey_drafts_are_hey_s_own() {
    let m = mock(drafts_worker());
    let h = hey_home("drafts");
    let files = attachment_files("hey-drafts");
    let _ = std::fs::remove_file(h.home.join("hey.log.attached"));

    // From a HEY address the draft is saved by `hey compose --draft`, with its files; nothing is sent.
    let o = h.run(
        &m,
        &[
            "draft",
            "create",
            "--from",
            "me@hey.example",
            "--to",
            "Carol <carol@example.net>",
            "--cc",
            "joe@x.com",
            "--subject",
            "Lunch?",
            "-m",
            "Tuesday at noon?",
            "--attach",
            &path_arg(&files, "notes.txt"),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let calls = h.calls();
    let saved = calls.iter().find(|c| c.starts_with("compose ")).unwrap();
    assert!(
        saved.starts_with("compose --to carol@example.net --subject Lunch? --cc joe@x.com --from me@hey.example --draft --message-html <div>Tuesday at noon?</div> --attach "),
        "{saved}"
    );
    let attached = std::fs::read_to_string(h.home.join("hey.log.attached")).unwrap();
    assert!(attached.starts_with("notes.txt\t700\t600\tZmlyc3Q="), "{attached}");
    assert!(
        !requests(&m).iter().any(|r| r.method == "POST"),
        "the worker keeps none of it"
    );
    // The answer is the draft as HEY has it: its Markdown read back as the plain text it is.
    let v = json_out(&o);
    assert_eq!(v["data"]["id"], "hey:draft:4101");
    assert_eq!(v["data"]["account"], "hey");
    assert_eq!(
        v["data"]["text"],
        "Tuesday at noon?\nBring the *menu* & the map.\n\nSam"
    );
    assert_eq!(v["data"]["to"], json!([{ "name": null, "email": "carol@example.net" }]));
    // HEY's CLI reads no files back: the answer to the save names them from what was saved.
    assert_eq!(v["data"]["attachments"][0]["filename"], "notes.txt", "{v}");
    assert_eq!(v["data"]["cc"][0]["email"], "joe@x.com");

    // A draft needs nobody and no subject yet; `hey compose` wants a subject all the same.
    let o = h.run(
        &m,
        &["draft", "create", "--from", "me@hey.example", "-m", "Half a thought."],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        h.calls().iter().any(|c| c
            == "compose --subject (no subject) --from me@hey.example --draft --message-html <div>Half a thought.</div>"),
        "{:?}",
        h.calls()
    );

    // A reply to a HEY thread is drafted by `hey reply --draft`.
    let o = h.run(
        &m,
        &[
            "draft",
            "create",
            "--reply-to",
            "hey:9001:7001",
            "--no-quote",
            "-m",
            "Looks right to me.",
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        h.calls().iter().any(|c| c
            == "reply 9001 --replace-recipients --to carol@example.net --draft --message-html <div>Looks right to me.</div>"),
        "{:?}",
        h.calls()
    );
    assert_eq!(json_out(&o)["data"]["id"], "hey:draft:4102");

    // Listed beside the worker's own, newest first.
    assert!(
        h.run(
            &m,
            &["draft", "create", "--to", "a@b.com", "--subject", "Mine", "-m", "x"],
            &[]
        )
        .status
        .success()
    );
    let v = json_out(&h.run(&m, &["draft", "list"], &[]));
    assert_eq!(ids(&v), ["hey:draft:4101", "hey:draft:4102", "d_1"]);
    assert_eq!(v["data"][0]["to"][0]["email"], "carol@example.net");
    assert_eq!(v["data"][0]["snippet"], "Tuesday at noon?");

    // A change is `hey draft edit` with only what was named; its files can't be changed there.
    let o = h.run(
        &m,
        &[
            "draft",
            "edit",
            "hey:draft:4101",
            "--subject",
            "Lunch on Thursday?",
            "--cc",
            "",
            "-m",
            "Thursday?\nAt noon.",
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        h.calls().iter().any(|c| c
            == "draft edit 4101 --subject Lunch on Thursday? --cc  --message-html <div>Thursday?<br>At noon.</div>"),
        "{:?}",
        h.calls()
    );
    let o = h.run(
        &m,
        &[
            "draft",
            "edit",
            "hey:draft:4101",
            "--attach",
            &path_arg(&files, "notes.txt"),
        ],
        &[],
    );
    assert_fails!(o, "usage");
    assert!(
        json_out(&o)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot change a draft's files")
    );

    // Sent by `hey draft send`, and only then; one without a recipient is refused before HEY is asked.
    assert!(!h.calls().iter().any(|c| c.starts_with("draft send")));
    let o = h.run(&m, &["draft", "send", "hey:draft:4103"], &[]);
    assert_fails!(o, "usage");
    assert!(!h.calls().iter().any(|c| c.starts_with("draft send")));
    let v = json_out(&h.run(&m, &["draft", "send", "hey:draft:4101"], &[]));
    assert_eq!(v["data"]["thread_id"], "hey:9050");
    assert!(h.calls().iter().any(|c| c == "draft send 4101"));
    assert_fails!(h.run(&m, &["draft", "show", "hey:draft:4999"], &[]), "not_found");
    assert!(
        h.run(&m, &["draft", "delete", "hey:draft:4102", "--yes"], &[])
            .status
            .success()
    );
    assert!(h.calls().iter().any(|c| c == "draft delete 4102"));
}

#[test]
fn gmail_drafts_are_gmail_s_own() {
    let m = mock(drafts_worker());
    let h = gmail_home("drafts", GMAIL, true);
    let _ = std::fs::remove_file(h.gws_dir().join("fake-drafts.json"));
    let files = attachment_files("gmail-drafts");

    // From a Gmail address the draft goes into Gmail's Drafts, whole, as an upload.
    let o = h.run(
        &m,
        &[
            "draft",
            "create",
            "--from",
            "me@gmail.example",
            "--to",
            "Lee <lee@example.org>",
            "--subject",
            "Report",
            "-m",
            "First go.",
            "--attach",
            &path_arg(&files, "report.pdf"),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json_out(&o);
    assert_eq!(v["data"]["id"], "gmail:draft:r-1");
    assert_eq!(v["data"]["account"], "gmail");
    let call = h
        .calls()
        .into_iter()
        .find(|c| c.starts_with("gmail users drafts create"))
        .unwrap();
    assert!(
        call.contains("--upload .outgoing-") && call.ends_with("--upload-content-type message/rfc822"),
        "{call}"
    );
    assert!(
        !h.calls().iter().any(|c| c.contains("messages send")),
        "nothing is sent"
    );
    assert!(
        !requests(&m).iter().any(|r| r.method == "POST"),
        "the worker keeps none of it"
    );
    assert!(h.sent().is_empty());

    // Shown as Gmail has it: recipients, text and the file, which can be saved.
    let v = json_out(&h.run(&m, &["draft", "show", "gmail:draft:r-1"], &[]));
    let d = &v["data"];
    assert_eq!(d["subject"], "Report");
    assert_eq!(d["text"].as_str().unwrap().trim_end(), "First go.");
    assert_eq!(d["to"], json!([{ "name": "Lee", "email": "lee@example.org" }]));
    assert_eq!(d["thread_id"], Value::Null, "a new message answers no thread");
    let file = &d["attachments"][0];
    assert_eq!(
        (
            file["filename"].as_str(),
            file["mime_type"].as_str(),
            file["size"].as_i64()
        ),
        (Some("report.pdf"), Some("application/pdf"), Some(7))
    );
    let out = h.home.join("saved.pdf");
    let o = h.run(
        &m,
        &[
            "attachment",
            "save",
            file["id"].as_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(std::fs::read(&out).unwrap(), [0x25, 0x50, 0x44, 0x46, 0x00, 0xff, 0x10]);

    // A change keeps what it does not name, the file included: Gmail takes the draft whole again.
    let o = h.run(
        &m,
        &[
            "draft",
            "edit",
            "gmail:draft:r-1",
            "--subject",
            "Report, final",
            "--attach",
            &path_arg(&files, "notes.txt"),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(h.calls().iter().any(|c| c.starts_with("gmail users drafts update")));
    let v = json_out(&h.run(&m, &["draft", "show", "gmail:draft:r-1"], &[]));
    let d = &v["data"];
    assert_eq!(d["subject"], "Report, final");
    assert_eq!(d["text"].as_str().unwrap().trim_end(), "First go.");
    assert_eq!(d["to"][0]["email"], "lee@example.org");
    let names: Vec<&str> = d["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["filename"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["report.pdf", "notes.txt"]);
    let o = h.run(&m, &["draft", "edit", "gmail:draft:r-1", "--detach", "report.pdf"], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(json_out(&o)["data"]["attachments"].as_array().unwrap().len(), 1);

    // A reply's draft joins the thread it answers and carries its headers.
    let o = h.run(
        &m,
        &["draft", "create", "--reply-to", "gmail:t-a1", "-m", "Thursday works."],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json_out(&o);
    assert_eq!(v["data"]["id"], "gmail:draft:r-4");
    assert_eq!(v["data"]["thread_id"], "gmail:t-a1");
    let call = h
        .calls()
        .into_iter()
        .rfind(|c| c.starts_with("gmail users drafts create"))
        .unwrap();
    assert!(call.contains(r#"--json {"message":{"threadId":"t-a1"}}"#), "{call}");
    // Its threading outlives a change.
    let o = h.run(&m, &["draft", "edit", "gmail:draft:r-4", "-m", "Friday, then."], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(json_out(&o)["data"]["thread_id"], "gmail:t-a1");

    // Listed newest first beside the worker's; Gmail's own drafts never show as mail in a thread.
    let v = json_out(&h.run(&m, &["draft", "list"], &[]));
    assert_eq!(ids(&v), ["gmail:draft:r-4", "gmail:draft:r-1"]);

    // Sent by `drafts send`, as it then stands, files and all; then it is a draft no more.
    assert!(h.sent().is_empty());
    let v = json_out(&h.run(&m, &["draft", "send", "gmail:draft:r-1"], &[]));
    assert_eq!(v["summary"], "Sent draft gmail:draft:r-1");
    let call = h
        .calls()
        .into_iter()
        .find(|c| c.starts_with("gmail users drafts send"))
        .unwrap();
    assert!(call.contains(r#"--json {"id":"r-1"}"#), "{call}");
    let sent = h.sent();
    assert!(
        sent.contains("Subject: Report, final") && sent.contains("To: Lee <lee@example.org>"),
        "{sent}"
    );
    assert!(
        sent.contains("filename=\"notes.txt\"") && !sent.contains("report.pdf"),
        "{sent}"
    );
    assert_fails!(h.run(&m, &["draft", "show", "gmail:draft:r-1"], &[]), "not_found");
    assert_fails!(h.run(&m, &["draft", "send", "gmail:draft:r-1"], &[]), "not_found");
    assert!(
        h.run(&m, &["draft", "delete", "gmail:draft:r-4", "--yes"], &[])
            .status
            .success()
    );
    assert_eq!(json_out(&h.run(&m, &["draft", "list"], &[]))["summary"], "0 drafts");
    assert!(!h.calls().iter().any(|c| c.contains("messages send")));
}

/// A draft written in Gmail's own app is HTML. Gmail takes a changed draft whole, so a change that gives no new text
/// puts the formatted text back beside the plain one; a new text is plain. One that shows a picture in its text is
/// not changed here at all, since the picture would be dropped.
#[test]
fn a_change_keeps_a_gmail_draft_s_formatting() {
    use base64::Engine;
    let m = mock(drafts_worker());
    let h = gmail_home("drafts-formatted", GMAIL, true);
    let html = "<div dir=\"ltr\">See the <b>menu</b> at <a href=\"https://example.org/menu\">our page</a>.</div>";
    let head = "From: Me <me@gmail.example>\r\nTo: Lee <lee@example.org>\r\nSubject: Menu\r\nMIME-Version: 1.0\r\n";
    let text = format!(
        "Content-Type: multipart/alternative; boundary=\"alt\"\r\n\r\n--alt\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSee the *menu* at our page.\r\n--alt\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n--alt--\r\n"
    );
    let plain_letter = format!("{head}{text}");
    let pictured = format!(
        "{head}Content-Type: multipart/related; boundary=\"rel\"\r\n\r\n--rel\r\n{text}--rel\r\nContent-Type: image/png; name=\"lake.png\"\r\nContent-Disposition: inline; filename=\"lake.png\"\r\nContent-ID: <lake@x>\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--rel--\r\n"
    );
    let b64 = |raw: &str| base64::engine::general_purpose::STANDARD.encode(raw);
    std::fs::write(
        h.gws_dir().join("fake-drafts.json"),
        json!({ "n": 2, "drafts": {
            "r-1": { "id": "r-1", "message": "m-d1", "thread": "t-d1", "at": 1_790_800_000_001i64, "raw": b64(&plain_letter) },
            "r-2": { "id": "r-2", "message": "m-d2", "thread": "t-d2", "at": 1_790_800_000_002i64, "raw": b64(&pictured) },
        } })
        .to_string(),
    )
    .unwrap();
    let stored = |id: &str| -> String {
        let state: Value =
            serde_json::from_slice(&std::fs::read(h.gws_dir().join("fake-drafts.json")).unwrap()).unwrap();
        let raw = base64::engine::general_purpose::STANDARD
            .decode(state["drafts"][id]["raw"].as_str().unwrap())
            .unwrap();
        String::from_utf8(raw).unwrap()
    };
    let html_b64 = b64(html);

    // Only the recipient changes: the formatted text is still there, beside the plain one.
    let o = h.run(
        &m,
        &["draft", "edit", "gmail:draft:r-1", "--to", "sam@example.com"],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let now = stored("r-1");
    assert!(
        now.contains("To: sam@example.com") && now.contains("Subject: Menu"),
        "{now}"
    );
    assert!(
        now.contains("multipart/alternative") && now.contains("Content-Type: text/html"),
        "{now}"
    );
    assert!(now.replace("\r\n", "").contains(&html_b64), "{now}");
    let v = json_out(&h.run(&m, &["draft", "show", "gmail:draft:r-1"], &[]));
    assert_eq!(
        v["data"]["text"].as_str().unwrap().trim_end(),
        "See the *menu* at our page."
    );
    // With a file added, too.
    let files = attachment_files("gmail-drafts-formatted");
    let o = h.run(
        &m,
        &[
            "draft",
            "edit",
            "gmail:draft:r-1",
            "--attach",
            &path_arg(&files, "notes.txt"),
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let now = stored("r-1");
    assert!(
        now.contains("multipart/mixed") && now.contains("filename=\"notes.txt\""),
        "{now}"
    );
    assert!(now.replace("\r\n", "").contains(&html_b64), "{now}");
    assert_eq!(json_out(&o)["data"]["attachments"].as_array().unwrap().len(), 1);

    // A new text is what was named, and it is plain.
    let o = h.run(&m, &["draft", "edit", "gmail:draft:r-1", "-m", "Plain now."], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!stored("r-1").contains("text/html"));

    // A picture in the text would be dropped: the draft is left as it is, and can still be shown and sent.
    let before = stored("r-2");
    let o = h.run(
        &m,
        &["draft", "edit", "gmail:draft:r-2", "--to", "sam@example.com"],
        &[],
    );
    assert_fails!(o, "usage");
    let message = json_out(&o)["error"]["message"].as_str().unwrap().to_string();
    assert!(
        message.contains("lake.png") && message.contains("change it in Gmail"),
        "{message}"
    );
    assert_eq!(stored("r-2"), before);
    assert!(h.run(&m, &["draft", "show", "gmail:draft:r-2"], &[]).status.success());
    assert!(h.run(&m, &["draft", "send", "gmail:draft:r-2"], &[]).status.success());
    assert!(h.sent().contains("Content-ID: <lake@x>"));
}

/// The same for a draft written in iCloud Mail: `htmlBody` goes back as it was unless a new text is given.
#[test]
fn a_change_keeps_an_icloud_draft_s_formatting() {
    let m = mock(default_handler);
    let h = icloud_home("drafts-formatted", true, true);
    let html = "<div>See the <b>menu</b>.</div>";
    {
        let mut st = h.mail.state.lock().unwrap();
        let mut written = FMessage::new(
            "60",
            "Drafts",
            "draft-thread-60",
            "Ann Example <ann@icloud.com>",
            "Menu",
            1_790_900_000_000,
        );
        written.to = vec!["Bob Lee <bob@example.com>".into()];
        written.text = "See the menu.".into();
        written.html = Some(html.into());
        let mut pictured = FMessage::new(
            "61",
            "Drafts",
            "draft-thread-61",
            "Ann Example <ann@icloud.com>",
            "Lake",
            1_790_900_001_000,
        );
        pictured.to = vec!["Bob Lee <bob@example.com>".into()];
        pictured.inline = Some("lake.png".into());
        st.messages.extend([written, pictured]);
    }
    let v = h.json(&m, &["draft", "edit", "icloud:draft:60", "--subject", "Menu, final"]);
    let id = v["data"]["id"].as_str().unwrap().to_string();
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["subject"], "Menu, final");
    assert_eq!(saved.body["textBody"], "See the menu.");
    assert_eq!(saved.body["htmlBody"], html);

    h.json(&m, &["draft", "edit", &id, "-m", "Plain now."]);
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["htmlBody"], "<div>Plain now.</div>");

    let saves = h.mail.log("/message/savedraft").len();
    let o = h.run(&m, &["draft", "edit", "icloud:draft:61", "--subject", "Lake, final"]);
    assert_fails!(o, "usage");
    let message = json_out(&o)["error"]["message"].as_str().unwrap().to_string();
    assert!(
        message.contains("lake.png") && message.contains("change it in iCloud Mail"),
        "{message}"
    );
    assert_eq!(h.mail.log("/message/savedraft").len(), saves, "nothing was saved");
    assert_eq!(h.mail.folder_of("61"), "Drafts");
}

#[test]
fn icloud_drafts_are_in_its_drafts_mailbox() {
    let decisions = Arc::new(Mutex::new(HashMap::new()));
    let m = mock(screening(decisions.clone()));
    let h = icloud_home("drafts", true, true);
    let files = attachment_files("icloud-drafts");

    // Saved as the web app saves one (`message/savedraft`), and not sent.
    let v = h.json(
        &m,
        &[
            "draft",
            "create",
            "--from",
            "ann@icloud.com",
            "--to",
            "Bob Lee <bob@example.com>",
            "--subject",
            "Menu",
            "-m",
            "First go.",
            "--attach",
            &path_arg(&files, "report.pdf"),
        ],
    );
    let id = v["data"]["id"].as_str().unwrap().to_string();
    assert_eq!(id, "icloud:draft:77");
    assert_eq!(v["data"]["account"], "icloud");
    assert_eq!(h.mail.log("/message/savedraft").len(), 1);
    assert!(h.mail.log("/draft/send").is_empty(), "nothing is sent");
    assert_eq!(h.mail.folder_of("77"), "Drafts");

    // Listed from the Drafts mailbox and read whole, with its file.
    let v = h.json(&m, &["draft", "list"]);
    assert_eq!(ids(&v), ["icloud:draft:77"]);
    assert_eq!(v["data"][0]["to"][0]["email"], "bob@example.com");
    assert_eq!(v["data"][0]["snippet"], "First go.");
    let v = h.json(&m, &["draft", "show", &id]);
    let d = &v["data"];
    assert_eq!(d["text"], "First go.");
    assert_eq!(d["subject"], "Menu");
    assert_eq!(d["thread_id"], Value::Null);
    let file = &d["attachments"][0];
    assert_eq!(
        (file["filename"].as_str(), file["size"].as_i64()),
        (Some("report.pdf"), Some(7))
    );
    let out = h.home.join("saved.pdf");
    let _ = std::fs::remove_file(&out);
    h.json(
        &m,
        &[
            "attachment",
            "save",
            file["id"].as_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(std::fs::read(&out).unwrap(), [0x25, 0x50, 0x44, 0x46, 0x00, 0xff, 0x10]);

    // A change saves the draft again in the old one's place: a new ID, the unnamed fields and the file kept.
    let v = h.json(&m, &["draft", "edit", &id, "--subject", "Menu, final"]);
    assert_eq!(v["data"]["id"], "icloud:draft:78");
    assert!(
        v["summary"].as_str().unwrap().contains("its ID was icloud:draft:77"),
        "{v}"
    );
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["draftGuid"], "Drafts/77");
    assert_eq!(saved.body["subject"], "Menu, final");
    assert_eq!(saved.body["textBody"], "First go.");
    assert_eq!(saved.body["to"], json!(["Bob Lee <bob@example.com>"]));
    assert_eq!(saved.body["attachments"][0]["name"], "report.pdf");
    assert_eq!(h.mail.folder_of("77"), "", "the old draft is gone");
    assert_fails!(h.run(&m, &["draft", "show", &id]), "not_found");
    let v = h.json(&m, &["draft", "show", "icloud:draft:78"]);
    assert_eq!(v["data"]["attachments"][0]["filename"], "report.pdf");

    // A reply's draft lies in the conversation it answers, and is not read as mail of that thread.
    let lunch = id_of(&h.json(&m, &["inbox"]), "Lunch?");
    let v = h.json(&m, &["draft", "create", "--reply-to", &lunch, "-m", "See you there."]);
    assert_eq!(v["data"]["id"], "icloud:draft:79");
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["headerInReplyTo"], "<12.t-lunch@example.com>");
    assert_eq!(saved.body["subject"], "Re: Lunch?");
    let v = h.json(&m, &["draft", "show", "icloud:draft:79"]);
    assert!(v["data"]["thread_id"].as_str().unwrap().starts_with("icloud:t"), "{v}");
    assert!(v["data"]["text"].as_str().unwrap().starts_with("See you there.\n\nOn "));
    let read = h.json(&m, &["thread", "read", &lunch]);
    assert_eq!(
        read["data"]["messages"].as_array().unwrap().len(),
        3,
        "the draft is no message of it"
    );
    // Its reply headers outlive a change.
    let v = h.json(&m, &["draft", "edit", "icloud:draft:79", "-m", "See you at noon."]);
    assert_eq!(v["data"]["id"], "icloud:draft:80");
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["headerInReplyTo"], "<12.t-lunch@example.com>");
    assert!(
        saved.body["headerReferences"]
            .as_str()
            .unwrap()
            .ends_with("<12.t-lunch@example.com>")
    );

    // Sent by `draft/send`, only when asked; then the draft is gone from Drafts.
    assert!(h.mail.log("/draft/send").is_empty());
    let v = h.json(&m, &["draft", "send", "icloud:draft:78"]);
    assert_eq!(v["summary"], "Sent draft icloud:draft:78");
    let sends = h.mail.log("/draft/send");
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].body["messageGuid"], "Drafts/78");
    assert_eq!(h.mail.state.lock().unwrap().sent[0]["subject"], "Menu, final");
    assert_eq!(
        decisions.lock().unwrap().get("bob@example.com").map(String::as_str),
        Some("approved"),
        "whom it went to is screened in"
    );

    // Deleted to iCloud Mail's Trash.
    h.json(&m, &["draft", "delete", "icloud:draft:80", "--yes"]);
    assert_eq!(h.mail.folder_of("80"), "Deleted Messages");
    assert_eq!(
        h.mail.folder_of("12"),
        "INBOX",
        "the mail it answered stays where it was"
    );
    assert_eq!(h.json(&m, &["draft", "list"])["summary"], "0 drafts");
    assert_eq!(h.mail.log("/draft/send").len(), 1);

    // iCloud moves a conversation's drafts together, so one of two in a conversation is not deleted alone: the
    // other, which was not named, would go with it.
    let first = h.json(&m, &["draft", "create", "--reply-to", &lunch, "-m", "One."]);
    let second = h.json(&m, &["draft", "create", "--reply-to", &lunch, "-m", "Two."]);
    let (first, second) = (
        first["data"]["id"].as_str().unwrap().to_string(),
        second["data"]["id"].as_str().unwrap().to_string(),
    );
    let moves = h.mail.log("/thread/move").len();
    let o = h.run(&m, &["draft", "delete", &first, "--yes"]);
    assert_fails!(o, "usage");
    let message = json_out(&o)["error"]["message"].as_str().unwrap().to_string();
    assert!(
        message.contains(&second) && message.contains("deletes a conversation's drafts together"),
        "{message}"
    );
    assert_eq!(h.mail.log("/thread/move").len(), moves, "nothing was moved");
    for id in [&first, &second] {
        assert_eq!(h.mail.folder_of(id.rsplit(':').next().unwrap()), "Drafts");
    }
}
