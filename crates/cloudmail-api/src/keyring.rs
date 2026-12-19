//! Where cloudmail keeps its secrets: the Secret Service (`org.freedesktop.secrets`, GNOME Keyring
//! or KeePassXC) on the session bus, and nowhere else. There is no file fallback: when the keyring
//! can't be reached, commands that need a secret fail and say so.
//!
//! Items carry the attributes `application=cloudmail` and `secret=<name>` (e.g. `api_token`), in
//! the default collection. Each call opens one Unix-socket D-Bus connection (`crate::dbus`) and one
//! "plain" session, since the secret only crosses the local session bus.
//!
//! A secret is stored as standard base64. GNOME Keyring's unencrypted keyring file writes a text
//! secret as it is but reads it back unescaped, so a `\` or a newline in one comes back changed,
//! or not at all, once the file is read again (gnome-keyring#158).

use crate::base64;
use crate::dbus::{Connection, DbusError, DbusVal};
use crate::error::{Error, ErrorKind, Result};

const APPLICATION: &str = "cloudmail";
const BUS_NAME: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
const PROPS: &str = "org.freedesktop.DBus.Properties";
/// The alias of the collection items are kept in (GNOME Keyring's "login").
const DEFAULT_ALIAS: &str = "default";
const DEFAULT_LABEL: &str = "Default";
const CONTENT_TYPE: &str = "text/plain";

/// The worker's API token.
pub const API_TOKEN: &str = "api_token";

fn unavailable(e: impl std::fmt::Display) -> Error {
    Error::new(
        ErrorKind::Config,
        format!(
            "the keyring (Secret Service) isn't available ({e}); cloudmail keeps its secrets there. Start or unlock GNOME Keyring (or another Secret Service) and try again"
        ),
    )
}

fn failure(msg: &str) -> DbusError {
    DbusError::Protocol(msg.into())
}

fn encode(secret: &str) -> Vec<u8> {
    base64::encode(secret.as_bytes()).into_bytes()
}

fn decode(stored: &[u8]) -> Option<String> {
    String::from_utf8(base64::decode(stored).ok()?).ok()
}

/// A secret stored raw by a pre-release build, before base64: usable only when it has nothing the
/// keyring file could have mangled (no `\`, no control characters), so it comes back as it was saved.
fn legacy_raw(stored: &[u8]) -> Option<String> {
    let text = String::from_utf8(stored.to_vec()).ok()?;
    (!text.is_empty() && !text.contains('\\') && !text.chars().any(char::is_control)).then_some(text)
}

fn attributes(name: &str) -> DbusVal {
    DbusVal::Dict {
        key_sig: "s".into(),
        val_sig: "s".into(),
        entries: vec![
            (DbusVal::Str("application".into()), DbusVal::Str(APPLICATION.into())),
            (DbusVal::Str("secret".into()), DbusVal::Str(name.into())),
        ],
    }
}

fn secret_struct(session: &str, value: Vec<u8>) -> DbusVal {
    DbusVal::Struct(vec![
        DbusVal::ObjectPath(session.into()),
        DbusVal::Bytes(Vec::new()),
        DbusVal::Bytes(value),
        DbusVal::Str(CONTENT_TYPE.into()),
    ])
}

struct Open {
    bus: Connection,
    session: String,
}

impl Open {
    fn new() -> std::result::Result<Open, DbusError> {
        Self::from_connection(Connection::connect_session()?)
    }

    #[cfg(test)]
    fn connect_address(addr: &str) -> std::result::Result<Open, DbusError> {
        Self::from_connection(Connection::connect_address(addr)?)
    }

    fn from_connection(mut bus: Connection) -> std::result::Result<Open, DbusError> {
        let reply = bus.call(
            BUS_NAME,
            SERVICE_PATH,
            SERVICE,
            "OpenSession",
            &[
                DbusVal::Str("plain".into()),
                DbusVal::variant(DbusVal::Str(String::new())),
            ],
        )?;
        let session = reply
            .get(1)
            .and_then(DbusVal::as_str)
            .ok_or_else(|| failure("OpenSession returned no session path"))?
            .to_string();
        Ok(Open { bus, session })
    }

    fn call(
        &mut self,
        path: &str,
        interface: &str,
        method: &str,
        args: &[DbusVal],
    ) -> std::result::Result<Vec<DbusVal>, DbusError> {
        self.bus.call(BUS_NAME, path, interface, method, args)
    }

    fn locked(&mut self, path: &str, interface: &str) -> std::result::Result<bool, DbusError> {
        let reply = self.call(
            path,
            PROPS,
            "Get",
            &[DbusVal::Str(interface.into()), DbusVal::Str("Locked".into())],
        )?;
        reply
            .first()
            .and_then(DbusVal::as_bool)
            .ok_or_else(|| failure("Locked property returned non-bool"))
    }

    /// Runs the prompt at `path` ("/": none) and waits for its `Completed` signal.
    fn prompt(&mut self, path: &str) -> std::result::Result<Option<DbusVal>, DbusError> {
        if path == "/" {
            return Ok(None);
        }
        if path.contains('\'') {
            return Err(failure("invalid D-Bus prompt object path"));
        }
        // Subscribe before calling `Prompt` so an immediate `Completed` signal is never missed.
        let rule = format!("type='signal',interface='{PROMPT}',member='Completed',path='{path}'");
        self.bus.add_match(&rule)?;
        self.call(path, PROMPT, "Prompt", &[DbusVal::Str(String::new())])?;
        let args = self.bus.wait_signal(path, PROMPT, "Completed")?;
        let dismissed = args
            .first()
            .and_then(DbusVal::as_bool)
            .ok_or_else(|| failure("prompt Completed signal missing dismissed flag"))?;
        if dismissed {
            return Err(failure("the keyring prompt was dismissed"));
        }
        let result = args
            .into_iter()
            .nth(1)
            .ok_or_else(|| failure("prompt Completed signal missing result"))?;
        Ok(Some(result))
    }

    fn unlock(&mut self, path: &str) -> std::result::Result<(), DbusError> {
        let objects = DbusVal::Array {
            elem_sig: "o".into(),
            items: vec![DbusVal::ObjectPath(path.into())],
        };
        let reply = self.call(SERVICE_PATH, SERVICE, "Unlock", &[objects])?;
        let prompt = reply
            .get(1)
            .and_then(DbusVal::as_str)
            .ok_or_else(|| failure("Unlock returned no prompt path"))?
            .to_string();
        self.prompt(&prompt)?;
        Ok(())
    }

    /// The collection with the `default` alias, made if there is none.
    fn default_collection(&mut self) -> std::result::Result<String, DbusError> {
        let reply = self.call(
            SERVICE_PATH,
            SERVICE,
            "ReadAlias",
            &[DbusVal::Str(DEFAULT_ALIAS.into())],
        )?;
        let path = reply
            .first()
            .and_then(DbusVal::as_str)
            .ok_or_else(|| failure("ReadAlias returned no path"))?
            .to_string();
        if path != "/" {
            return Ok(path);
        }
        let properties = DbusVal::Dict {
            key_sig: "s".into(),
            val_sig: "v".into(),
            entries: vec![(
                DbusVal::Str("org.freedesktop.Secret.Collection.Label".into()),
                DbusVal::variant(DbusVal::Str(DEFAULT_LABEL.into())),
            )],
        };
        let reply = self.call(
            SERVICE_PATH,
            SERVICE,
            "CreateCollection",
            &[properties, DbusVal::Str(DEFAULT_ALIAS.into())],
        )?;
        let created = reply
            .first()
            .and_then(DbusVal::as_str)
            .ok_or_else(|| failure("CreateCollection returned no collection path"))?
            .to_string();
        let prompt = reply
            .get(1)
            .and_then(DbusVal::as_str)
            .ok_or_else(|| failure("CreateCollection returned no prompt path"))?
            .to_string();
        match self.prompt(&prompt)? {
            Some(made) => made
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| failure("CreateCollection prompt returned non-path")),
            None => Ok(created),
        }
    }

    fn search(&mut self, collection: &str, name: &str) -> std::result::Result<Vec<String>, DbusError> {
        let reply = self.call(collection, COLLECTION, "SearchItems", &[attributes(name)])?;
        let items = reply
            .first()
            .and_then(DbusVal::as_array)
            .ok_or_else(|| failure("SearchItems returned non-array"))?;
        Ok(items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
    }
}

/// The secret stored under `name`, if any.
pub fn get(name: &str) -> Result<Option<String>> {
    let mut k = Open::new().map_err(unavailable)?;
    get_with(&mut k, name)
}

fn get_with(k: &mut Open, name: &str) -> Result<Option<String>> {
    let stored = (|| -> std::result::Result<Option<(String, Vec<u8>)>, DbusError> {
        let collection = k.default_collection()?;
        let Some(item) = k.search(&collection, name)?.into_iter().next() else {
            return Ok(None);
        };
        if k.locked(&item, ITEM)? {
            k.unlock(&item)?;
        }
        let session = k.session.clone();
        let reply = k.call(&item, ITEM, "GetSecret", &[DbusVal::ObjectPath(session)])?;
        let secret = reply
            .first()
            .and_then(DbusVal::as_struct)
            .ok_or_else(|| failure("GetSecret returned malformed secret struct"))?;
        let value = secret
            .get(2)
            .and_then(DbusVal::as_bytes)
            .ok_or_else(|| failure("GetSecret returned missing secret bytes"))?
            .to_vec();
        Ok(Some((item, value)))
    })()
    .map_err(unavailable)?;

    let Some((item, value)) = stored else { return Ok(None) };
    if let Some(secret) = decode(&value) {
        return Ok(Some(secret));
    }
    let Some(secret) = legacy_raw(&value) else {
        return Err(Error::new(
            ErrorKind::Config,
            format!("the keyring's cloudmail {name} isn't base64, as cloudmail stores it; set it again"),
        ));
    };
    // Store it as base64 in place (label and attributes stay); if that fails it is still usable now.
    let encoded = secret_struct(&k.session, encode(&secret));
    let _ = k.call(&item, ITEM, "SetSecret", &[encoded]);
    Ok(Some(secret))
}

/// Stores (or replaces) the secret `name`.
pub fn set(name: &str, label: &str, secret: &str) -> Result<()> {
    let mut k = Open::new().map_err(unavailable)?;
    set_with(&mut k, name, label, secret)
}

fn set_with(k: &mut Open, name: &str, label: &str, secret: &str) -> Result<()> {
    (|| -> std::result::Result<(), DbusError> {
        let collection = k.default_collection()?;
        if k.locked(&collection, COLLECTION)? {
            k.unlock(&collection)?;
        }
        let properties = DbusVal::Dict {
            key_sig: "s".into(),
            val_sig: "v".into(),
            entries: vec![
                (
                    DbusVal::Str("org.freedesktop.Secret.Item.Label".into()),
                    DbusVal::variant(DbusVal::Str(label.into())),
                ),
                (
                    DbusVal::Str("org.freedesktop.Secret.Item.Attributes".into()),
                    DbusVal::variant(attributes(name)),
                ),
            ],
        };
        let payload = secret_struct(&k.session, encode(secret));
        let reply = k.call(
            &collection,
            COLLECTION,
            "CreateItem",
            &[properties, payload, DbusVal::Bool(true)],
        )?;
        let prompt = reply
            .get(1)
            .and_then(DbusVal::as_str)
            .ok_or_else(|| failure("CreateItem returned no prompt path"))?
            .to_string();
        k.prompt(&prompt)?;
        Ok(())
    })()
    .map_err(unavailable)
}

/// Removes the secret `name`; whether there was one.
pub fn delete(name: &str) -> Result<bool> {
    let mut k = Open::new().map_err(unavailable)?;
    delete_with(&mut k, name)
}

fn delete_with(k: &mut Open, name: &str) -> Result<bool> {
    (|| -> std::result::Result<bool, DbusError> {
        let collection = k.default_collection()?;
        let mut any = false;
        for item in k.search(&collection, name)? {
            let reply = k.call(&item, ITEM, "Delete", &[])?;
            let prompt = reply
                .first()
                .and_then(DbusVal::as_str)
                .ok_or_else(|| failure("Delete returned no prompt path"))?
                .to_string();
            k.prompt(&prompt)?;
            any = true;
        }
        Ok(any)
    })()
    .map_err(unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_round_trip_through_base64() {
        let secret = "{\"token\":\"a\\\"b\\\\c\"}\nline two";
        let stored = encode(secret);
        assert!(
            stored.iter().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(b)),
            "{stored:?}"
        );
        assert_eq!(decode(&stored).as_deref(), Some(secret));
        assert_eq!(decode(b"not base64"), None);
    }

    #[test]
    fn a_pre_release_raw_secret_is_recovered_only_when_unmangled() {
        assert_eq!(
            legacy_raw(b"cm_live_abc-123.XYZ").as_deref(),
            Some("cm_live_abc-123.XYZ")
        );
        assert_eq!(legacy_raw(b"a\\b"), None);
        assert_eq!(legacy_raw(b"line\nbreak"), None);
        assert_eq!(legacy_raw(b""), None);
        assert_eq!(legacy_raw(&[0xff, 0xfe]), None);
    }

    #[test]
    fn dbus_secret_service_create_unlock_migrate_and_delete_round_trip() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        use std::sync::{Arc, Mutex, mpsc};

        let dir = std::env::temp_dir().join(format!("cloudmail-dbus-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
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
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", conf.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut addr = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut addr)
            .unwrap();
        let addr = addr.trim().to_string();

        #[derive(Default)]
        struct State {
            has_collection: bool,
            locked: bool,
            stored: Option<Vec<u8>>,
        }
        let state = Arc::new(Mutex::new(State {
            has_collection: false,
            locked: true,
            stored: None,
        }));
        let state_bg = state.clone();
        let addr_bg = addr.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let server = std::thread::spawn(move || {
            let mut conn = Connection::connect_address(&addr_bg).unwrap();
            assert_eq!(conn.request_name(BUS_NAME, 0).unwrap(), 1);
            let _ = conn.set_read_timeout(None);
            let _ = ready_tx.send(());
            let col = "/org/freedesktop/secrets/collection/default";
            let item = "/org/freedesktop/secrets/collection/default/i1";
            while let Ok(msg) = conn.read_message() {
                if msg.msg_type != crate::dbus::MSG_METHOD_CALL {
                    continue;
                }
                let p = msg.path.as_deref().unwrap_or("");
                let i = msg.interface.as_deref().unwrap_or("");
                let m = msg.member.as_deref().unwrap_or("");
                let dst = msg.sender.as_deref();
                match (p, i, m) {
                    (SERVICE_PATH, SERVICE, "OpenSession") => {
                        let _ = conn.send_return(
                            msg.serial,
                            dst,
                            &[
                                DbusVal::variant(DbusVal::Str(String::new())),
                                DbusVal::ObjectPath("/org/freedesktop/secrets/session/s1".into()),
                            ],
                        );
                    }
                    (SERVICE_PATH, SERVICE, "ReadAlias") => {
                        let path = if state_bg.lock().unwrap().has_collection {
                            col
                        } else {
                            "/"
                        };
                        let _ = conn.send_return(msg.serial, dst, &[DbusVal::ObjectPath(path.into())]);
                    }
                    (SERVICE_PATH, SERVICE, "CreateCollection") => {
                        state_bg.lock().unwrap().has_collection = true;
                        let _ = conn.send_return(
                            msg.serial,
                            dst,
                            &[
                                DbusVal::ObjectPath("/".into()),
                                DbusVal::ObjectPath("/org/freedesktop/secrets/prompt/mkcol".into()),
                            ],
                        );
                    }
                    (SERVICE_PATH, SERVICE, "Unlock") => {
                        let objs = msg.args[0].clone();
                        let _ = conn.send_return(
                            msg.serial,
                            dst,
                            &[
                                objs,
                                DbusVal::ObjectPath("/org/freedesktop/secrets/prompt/unlock".into()),
                            ],
                        );
                    }
                    ("/org/freedesktop/secrets/prompt/mkcol", PROMPT, "Prompt") => {
                        let _ = conn.send_return(msg.serial, dst, &[]);
                        let _ = conn.send_signal(
                            "/org/freedesktop/secrets/prompt/mkcol",
                            PROMPT,
                            "Completed",
                            &[DbusVal::Bool(false), DbusVal::variant(DbusVal::ObjectPath(col.into()))],
                        );
                    }
                    ("/org/freedesktop/secrets/prompt/unlock", PROMPT, "Prompt") => {
                        state_bg.lock().unwrap().locked = false;
                        // Emit Completed BEFORE method return to verify signal queueing.
                        let _ = conn.send_signal(
                            "/org/freedesktop/secrets/prompt/unlock",
                            PROMPT,
                            "Completed",
                            &[
                                DbusVal::Bool(false),
                                DbusVal::variant(DbusVal::Array {
                                    elem_sig: "o".into(),
                                    items: vec![DbusVal::ObjectPath(col.into())],
                                }),
                            ],
                        );
                        let _ = conn.send_return(msg.serial, dst, &[]);
                    }
                    (_, PROPS, "Get") => {
                        let locked = state_bg.lock().unwrap().locked;
                        let _ = conn.send_return(msg.serial, dst, &[DbusVal::variant(DbusVal::Bool(locked))]);
                    }
                    (c, COLLECTION, "SearchItems") if c == col => {
                        let items = if state_bg.lock().unwrap().stored.is_some() {
                            vec![DbusVal::ObjectPath(item.into())]
                        } else {
                            vec![]
                        };
                        let _ = conn.send_return(
                            msg.serial,
                            dst,
                            &[DbusVal::Array {
                                elem_sig: "o".into(),
                                items,
                            }],
                        );
                    }
                    (c, COLLECTION, "CreateItem") if c == col => {
                        let bytes = msg.args[1].as_struct().unwrap()[2].as_bytes().unwrap().to_vec();
                        state_bg.lock().unwrap().stored = Some(bytes);
                        let _ = conn.send_return(
                            msg.serial,
                            dst,
                            &[DbusVal::ObjectPath(item.into()), DbusVal::ObjectPath("/".into())],
                        );
                    }
                    (it, ITEM, "GetSecret") if it == item => {
                        let bytes = state_bg.lock().unwrap().stored.clone().unwrap();
                        let _ =
                            conn.send_return(msg.serial, dst, &[secret_struct(msg.args[0].as_str().unwrap(), bytes)]);
                    }
                    (it, ITEM, "SetSecret") if it == item => {
                        let bytes = msg.args[0].as_struct().unwrap()[2].as_bytes().unwrap().to_vec();
                        state_bg.lock().unwrap().stored = Some(bytes);
                        let _ = conn.send_return(msg.serial, dst, &[]);
                    }
                    (it, ITEM, "Delete") if it == item => {
                        state_bg.lock().unwrap().stored = None;
                        let _ = conn.send_return(msg.serial, dst, &[DbusVal::ObjectPath("/".into())]);
                    }
                    _ => {}
                }
            }
        });
        ready_rx.recv().unwrap();

        let mut k = Open::connect_address(&addr).unwrap();
        // Set triggers CreateCollection prompt + Unlock prompt + CreateItem.
        set_with(&mut k, API_TOKEN, "Cloudmail API token", "tok\\with\nlines").unwrap();
        assert_eq!(
            get_with(&mut k, API_TOKEN).unwrap().as_deref(),
            Some("tok\\with\nlines")
        );

        // Legacy raw token is migrated in-place to base64 via SetSecret.
        state.lock().unwrap().stored = Some(b"legacy-token-123".to_vec());
        assert_eq!(
            get_with(&mut k, API_TOKEN).unwrap().as_deref(),
            Some("legacy-token-123")
        );
        assert_eq!(
            state.lock().unwrap().stored.as_deref(),
            Some(encode("legacy-token-123").as_slice())
        );

        assert!(delete_with(&mut k, API_TOKEN).unwrap());
        assert_eq!(get_with(&mut k, API_TOKEN).unwrap(), None);
        assert!(!delete_with(&mut k, API_TOKEN).unwrap());

        drop(k);
        let _ = daemon.kill();
        let _ = daemon.wait();
        let _ = server.join();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
