//! `keeperd`'s keychain port (story E05 S1, decision D-2): where the device
//! credential of the agents server (`agents-server/<server>`) is read, so
//! `keeperd`'s own `Hq` opens this device's domains with no window.
//!
//! - Linux: the freedesktop **Secret Service** only, with the items' own
//!   attributes as keeper's window stores them (`service` =
//!   `dev.tgorka.keeper`, `username` = the key, `target` = `default`) and the
//!   same bound on the desktop's unlock prompt. The window keeps a second
//!   store, the kernel's keyutils session keyring, for desktops with no Secret
//!   Service; `keeperd` never reads it (another session's keyring, under a
//!   user service manager). A credential kept only there reads as "the secret
//!   store did not answer", and the domains stay closed.
//! - macOS: `keyring`'s apple-native backend under the same service (owed: not
//!   run on a Mac by this story).
//!
//! A D-Bus failure, a locked keyring nobody unlocks, or a store that is not
//! there is an `Err` ([`SecretError`]): never an answer of "no credential".
//!
//! A debug build alone takes `KEEPER_TEST_SECRETS=<file>`, a JSON object of
//! keys to values read as the whole store, so a test of the real process
//! holds a paired credential with no desktop keyring; a file that does not
//! read is the store not answering. A release build has no such seam (as
//! `KEEPER_TEST_DUMPABLE`, `KEEPER_SHELL_BIN`).

use std::sync::Arc;

/// The service every keeper item is stored under (the window's
/// `KEYCHAIN_SERVICE`).
pub const SERVICE: &str = "dev.tgorka.keeper";

/// The debug build's variable naming the test store's file.
pub const TEST_SECRETS_VAR: &str = "KEEPER_TEST_SECRETS";

/// A secret store that did not answer; never carries a secret's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretError(pub String);

impl std::fmt::Display for SecretError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the secret store is not answering: {}", self.0)
    }
}

impl std::error::Error for SecretError {}

/// One secret store, by key.
pub trait Secrets: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError>;
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError>;
    fn delete(&self, key: &str) -> Result<(), SecretError>;
}

/// This install's store: the debug build's test file when named, else the
/// platform's.
#[must_use]
pub fn this_install() -> Arc<dyn Secrets> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os(TEST_SECRETS_VAR) {
        tracing::warn!(
            target: "keeper::daemon",
            "a debug build reads its secrets from {TEST_SECRETS_VAR}"
        );
        return Arc::new(TestFile(std::path::PathBuf::from(path)));
    }
    platform()
}

#[cfg(target_os = "linux")]
fn platform() -> Arc<dyn Secrets> {
    Arc::new(linux::SecretService)
}

#[cfg(target_os = "macos")]
fn platform() -> Arc<dyn Secrets> {
    Arc::new(macos::Keychain)
}

#[cfg(target_os = "linux")]
mod linux {
    //! The Secret Service over D-Bus, as the window's
    //! `linux_secrets::SecretServiceStore` keeps it: get, set and delete,
    //! never its keyutils half.

    use std::collections::HashMap;

    use dbus_secret_service::{EncryptionType, SecretService as Service};

    use super::{SecretError, Secrets, SERVICE};

    /// How long a call waits on the desktop's unlock prompt (the window's
    /// `PROMPT_SECONDS`).
    const PROMPT_SECONDS: u64 = 60;

    /// The label of a login keyring created where none exists.
    const LOGIN_COLLECTION_LABEL: &str = "Login";

    pub(super) struct SecretService;

    fn connect() -> Result<Service, dbus_secret_service::Error> {
        Service::connect_with_max_prompt_timeout(EncryptionType::Plain, PROMPT_SECONDS)
    }

    fn attributes(key: &str) -> HashMap<&str, &str> {
        HashMap::from([
            ("service", SERVICE),
            ("username", key),
            ("target", "default"),
        ])
    }

    fn worded(what: &'static str) -> impl Fn(dbus_secret_service::Error) -> SecretError {
        move |error| SecretError(format!("could not {what} secret: {error}"))
    }

    impl Secrets for SecretService {
        fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
            let worded = worded("read");
            let ss = connect().map_err(&worded)?;
            let found = ss.search_items(attributes(key)).map_err(&worded)?;
            let item = if let Some(item) = found.unlocked.first() {
                item
            } else if let Some(item) = found.locked.first() {
                item.unlock().map_err(&worded)?;
                item
            } else {
                return Ok(None);
            };
            let bytes = item.get_secret().map_err(&worded)?;
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| SecretError("could not read secret: it is not text".to_owned()))
        }

        fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
            let worded = worded("store");
            let ss = connect().map_err(&worded)?;
            let found = ss.search_items(attributes(key)).map_err(&worded)?;
            if let Some(item) = found.unlocked.first() {
                return item
                    .set_secret(value.as_bytes(), "text/plain")
                    .map_err(&worded);
            }
            if let Some(item) = found.locked.first() {
                item.unlock().map_err(&worded)?;
                return item
                    .set_secret(value.as_bytes(), "text/plain")
                    .map_err(&worded);
            }
            let collection = match ss.get_default_collection() {
                Err(dbus_secret_service::Error::NoResult) => {
                    ss.create_collection(LOGIN_COLLECTION_LABEL, "default")
                }
                other => other,
            }
            .map_err(&worded)?;
            collection.ensure_unlocked().map_err(&worded)?;
            collection
                .create_item(
                    &format!("keeper: {key}"),
                    attributes(key),
                    value.as_bytes(),
                    true,
                    "text/plain",
                )
                .map(drop)
                .map_err(&worded)
        }

        fn delete(&self, key: &str) -> Result<(), SecretError> {
            let worded = worded("delete");
            let ss = connect().map_err(&worded)?;
            let found = ss.search_items(attributes(key)).map_err(&worded)?;
            for item in found.unlocked.iter().chain(found.locked.iter()) {
                item.delete().map_err(&worded)?;
            }
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    //! The login keychain through `keyring`'s apple-native backend, under
    //! keeper's service (owed: run on a Mac).

    use keyring::{Entry, Error};

    use super::{SecretError, Secrets, SERVICE};

    pub(super) struct Keychain;

    fn entry(key: &str) -> Result<Entry, SecretError> {
        Entry::new(SERVICE, key)
            .map_err(|error| SecretError(format!("could not open keychain entry: {error}")))
    }

    impl Secrets for Keychain {
        fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
            match entry(key)?.get_password() {
                Ok(secret) => Ok(Some(secret)),
                Err(Error::NoEntry) => Ok(None),
                Err(error) => Err(SecretError(format!("could not read secret: {error}"))),
            }
        }

        fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
            entry(key)?
                .set_password(value)
                .map_err(|error| SecretError(format!("could not store secret: {error}")))
        }

        fn delete(&self, key: &str) -> Result<(), SecretError> {
            match entry(key)?.delete_credential() {
                Ok(()) | Err(Error::NoEntry) => Ok(()),
                Err(error) => Err(SecretError(format!("could not delete secret: {error}"))),
            }
        }
    }
}

/// The debug build's test store: a JSON object of keys to values in one
/// file, read at every call; a file that does not read (missing, not an
/// object) is a store that does not answer.
#[cfg(debug_assertions)]
struct TestFile(std::path::PathBuf);

#[cfg(debug_assertions)]
impl TestFile {
    fn read(&self) -> Result<serde_json::Map<String, serde_json::Value>, SecretError> {
        let bytes = std::fs::read(&self.0)
            .map_err(|error| SecretError(format!("the test store: {error}")))?;
        match serde_json::from_slice(&bytes) {
            Ok(serde_json::Value::Object(map)) => Ok(map),
            _ => Err(SecretError(
                "the test store is not a JSON object".to_owned(),
            )),
        }
    }

    fn write(&self, map: serde_json::Map<String, serde_json::Value>) -> Result<(), SecretError> {
        let bytes = serde_json::to_vec(&serde_json::Value::Object(map))
            .map_err(|error| SecretError(format!("the test store: {error}")))?;
        std::fs::write(&self.0, bytes)
            .map_err(|error| SecretError(format!("the test store: {error}")))
    }
}

#[cfg(debug_assertions)]
impl Secrets for TestFile {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        Ok(self
            .read()?
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned))
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        let mut map = self.read()?;
        map.insert(key.to_owned(), serde_json::Value::from(value));
        self.write(map)
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        let mut map = self.read()?;
        map.remove(key);
        self.write(map)
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{Secrets, TestFile};

    /// The debug build's test store reads, writes and deletes one key; a
    /// missing file is a store that does not answer, never "no credential".
    #[test]
    fn the_test_store_answers_or_errs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.json");
        let store = TestFile(path.clone());
        assert!(store.get("agents-server/x").is_err(), "no file: no answer");
        std::fs::write(&path, br#"{"agents-server/x": "item"}"#).unwrap();
        assert_eq!(
            store.get("agents-server/x").unwrap().as_deref(),
            Some("item")
        );
        assert_eq!(store.get("other").unwrap(), None);
        store.set("other", "v").unwrap();
        assert_eq!(store.get("other").unwrap().as_deref(), Some("v"));
        store.delete("other").unwrap();
        assert_eq!(store.get("other").unwrap(), None);
        std::fs::write(&path, b"[]").unwrap();
        assert!(store.get("agents-server/x").is_err());
    }
}
