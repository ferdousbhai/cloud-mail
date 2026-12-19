//! Stand-ins for what cloudmail talks to on the session bus, so tests never reach the real one: a
//! private dbus-daemon and a pure-Rust Secret Service on it (`cloudmail_api::dbus`).

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use cloudmail_api::base64;
use cloudmail_api::dbus::{Connection, DbusVal, MSG_METHOD_CALL};

// ---------- the bus ----------

/// A dbus-daemon of the test's own, with nothing activatable on it.
pub struct Bus {
    child: Child,
    pub address: String,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Bus {
    pub fn start(dir: &Path) -> Bus {
        std::fs::create_dir_all(dir).unwrap();
        let conf = dir.join("bus.conf");
        std::fs::write(
            &conf,
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
        )
        .unwrap();
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", conf.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon runs (the tests need the dbus package)");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        Bus {
            child,
            address: line.trim().to_string(),
            threads: Vec::new(),
        }
    }
}

// ---------- the Secret Service ----------

const BUS_NAME: &str = "org.freedesktop.secrets";
const SECRETS: &str = "/org/freedesktop/secrets";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
const PROPS: &str = "org.freedesktop.DBus.Properties";

#[derive(Debug, Clone)]
pub struct Secret {
    pub path: String,
    pub attributes: HashMap<String, String>,
    pub value: String,
}

pub type Keyring = Arc<Mutex<Vec<Secret>>>;

fn dict_to_strings(val: &DbusVal) -> HashMap<String, String> {
    val.as_dict()
        .unwrap_or_default()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str()?.to_string(), v.as_str()?.to_string())))
        .collect()
}

fn serve_secret_service(address: String, store: Keyring, ready: mpsc::SyncSender<()>) {
    let mut conn = Connection::connect_address(&address).expect("connect test dbus-daemon");
    assert_eq!(conn.request_name(BUS_NAME, 0).unwrap(), 1);
    let _ = conn.set_read_timeout(None);
    let _ = ready.send(());

    let mut prompts: HashMap<String, String> = HashMap::new();
    let mut next_id = 1usize;

    while let Ok(msg) = conn.read_message() {
        if msg.msg_type != MSG_METHOD_CALL {
            continue;
        }
        let path = msg.path.as_deref().unwrap_or("");
        let iface = msg.interface.as_deref().unwrap_or("");
        let member = msg.member.as_deref().unwrap_or("");
        let dest = msg.sender.as_deref();

        match (path, iface, member) {
            (SECRETS, SERVICE, "OpenSession") => {
                let algo = msg.args.first().and_then(DbusVal::as_str).unwrap_or("");
                if algo != "plain" {
                    let _ = conn.send_error(msg.serial, dest, "org.freedesktop.DBus.Error.NotSupported", algo);
                } else {
                    let _ = conn.send_return(
                        msg.serial,
                        dest,
                        &[
                            DbusVal::variant(DbusVal::Str(String::new())),
                            DbusVal::ObjectPath("/org/freedesktop/secrets/session/s1".into()),
                        ],
                    );
                }
            }
            (SECRETS, SERVICE, "ReadAlias") => {
                let name = msg.args.first().and_then(DbusVal::as_str).unwrap_or("");
                let target = if name == "default" { LOGIN } else { "/" };
                let _ = conn.send_return(msg.serial, dest, &[DbusVal::ObjectPath(target.into())]);
            }
            (SECRETS, SERVICE, "Unlock") => {
                let objects = msg.args.first().cloned().unwrap_or(DbusVal::Array {
                    elem_sig: "o".into(),
                    items: Vec::new(),
                });
                let _ = conn.send_return(msg.serial, dest, &[objects, DbusVal::ObjectPath("/".into())]);
            }
            (LOGIN, COLLECTION, "SearchItems") => {
                let attrs = msg.args.first().map(dict_to_strings).unwrap_or_default();
                let matches: Vec<DbusVal> = store
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|s| attrs.iter().all(|(k, v)| s.attributes.get(k) == Some(v)))
                    .map(|s| DbusVal::ObjectPath(s.path.clone()))
                    .collect();
                let _ = conn.send_return(
                    msg.serial,
                    dest,
                    &[DbusVal::Array {
                        elem_sig: "o".into(),
                        items: matches,
                    }],
                );
            }
            (LOGIN, COLLECTION, "CreateItem") => {
                let props = msg.args.first().and_then(DbusVal::as_dict).unwrap_or_default();
                let prop = |name: &str| props.iter().find(|(k, _)| k.as_str() == Some(name)).map(|(_, v)| v);
                let label = prop("org.freedesktop.Secret.Item.Label")
                    .and_then(DbusVal::as_str)
                    .unwrap_or("");
                assert!(!label.is_empty(), "items are labelled for the keyring's own UI");
                let attributes = prop("org.freedesktop.Secret.Item.Attributes")
                    .map(dict_to_strings)
                    .unwrap_or_default();
                let secret_bytes = msg
                    .args
                    .get(1)
                    .and_then(DbusVal::as_struct)
                    .and_then(|fields| fields.get(2))
                    .and_then(DbusVal::as_bytes)
                    .unwrap_or_default();
                let replace = msg.args.get(2).and_then(DbusVal::as_bool).unwrap_or(false);

                let n = next_id;
                next_id += 1;
                let item_path = format!("{LOGIN}/i{n}");
                {
                    let mut items = store.lock().unwrap();
                    if replace {
                        items.retain(|s| s.attributes != attributes);
                    }
                    items.push(Secret {
                        path: item_path.clone(),
                        attributes,
                        value: String::from_utf8(secret_bytes.to_vec()).unwrap(),
                    });
                }
                // Return through a prompt, as the specification allows, so tests exercise the prompt flow.
                let prompt_path = format!("{SECRETS}/prompt/p{n}");
                prompts.insert(prompt_path.clone(), item_path);
                let _ = conn.send_return(
                    msg.serial,
                    dest,
                    &[DbusVal::ObjectPath("/".into()), DbusVal::ObjectPath(prompt_path)],
                );
            }
            (p, PROMPT, "Prompt") => {
                if let Some(item_path) = prompts.remove(p) {
                    let _ = conn.send_signal(
                        p,
                        PROMPT,
                        "Completed",
                        &[DbusVal::Bool(false), DbusVal::variant(DbusVal::ObjectPath(item_path))],
                    );
                    let _ = conn.send_return(msg.serial, dest, &[]);
                } else {
                    let _ = conn.send_error(msg.serial, dest, "org.freedesktop.DBus.Error.UnknownObject", p);
                }
            }
            (p, ITEM, "GetSecret") => {
                let session = msg.args.first().and_then(DbusVal::as_str).unwrap_or("").to_string();
                let found = store
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|s| s.path == p)
                    .map(|s| s.value.clone());
                if let Some(val) = found {
                    let secret = DbusVal::Struct(vec![
                        DbusVal::ObjectPath(session),
                        DbusVal::Bytes(Vec::new()),
                        DbusVal::Bytes(val.into_bytes()),
                        DbusVal::Str("text/plain".into()),
                    ]);
                    let _ = conn.send_return(msg.serial, dest, &[secret]);
                } else {
                    let _ = conn.send_error(msg.serial, dest, "org.freedesktop.DBus.Error.UnknownObject", p);
                }
            }
            (p, ITEM, "SetSecret") => {
                let value = msg
                    .args
                    .first()
                    .and_then(DbusVal::as_struct)
                    .and_then(|fields| fields.get(2))
                    .and_then(DbusVal::as_bytes)
                    .unwrap_or_default();
                let mut items = store.lock().unwrap();
                if let Some(item) = items.iter_mut().find(|s| s.path == p) {
                    item.value = String::from_utf8(value.to_vec()).unwrap();
                    let _ = conn.send_return(msg.serial, dest, &[]);
                } else {
                    let _ = conn.send_error(msg.serial, dest, "org.freedesktop.DBus.Error.UnknownObject", p);
                }
            }
            (p, ITEM, "Delete") => {
                store.lock().unwrap().retain(|s| s.path != p);
                let _ = conn.send_return(msg.serial, dest, &[DbusVal::ObjectPath("/".into())]);
            }
            (_, PROPS, "Get") => {
                let prop_name = msg.args.get(1).and_then(DbusVal::as_str).unwrap_or("");
                if prop_name == "Locked" {
                    let _ = conn.send_return(msg.serial, dest, &[DbusVal::variant(DbusVal::Bool(false))]);
                } else {
                    let _ = conn.send_error(
                        msg.serial,
                        dest,
                        "org.freedesktop.DBus.Error.UnknownProperty",
                        prop_name,
                    );
                }
            }
            _ => {
                let _ = conn.send_error(
                    msg.serial,
                    dest,
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    &format!("{iface}.{member} on {path}"),
                );
            }
        }
    }
}

/// A Secret Service on the bus, holding these secrets (stored base64, as cloudmail stores them).
pub fn keyring(bus: &mut Bus, items: &[(&str, &str)]) -> Keyring {
    let store: Keyring = Arc::default();
    {
        let mut st = store.lock().unwrap();
        for (i, (name, value)) in items.iter().enumerate() {
            st.push(Secret {
                path: format!("{LOGIN}/seed{i}"),
                attributes: HashMap::from([
                    ("application".into(), "cloudmail".into()),
                    ("secret".into(), (*name).into()),
                ]),
                value: base64::encode(value.as_bytes()),
            });
        }
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let addr = bus.address.clone();
    let store_bg = store.clone();
    let handle = std::thread::spawn(move || serve_secret_service(addr, store_bg, tx));
    rx.recv().expect("test Secret Service started");
    bus.threads.push(handle);
    store
}

/// The secret named `name`, as cloudmail stores it.
pub fn secret(store: &Keyring, name: &str) -> Option<String> {
    store
        .lock()
        .unwrap()
        .iter()
        .find(|s| {
            s.attributes.get("application").map(String::as_str) == Some("cloudmail")
                && s.attributes.get("secret").map(String::as_str) == Some(name)
        })
        .map(|s| String::from_utf8(base64::decode(s.value.as_bytes()).unwrap()).unwrap())
}
