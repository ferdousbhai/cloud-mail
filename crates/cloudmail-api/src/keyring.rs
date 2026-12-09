//! Where cloudmail keeps its secrets: the Secret Service (`org.freedesktop.secrets`, GNOME Keyring
//! or KeePassXC) on the session bus, and nowhere else. There is no file fallback: when the keyring
//! can't be reached, commands that need a secret fail and say so.
//!
//! Items carry the attributes `application=cloudmail` and `secret=<name>` (e.g. `api_token`), in
//! the default collection. Each call opens one bus connection and one "plain" session, since the
//! secret only crosses the local session bus, as every other call's arguments do, and runs its D-Bus
//! work in one `zbus::block_on`, which drives that connection on the calling thread.
//!
//! A secret is stored as standard base64. GNOME Keyring's unencrypted keyring file writes a text
//! secret as it is but reads it back unescaped, so a `\` or a newline in one comes back changed,
//! or not at all, once the file is read again (gnome-keyring#158).

use std::collections::HashMap;
use std::pin::pin;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_core::Stream;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

use crate::error::{Error, ErrorKind, Result};

const APPLICATION: &str = "cloudmail";
const BUS_NAME: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
/// The alias of the collection items are kept in (GNOME Keyring's "login").
const DEFAULT_ALIAS: &str = "default";
const DEFAULT_LABEL: &str = "Default";
const CONTENT_TYPE: &str = "text/plain";

/// The worker's API token.
pub const API_TOKEN: &str = "api_token";

/// The Secret Service's `(session, parameters, value, content_type)`.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

fn unavailable(e: impl std::fmt::Display) -> Error {
    Error::new(
        ErrorKind::Config,
        format!(
            "the keyring (Secret Service) isn't available ({e}); cloudmail keeps its secrets there. Start or unlock GNOME Keyring (or another Secret Service) and try again"
        ),
    )
}

fn failure(msg: &str) -> zbus::Error {
    zbus::Error::Failure(msg.into())
}

fn encode(secret: &str) -> Vec<u8> {
    STANDARD.encode(secret).into_bytes()
}

fn decode(stored: &[u8]) -> Option<String> {
    String::from_utf8(STANDARD.decode(stored).ok()?).ok()
}

/// A secret stored raw by a pre-release build, before base64: usable only when it has nothing the
/// keyring file could have mangled (no `\`, no control characters), so it comes back as it was saved.
fn legacy_raw(stored: &[u8]) -> Option<String> {
    let text = String::from_utf8(stored.to_vec()).ok()?;
    (!text.is_empty() && !text.contains('\\') && !text.chars().any(char::is_control)).then_some(text)
}

fn attributes(name: &str) -> HashMap<&'static str, String> {
    HashMap::from([("application", APPLICATION.to_string()), ("secret", name.to_string())])
}

struct Open {
    bus: Connection,
    session: OwnedObjectPath,
}

impl Open {
    async fn new() -> zbus::Result<Open> {
        let bus = Connection::session().await?;
        let (_, session): (OwnedVariant, OwnedObjectPath) = bus
            .call_method(
                Some(BUS_NAME),
                SERVICE_PATH,
                Some(SERVICE),
                "OpenSession",
                &("plain", Variant::from("")),
            )
            .await?
            .body()
            .deserialize()?;
        Ok(Open { bus, session })
    }

    async fn call<R>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &(impl serde::Serialize + zbus::DynamicType),
    ) -> zbus::Result<R>
    where
        R: for<'d> serde::Deserialize<'d> + zbus::Type,
    {
        self.bus
            .call_method(Some(BUS_NAME), path, Some(interface), method, body)
            .await?
            .body()
            .deserialize()
    }

    async fn locked(&self, path: &str, interface: &str) -> zbus::Result<bool> {
        let value: OwnedVariant = self
            .call(path, "org.freedesktop.DBus.Properties", "Get", &(interface, "Locked"))
            .await?;
        bool::try_from(value)
    }

    /// Runs the prompt at `path` ("/": none) and waits for its `Completed`.
    async fn prompt(&self, path: &OwnedObjectPath) -> zbus::Result<Option<OwnedVariant>> {
        if path.as_str() == "/" {
            return Ok(None);
        }
        let prompt = zbus::proxy::Builder::<zbus::Proxy<'_>>::new(&self.bus)
            .destination(BUS_NAME)
            .path(path.as_str())
            .interface(PROMPT)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await?;
        // Listening before asking: the answer can come at once.
        let mut completed = pin!(prompt.receive_signal("Completed").await?);
        prompt.call_method("Prompt", &("",)).await?;
        let message = std::future::poll_fn(|cx| completed.as_mut().poll_next(cx))
            .await
            .ok_or_else(|| failure("the keyring prompt went away"))?;
        let (dismissed, result): (bool, OwnedVariant) = message.body().deserialize()?;
        if dismissed {
            return Err(failure("the keyring prompt was dismissed"));
        }
        Ok(Some(result))
    }

    async fn unlock(&self, path: &OwnedObjectPath) -> zbus::Result<()> {
        let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
            self.call(SERVICE_PATH, SERVICE, "Unlock", &(vec![path],)).await?;
        self.prompt(&prompt).await?;
        Ok(())
    }

    /// The collection with the `default` alias, made if there is none.
    async fn default_collection(&self) -> zbus::Result<OwnedObjectPath> {
        let path: OwnedObjectPath = self.call(SERVICE_PATH, SERVICE, "ReadAlias", &(DEFAULT_ALIAS,)).await?;
        if path.as_str() != "/" {
            return Ok(path);
        }
        let properties = HashMap::from([("org.freedesktop.Secret.Collection.Label", Variant::from(DEFAULT_LABEL))]);
        let (path, prompt): (OwnedObjectPath, OwnedObjectPath) = self
            .call(SERVICE_PATH, SERVICE, "CreateCollection", &(properties, DEFAULT_ALIAS))
            .await?;
        match self.prompt(&prompt).await? {
            Some(made) => OwnedObjectPath::try_from(made),
            None => Ok(path),
        }
    }

    async fn search(&self, collection: &str, attributes: &HashMap<&str, String>) -> zbus::Result<Vec<OwnedObjectPath>> {
        self.call(collection, COLLECTION, "SearchItems", &(attributes,)).await
    }
}

/// The secret stored under `name`, if any.
pub fn get(name: &str) -> Result<Option<String>> {
    zbus::block_on(async {
        let k = Open::new().await.map_err(unavailable)?;
        let stored = async {
            let Some(item) = k
                .search(&k.default_collection().await?, &attributes(name))
                .await?
                .into_iter()
                .next()
            else {
                return Ok(None);
            };
            if k.locked(&item, ITEM).await? {
                k.unlock(&item).await?;
            }
            let (_, _, value, _): Secret = k.call(&item, ITEM, "GetSecret", &(&k.session,)).await?;
            zbus::Result::Ok(Some((item, value)))
        }
        .await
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
        let encoded = (&k.session, Vec::<u8>::new(), encode(&secret), CONTENT_TYPE);
        let _: zbus::Result<()> = k.call(&item, ITEM, "SetSecret", &(encoded,)).await;
        Ok(Some(secret))
    })
}

/// Stores (or replaces) the secret `name`.
pub fn set(name: &str, label: &str, secret: &str) -> Result<()> {
    zbus::block_on(async {
        let k = Open::new().await.map_err(unavailable)?;
        async {
            let collection = k.default_collection().await?;
            if k.locked(&collection, COLLECTION).await? {
                k.unlock(&collection).await?;
            }
            let properties = HashMap::from([
                ("org.freedesktop.Secret.Item.Label", Variant::from(label.to_string())),
                (
                    "org.freedesktop.Secret.Item.Attributes",
                    Variant::from(attributes(name)),
                ),
            ]);
            let secret = (&k.session, Vec::<u8>::new(), encode(secret), CONTENT_TYPE);
            let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = k
                .call(&collection, COLLECTION, "CreateItem", &(properties, secret, true))
                .await?;
            k.prompt(&prompt).await?;
            zbus::Result::Ok(())
        }
        .await
        .map_err(unavailable)
    })
}

/// Removes the secret `name`; whether there was one.
pub fn delete(name: &str) -> Result<bool> {
    zbus::block_on(async {
        let k = Open::new().await.map_err(unavailable)?;
        async {
            let mut any = false;
            for item in k.search(&k.default_collection().await?, &attributes(name)).await? {
                let prompt: OwnedObjectPath = k.call(&item, ITEM, "Delete", &()).await?;
                k.prompt(&prompt).await?;
                any = true;
            }
            zbus::Result::Ok(any)
        }
        .await
        .map_err(unavailable)
    })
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
}
