//! Stand-ins for what cloudmail talks to on the session bus, so tests never reach the real one: a
//! private dbus-daemon and a Secret Service on it.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

// ---------- the bus ----------

/// A dbus-daemon of the test's own, with nothing activatable on it.
pub struct Bus {
    child: Child,
    pub address: String,
    conns: Vec<zbus::Connection>,
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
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
            conns: Vec::new(),
        }
    }

    /// Serves `name` on the bus. Once `block_on` returns, zbus's helper thread answers for the connection, while the
    /// test waits on the command it runs.
    fn serve(
        &mut self,
        name: &str,
        build: impl FnOnce(zbus::connection::Builder<'static>) -> zbus::connection::Builder<'static>,
    ) {
        let builder = zbus::connection::Builder::address(self.address.as_str()).name(name.to_string());
        self.conns.push(zbus::block_on(build(builder).build()).unwrap());
    }
}

// ---------- the Secret Service ----------

const SECRETS: &str = "/org/freedesktop/secrets";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";

#[derive(Debug, Clone)]
pub struct Secret {
    pub path: String,
    pub attributes: HashMap<String, String>,
    pub value: String,
}

pub type Keyring = Arc<Mutex<Vec<Secret>>>;

fn opath(p: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(p.to_string()).unwrap()
}

struct SecretService;

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl SecretService {
    fn open_session(
        &self,
        algorithm: String,
        _input: OwnedVariant,
    ) -> zbus::fdo::Result<(OwnedVariant, OwnedObjectPath)> {
        if algorithm != "plain" {
            return Err(zbus::fdo::Error::NotSupported(algorithm));
        }
        Ok((
            OwnedVariant::try_from(Variant::from("")).unwrap(),
            opath("/org/freedesktop/secrets/session/s1"),
        ))
    }

    fn read_alias(&self, name: String) -> OwnedObjectPath {
        opath(if name == "default" { LOGIN } else { "/" })
    }

    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        (objects, opath("/"))
    }
}

struct Collection(Keyring);

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    fn search_items(&self, attributes: HashMap<String, String>) -> Vec<OwnedObjectPath> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|s| attributes.iter().all(|(k, v)| s.attributes.get(k) == Some(v)))
            .map(|s| opath(&s.path))
            .collect()
    }

    async fn create_item(
        &self,
        properties: HashMap<String, OwnedVariant>,
        secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
        replace: bool,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        let label = String::try_from(properties["org.freedesktop.Secret.Item.Label"].clone()).unwrap();
        let attributes =
            HashMap::<String, String>::try_from(properties["org.freedesktop.Secret.Item.Attributes"].clone()).unwrap();
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let path = {
            let mut items = self.0.lock().unwrap();
            if replace {
                items.retain(|s| s.attributes != attributes);
            }
            let path = format!("{LOGIN}/i{n}");
            assert!(!label.is_empty(), "items are labelled for the keyring's own UI");
            items.push(Secret {
                path: path.clone(),
                attributes,
                value: String::from_utf8(secret.2).unwrap(),
            });
            path
        };
        server
            .at(path.as_str(), Item(self.0.clone(), path.clone()))
            .await
            .unwrap();
        // The item comes through a prompt, as the specification allows, so that the tests wait on one.
        let prompt = format!("{SECRETS}/prompt/p{n}");
        server.at(prompt.as_str(), Prompt(opath(&path))).await.unwrap();
        (opath("/"), opath(&prompt))
    }

    #[zbus(property)]
    fn locked(&self) -> bool {
        false
    }
}

/// A prompt answered at once: `Prompt` sends `Completed` with the item it was made for.
struct Prompt(OwnedObjectPath);

#[zbus::interface(name = "org.freedesktop.Secret.Prompt")]
impl Prompt {
    async fn prompt(
        &self,
        _window_id: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        Self::completed(&emitter, false, Variant::from(self.0.clone())).await?;
        Ok(())
    }

    #[zbus(signal)]
    async fn completed(emitter: &SignalEmitter<'_>, dismissed: bool, result: Variant<'_>) -> zbus::Result<()>;
}

struct Item(Keyring, String);

#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    fn get_secret(&self, session: OwnedObjectPath) -> zbus::fdo::Result<(OwnedObjectPath, Vec<u8>, Vec<u8>, String)> {
        let items = self.0.lock().unwrap();
        let s = items
            .iter()
            .find(|s| s.path == self.1)
            .ok_or_else(|| zbus::fdo::Error::UnknownObject(self.1.clone()))?;
        Ok((session, Vec::new(), s.value.clone().into_bytes(), "text/plain".into()))
    }

    fn delete(&self) -> OwnedObjectPath {
        self.0.lock().unwrap().retain(|s| s.path != self.1);
        opath("/")
    }

    #[zbus(property)]
    fn locked(&self) -> bool {
        false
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
                value: STANDARD.encode(value),
            });
        }
    }
    let seeded: Vec<String> = store.lock().unwrap().iter().map(|s| s.path.clone()).collect();
    let s = store.clone();
    bus.serve("org.freedesktop.secrets", move |mut b| {
        b = b
            .serve_at(SECRETS, SecretService)
            .serve_at(LOGIN, Collection(s.clone()));
        for p in seeded {
            b = b.serve_at(p.clone(), Item(s.clone(), p));
        }
        b
    });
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
        .map(|s| String::from_utf8(STANDARD.decode(&s.value).unwrap()).unwrap())
}
