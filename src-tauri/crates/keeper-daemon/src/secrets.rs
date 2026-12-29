//! `keeperd`'s keychain port (story E05 S1, decision D-2): where the device
//! credential of the agents server (`agents-server/<server>`) is read, so
//! `keeperd`'s own `Hq` opens this device's domains with no window.
//!
//! - Linux: keeper's one rule (`crate::linux_secrets`, shared with the
//!   window since the E05 S1 security review, finding 3): the freedesktop
//!   **Secret Service**, and the kernel's keyutils session keyring beside it,
//!   whose copy wins a read. Under a user service manager keeperd's session
//!   keyring may not be the login session's; a credential only there reads
//!   as no credential. Reads are quiet ([`Secrets::get`]: a locked item is an
//!   error, no prompt) except the one start check ([`Secrets::get_prompting`]).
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
    /// Read `key` without asking the desktop for anything: a locked item is
    /// an error, never an unlock prompt (every read but [`Secrets::get_prompting`]).
    fn get(&self, key: &str) -> Result<Option<String>, SecretError>;
    /// Read `key`, unlocking a locked item (the desktop's prompt, bounded):
    /// keeperd's one start check, at most once per start (finding 2).
    fn get_prompting(&self, key: &str) -> Result<Option<String>, SecretError> {
        self.get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError>;
    fn delete(&self, key: &str) -> Result<(), SecretError>;
    /// Whether this store is backed by [`crate::linux_secrets`] on the
    /// desktop session bus (so [`crate::daemon_hq::DaemonHq`] should run the
    /// D-Bus keyring change watcher, while test doubles spawn no watcher).
    fn is_linux_secret_service(&self) -> bool {
        false
    }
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
    //! The window's own rule (`crate::linux_secrets`): the Secret Service,
    //! and the keyutils copy beside it that wins a read, so keeperd and the
    //! window agree on a token either of them rotated (finding 3). Every read
    //! but the start check's is quiet (finding 2).

    use super::{SecretError, Secrets};
    use crate::linux_secrets;

    pub(super) struct SecretService;

    impl Secrets for SecretService {
        fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
            linux_secrets::get_quiet(key).map_err(SecretError)
        }
        fn get_prompting(&self, key: &str) -> Result<Option<String>, SecretError> {
            linux_secrets::get(key).map_err(SecretError)
        }
        fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
            linux_secrets::set(key, value).map_err(SecretError)
        }
        fn delete(&self, key: &str) -> Result<(), SecretError> {
            linux_secrets::delete(key).map_err(SecretError)
        }
        fn is_linux_secret_service(&self) -> bool {
            true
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
