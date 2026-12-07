//! The OS keyring, where a tool may keep its login.

use anyhow::Result;

/// One entry of the OS keyring, holding text.
pub trait Keyring: Sync {
    /// Whether there is a keyring to use; a host without a desktop session,
    /// such as a container, has none.
    fn available(&self) -> Result<bool>;
    /// The text of the entry; None when there is no entry.
    fn get(&self) -> Result<Option<String>>;
    /// Stores `secret` in the entry, creating it if there is none.
    fn set(&self, secret: &str) -> Result<()>;
    /// Deletes the entry, if there is one.
    fn delete(&self) -> Result<()>;
}

#[cfg(target_os = "linux")]
pub use secret_service::SecretService;

#[cfg(target_os = "linux")]
mod secret_service {
    use std::collections::HashMap;
    use std::time::Duration;

    use anyhow::{Context, Result, bail};
    use zbus::blocking::connection::Builder;
    use zbus::blocking::fdo::DBusProxy;
    use zbus::blocking::{Connection, Proxy};
    use zbus::names::BusName;
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

    use super::Keyring;

    const BUS_NAME: &str = "org.freedesktop.secrets";
    const SERVICE_PATH: &str = "/org/freedesktop/secrets";
    const LOGIN_COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
    const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
    const SERVICE: &str = "org.freedesktop.Secret.Service";
    const COLLECTION: &str = "org.freedesktop.Secret.Collection";
    const ITEM: &str = "org.freedesktop.Secret.Item";
    const PROMPT: &str = "org.freedesktop.Secret.Prompt";
    /// The content type go-keyring gives its secrets.
    const CONTENT_TYPE: &str = "text/plain; charset=utf8";
    /// How long a method call may take. Waiting for the user to answer a
    /// prompt is not a method call, so it has no limit.
    const METHOD_TIMEOUT: Duration = Duration::from_secs(25);

    /// A secret as the Secret Service passes it: the session, its
    /// parameters, the value and its content type.
    type Secret<'a> = (OwnedObjectPath, Vec<u8>, &'a [u8], &'a str);

    /// An entry of the freedesktop Secret Service, which programs using
    /// zalando/go-keyring, such as agy, find by its `service` and `username`
    /// attributes. It is read and written as go-keyring does, in the same
    /// collection, so that each finds what the other wrote.
    pub struct SecretService {
        service: &'static str,
        user: &'static str,
    }

    impl SecretService {
        pub const fn new(service: &'static str, user: &'static str) -> Self {
            Self { service, user }
        }

        fn attributes(&self) -> HashMap<&'static str, &'static str> {
            HashMap::from([("service", self.service), ("username", self.user)])
        }
    }

    impl Keyring for SecretService {
        fn available(&self) -> Result<bool> {
            let Ok(conn) = Connection::session() else {
                return Ok(false);
            };
            let dbus = DBusProxy::new(&conn)?;
            if dbus.name_has_owner(BusName::try_from(BUS_NAME)?)? {
                return Ok(true);
            }
            let activatable = dbus.list_activatable_names()?;
            Ok(activatable.iter().any(|name| name.as_str() == BUS_NAME))
        }

        fn get(&self) -> Result<Option<String>> {
            let client = Client::connect()?;
            let collection = client.collection()?;
            let Some(item) = client
                .search(collection, &self.attributes())?
                .into_iter()
                .next()
            else {
                return Ok(None);
            };
            let session = client.open_session()?;
            client.unlock(item.as_ref())?;
            let (_, _, value, _): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) = client
                .proxy(item.as_ref(), ITEM)?
                .call("GetSecret", &session)?;
            String::from_utf8(value)
                .map(Some)
                .context("the keyring entry is not UTF-8 text")
        }

        fn set(&self, secret: &str) -> Result<()> {
            let client = Client::connect()?;
            let collection = client.collection()?;
            let session = client.open_session()?;
            let label = format!("Password for '{}' on '{}'", self.user, self.service);
            let properties = HashMap::from([
                ("org.freedesktop.Secret.Item.Label", Value::from(label)),
                (
                    "org.freedesktop.Secret.Item.Attributes",
                    Value::from(self.attributes()),
                ),
            ]);
            let secret: Secret = (session, Vec::new(), secret.as_bytes(), CONTENT_TYPE);
            let replace = true;
            let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = client
                .proxy(collection, COLLECTION)?
                .call("CreateItem", &(properties, secret, replace))?;
            client.prompt(prompt)
        }

        fn delete(&self) -> Result<()> {
            let client = Client::connect()?;
            let collection = client.collection()?;
            // go-keyring deletes the first entry it finds; delete them all,
            // so that it finds none.
            for item in client.search(collection, &self.attributes())? {
                let prompt: OwnedObjectPath =
                    client.proxy(item.as_ref(), ITEM)?.call("Delete", &())?;
                client.prompt(prompt)?;
            }
            Ok(())
        }
    }

    /// A connection to the Secret Service. Sessions it opens close when it
    /// disconnects.
    struct Client {
        conn: Connection,
    }

    impl Client {
        fn connect() -> Result<Self> {
            let conn = Builder::session()?.method_timeout(METHOD_TIMEOUT).build()?;
            Ok(Self { conn })
        }

        fn proxy<'a>(&self, path: ObjectPath<'a>, interface: &'static str) -> Result<Proxy<'a>> {
            Ok(Proxy::new(&self.conn, BUS_NAME, path, interface)?)
        }

        fn service(&self) -> Result<Proxy<'static>> {
            self.proxy(ObjectPath::from_static_str_unchecked(SERVICE_PATH), SERVICE)
        }

        /// The collection go-keyring uses, unlocked: `login` if there is
        /// one, as in GNOME, or else the default collection.
        fn collection(&self) -> Result<ObjectPath<'static>> {
            let collections: Vec<OwnedObjectPath> = self.service()?.get_property("Collections")?;
            let path = if collections
                .iter()
                .any(|path| path.as_str() == LOGIN_COLLECTION)
            {
                LOGIN_COLLECTION
            } else {
                DEFAULT_COLLECTION
            };
            let collection = ObjectPath::from_static_str_unchecked(path);
            self.unlock(collection.clone())?;
            Ok(collection)
        }

        /// The items in `collection` with `attributes`.
        fn search(
            &self,
            collection: ObjectPath<'_>,
            attributes: &HashMap<&str, &str>,
        ) -> Result<Vec<OwnedObjectPath>> {
            Ok(self
                .proxy(collection, COLLECTION)?
                .call("SearchItems", attributes)?)
        }

        /// A session that passes secrets unencrypted, as go-keyring's does:
        /// only the user's own processes are on the session bus.
        fn open_session(&self) -> Result<OwnedObjectPath> {
            let (_, session): (OwnedValue, OwnedObjectPath) = self
                .service()?
                .call("OpenSession", &("plain", Value::from("")))?;
            Ok(session)
        }

        /// Unlocks the collection or item at `path`, asking the user if the
        /// Secret Service needs to.
        fn unlock(&self, path: ObjectPath<'_>) -> Result<()> {
            let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
                self.service()?.call("Unlock", &vec![path])?;
            self.prompt(prompt)
        }

        /// Shows the prompt at `path`, unless it is `/` for none, and waits
        /// until the user answers it.
        fn prompt(&self, path: OwnedObjectPath) -> Result<()> {
            if path.as_str() == "/" {
                return Ok(());
            }
            let prompt = self.proxy(path.into(), PROMPT)?;
            let mut completed = prompt.receive_signal("Completed")?;
            // No window to place the prompt over.
            prompt.call::<_, _, ()>("Prompt", &"")?;
            let message = completed
                .next()
                .context("the keyring closed before its prompt was answered")?;
            let (dismissed, _): (bool, OwnedValue) = message.body().deserialize()?;
            if dismissed {
                bail!("the keyring prompt was dismissed");
            }
            Ok(())
        }
    }
}

/// A [`Keyring`] for tests: one entry, in memory.
#[cfg(test)]
pub mod fake {
    use std::sync::Mutex;

    use anyhow::Result;

    use super::Keyring;

    pub struct FakeKeyring {
        available: bool,
        secret: Mutex<Option<String>>,
    }

    impl FakeKeyring {
        /// A keyring with no entry, leaked to give the `'static` reference
        /// [`crate::agy::AgyConfig`] holds.
        pub fn new() -> &'static Self {
            Self::leak(true)
        }

        /// No keyring at all, as on a host without a desktop session.
        pub fn unavailable() -> &'static Self {
            Self::leak(false)
        }

        fn leak(available: bool) -> &'static Self {
            Box::leak(Box::new(Self {
                available,
                secret: Mutex::new(None),
            }))
        }

        pub fn secret(&self) -> Option<String> {
            self.secret.lock().unwrap().clone()
        }
    }

    impl Keyring for FakeKeyring {
        fn available(&self) -> Result<bool> {
            Ok(self.available)
        }

        fn get(&self) -> Result<Option<String>> {
            assert!(self.available, "no keyring");
            Ok(self.secret())
        }

        fn set(&self, secret: &str) -> Result<()> {
            assert!(self.available, "no keyring");
            *self.secret.lock().unwrap() = Some(secret.to_owned());
            Ok(())
        }

        fn delete(&self) -> Result<()> {
            assert!(self.available, "no keyring");
            *self.secret.lock().unwrap() = None;
            Ok(())
        }
    }
}
