//! The freedesktop Secret Service API over the session bus, through `zbus`.
//!
//! The session uses the `plain` algorithm: the secret travels unencrypted over the
//! user's own session bus, which only the user's processes can reach (as with
//! `secret-tool`'s fallback). Items go in the default collection; when it is locked,
//! the keyring's own unlock prompt is shown and awaited.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zeroize::Zeroizing;

use crate::{MAX_SECRET, SecretError, SecretStore, valid_name};

const DESTINATION: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
const ITEM: &str = "org.freedesktop.Secret.Item";
const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
/// How long the user has to answer the keyring's unlock prompt.
const PROMPT_WAIT: Duration = Duration::from_secs(300);

/// The Secret Service on the user's session bus, for application `app`.
#[derive(Debug, Clone)]
pub struct SecretService {
    app: String,
}

/// A secret as the API sends it: session, parameters, value, content type.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

fn failed(error: impl std::fmt::Display) -> SecretError {
    SecretError::Failed(error.to_string())
}

impl SecretService {
    pub fn new(app: impl Into<String>) -> Self {
        Self { app: app.into() }
    }

    fn attributes<'a>(&'a self, name: &'a str) -> HashMap<&'a str, &'a str> {
        HashMap::from([("application", self.app.as_str()), ("vmcraft-secret", name)])
    }
}

struct Session {
    connection: Connection,
    path: OwnedObjectPath,
}

impl Session {
    fn open() -> Result<Self, SecretError> {
        let connection =
            Connection::session().map_err(|e| SecretError::Unavailable(e.to_string()))?;
        let (_, path): (OwnedValue, OwnedObjectPath) = proxy(&connection, SERVICE_PATH, SERVICE)?
            .call("OpenSession", &("plain", Value::from("")))
            .map_err(|e| SecretError::Unavailable(e.to_string()))?;
        Ok(Self { connection, path })
    }

    fn service(&self) -> Result<Proxy<'_>, SecretError> {
        proxy(&self.connection, SERVICE_PATH, SERVICE)
    }

    /// Shows the keyring's prompt at `prompt` (unless it is `/`, no prompt) and waits
    /// for its answer.
    fn prompt(&self, prompt: &OwnedObjectPath) -> Result<OwnedValue, SecretError> {
        if prompt.as_str() == "/" {
            return Ok(OwnedValue::from(0_u32));
        }
        let proxy = proxy(&self.connection, prompt.as_str(), PROMPT)?;
        let mut completed = proxy.receive_signal("Completed").map_err(failed)?;
        proxy.call_method("Prompt", &("",)).map_err(failed)?;
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(completed.next());
        });
        let message = receiver
            .recv_timeout(PROMPT_WAIT)
            .map_err(|_| SecretError::Locked)?
            .ok_or(SecretError::Locked)?;
        let (dismissed, result): (bool, OwnedValue) =
            message.body().deserialize().map_err(failed)?;
        if dismissed {
            return Err(SecretError::Locked);
        }
        Ok(result)
    }

    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> Result<(), SecretError> {
        if objects.is_empty() {
            return Ok(());
        }
        let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = self
            .service()?
            .call("Unlock", &(objects,))
            .map_err(failed)?;
        self.prompt(&prompt).map(|_| ())
    }
}

fn proxy<'a>(
    connection: &'a Connection,
    path: &'a str,
    interface: &'a str,
) -> Result<Proxy<'a>, SecretError> {
    Proxy::new(connection, DESTINATION, path, interface).map_err(failed)
}

impl SecretStore for SecretService {
    fn get(&self, name: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
        if !valid_name(name) {
            return Err(SecretError::Name);
        }
        let session = Session::open()?;
        let (mut unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = session
            .service()?
            .call("SearchItems", &(self.attributes(name),))
            .map_err(failed)?;
        if unlocked.is_empty() && !locked.is_empty() {
            session.unlock(locked.clone())?;
            unlocked = locked;
        }
        let Some(item) = unlocked.into_iter().next() else {
            return Ok(None);
        };
        let items: Vec<ObjectPath<'_>> = vec![item.as_ref()];
        let mut secrets: HashMap<OwnedObjectPath, Secret> = session
            .service()?
            .call("GetSecrets", &(items, session.path.as_ref()))
            .map_err(failed)?;
        let Some((_, _, value, _)) = secrets.remove(&item) else {
            return Ok(None);
        };
        let value = Zeroizing::new(value);
        if value.len() > MAX_SECRET {
            return Err(SecretError::Failed("the stored secret is too large".into()));
        }
        let text = std::str::from_utf8(&value)
            .map_err(|_| SecretError::Failed("the stored secret isn't text".into()))?;
        Ok(Some(Zeroizing::new(text.to_owned())))
    }

    fn set(&self, name: &str, label: &str, value: &str) -> Result<(), SecretError> {
        if !valid_name(name) {
            return Err(SecretError::Name);
        }
        let session = Session::open()?;
        let create = || -> Result<(OwnedObjectPath, OwnedObjectPath), zbus::Error> {
            let collection = Proxy::new(
                &session.connection,
                DESTINATION,
                DEFAULT_COLLECTION,
                COLLECTION,
            )?;
            let properties: HashMap<&str, Value<'_>> = HashMap::from([
                ("org.freedesktop.Secret.Item.Label", Value::from(label)),
                (
                    "org.freedesktop.Secret.Item.Attributes",
                    Value::from(self.attributes(name)),
                ),
            ]);
            let secret = (
                session.path.as_ref(),
                Vec::<u8>::new(),
                value.as_bytes(),
                "text/plain",
            );
            collection.call("CreateItem", &(properties, secret, true))
        };
        let (item, prompt) = match create() {
            Ok(made) => made,
            // A keyring with no default collection yet: make one (the keyring asks for
            // its password), then try again.
            Err(zbus::Error::MethodError(error, _, _))
                if matches!(
                    error.as_str(),
                    "org.freedesktop.Secret.Error.NoSuchObject"
                        | "org.freedesktop.DBus.Error.UnknownObject"
                        | "org.freedesktop.DBus.Error.UnknownMethod"
                ) =>
            {
                let properties: HashMap<&str, Value<'_>> = HashMap::from([(
                    "org.freedesktop.Secret.Collection.Label",
                    Value::from("Login"),
                )]);
                let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = session
                    .service()?
                    .call("CreateCollection", &(properties, "default"))
                    .map_err(failed)?;
                session.prompt(&prompt)?;
                create().map_err(failed)?
            }
            Err(e) => return Err(failed(e)),
        };
        if item.as_str() == "/" {
            // The collection was locked: the prompt unlocks it and makes the item.
            session.prompt(&prompt)?;
        }
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<(), SecretError> {
        if !valid_name(name) {
            return Err(SecretError::Name);
        }
        let session = Session::open()?;
        let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = session
            .service()?
            .call("SearchItems", &(self.attributes(name),))
            .map_err(failed)?;
        if !locked.is_empty() {
            session.unlock(locked.clone())?;
        }
        for item in unlocked.into_iter().chain(locked) {
            let prompt: OwnedObjectPath = proxy(&session.connection, item.as_str(), ITEM)?
                .call("Delete", &())
                .map_err(failed)?;
            if prompt.as_str() != "/" {
                session.prompt(&prompt)?;
            }
        }
        Ok(())
    }
}
