//! The Linux half of `DesktopPlatform`'s keychain port (Lane L).
//!
//! Two stores, one decision: the freedesktop **Secret Service** (gnome-keyring,
//! KWallet — what Omarchy and most desktops run) whenever one answers on the
//! session bus, so a login survives a reboot; the kernel **keyutils** session
//! keyring where none does (a container, CI, a bare compositor with no keyring
//! daemon), whose keys end with the login session.
//!
//! keeper before this stored every secret in keyutils. A secret found there and
//! not in the Secret Service is moved on first read: written to the Secret
//! Service, then deleted from keyutils — so the first launch of this build
//! keeps the session it had, and later reboots keep it too.
//!
//! The memo in front of this (`ipc::KEYCHAIN_CACHE`) stays the caller's.

use std::sync::LazyLock;

use keyring::keyutils::KeyutilsCredential;
use keyring::secret_service::SsCredential;
use keyring::{Entry, Error};

/// One secret store, by key, with keyring's errors already worded.
trait Store {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
}

/// Which keyring backend an entry is built on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    SecretService,
    Keyutils,
}

/// A keyring backend under one service name.
struct Keyring {
    service: &'static str,
    backend: Backend,
}

impl Keyring {
    fn entry(&self, key: &str) -> Result<Entry, String> {
        let entry = match self.backend {
            Backend::SecretService => SsCredential::new_with_target(None, self.service, key)
                .map(|credential| Entry::new_with_credential(Box::new(credential))),
            Backend::Keyutils => KeyutilsCredential::new_with_target(None, self.service, key)
                .map(|credential| Entry::new_with_credential(Box::new(credential))),
        };
        entry.map_err(|error| format!("could not open keychain entry: {error}"))
    }
}

impl Store for Keyring {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        match self.entry(key)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(Error::NoEntry) => Ok(None),
            Err(error) => Err(format!("could not read secret: {error}")),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.entry(key)?
            .set_password(value)
            .map_err(|error| format!("could not store secret: {error}"))
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(error) => Err(format!("could not delete secret: {error}")),
        }
    }
}

/// Whether a Secret Service answers on this session bus. Asked once, with a
/// lookup of an item that never exists: no prompt, no item written. Any
/// answer — found or not — means the service is there; a D-Bus failure
/// (no session bus, no `org.freedesktop.secrets`) means it is not.
fn secret_service_answers(service: &'static str) -> bool {
    let probe = Keyring {
        service,
        backend: Backend::SecretService,
    };
    match probe
        .entry("keeper-store-probe")
        .map(|entry| entry.get_password())
    {
        Ok(Ok(_)) | Ok(Err(Error::NoEntry)) => true,
        Ok(Err(error)) => {
            tracing::info!(%error, "secrets: no Secret Service answered; using the session keyring");
            false
        }
        Err(error) => {
            tracing::info!(%error, "secrets: Secret Service entry refused; using the session keyring");
            false
        }
    }
}

/// The stores this process uses, chosen once.
struct Stores {
    primary: Keyring,
    /// keyutils, read for a secret an older keeper left there, when the
    /// primary is the Secret Service.
    legacy: Option<Keyring>,
}

static STORES: LazyLock<Stores> = LazyLock::new(|| {
    let service = crate::ipc::KEYCHAIN_SERVICE;
    if secret_service_answers(service) {
        tracing::info!("secrets: stored in the Secret Service (kept across reboots)");
        Stores {
            primary: Keyring {
                service,
                backend: Backend::SecretService,
            },
            legacy: Some(Keyring {
                service,
                backend: Backend::Keyutils,
            }),
        }
    } else {
        tracing::warn!(
            "secrets: stored in the kernel session keyring; they end with this login session"
        );
        Stores {
            primary: Keyring {
                service,
                backend: Backend::Keyutils,
            },
            legacy: None,
        }
    }
});

fn legacy() -> Option<&'static dyn Store> {
    STORES.legacy.as_ref().map(|store| store as &dyn Store)
}

/// Read a secret, moving one an older keeper left in keyutils.
pub fn get(key: &str) -> Result<Option<String>, String> {
    read(&STORES.primary, legacy(), key)
}

/// Store a secret.
pub fn set(key: &str, value: &str) -> Result<(), String> {
    write(&STORES.primary, legacy(), key, value)
}

/// Delete a secret from both stores.
pub fn delete(key: &str) -> Result<(), String> {
    remove(&STORES.primary, legacy(), key)
}

/// The read rule. A legacy secret is returned either way; it is moved only
/// once the primary holds it, so a failed write loses nothing.
fn read(
    primary: &dyn Store,
    legacy: Option<&dyn Store>,
    key: &str,
) -> Result<Option<String>, String> {
    if let Some(secret) = primary.get(key)? {
        return Ok(Some(secret));
    }
    let Some(legacy) = legacy else {
        return Ok(None);
    };
    let secret = match legacy.get(key) {
        Ok(Some(secret)) => secret,
        Ok(None) => return Ok(None),
        Err(error) => {
            tracing::debug!(%error, "secrets: the session keyring could not be read for an older secret");
            return Ok(None);
        }
    };
    match primary.set(key, &secret) {
        Ok(()) => {
            if let Err(error) = legacy.delete(key) {
                tracing::warn!(%error, "secrets: moved a secret to the Secret Service; the old copy stays in the session keyring");
            } else {
                tracing::info!(
                    "secrets: moved a secret from the session keyring to the Secret Service"
                );
            }
        }
        Err(error) => {
            tracing::warn!(%error, "secrets: could not move a secret to the Secret Service; it stays in the session keyring");
        }
    }
    Ok(Some(secret))
}

/// The write rule: the primary, then no stale legacy copy left to be moved
/// back over it later.
fn write(
    primary: &dyn Store,
    legacy: Option<&dyn Store>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    primary.set(key, value)?;
    if let Some(legacy) = legacy {
        if let Err(error) = legacy.delete(key) {
            tracing::warn!(%error, "secrets: an older copy stays in the session keyring");
        }
    }
    Ok(())
}

/// The delete rule: both stores, or an error — a legacy copy that survives a
/// delete would come back on the next read.
fn remove(primary: &dyn Store, legacy: Option<&dyn Store>, key: &str) -> Result<(), String> {
    primary.delete(key)?;
    if let Some(legacy) = legacy {
        legacy.delete(key)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        held: Mutex<HashMap<String, String>>,
        refuse_writes: bool,
        refuse_deletes: bool,
    }

    impl Fake {
        fn holding(key: &str, value: &str) -> Self {
            let fake = Self::default();
            fake.held
                .lock()
                .expect("lock")
                .insert(key.to_owned(), value.to_owned());
            fake
        }
        fn has(&self, key: &str) -> bool {
            self.held.lock().expect("lock").contains_key(key)
        }
    }

    impl Store for Fake {
        fn get(&self, key: &str) -> Result<Option<String>, String> {
            Ok(self.held.lock().expect("lock").get(key).cloned())
        }
        fn set(&self, key: &str, value: &str) -> Result<(), String> {
            if self.refuse_writes {
                return Err("refused".to_owned());
            }
            self.held
                .lock()
                .expect("lock")
                .insert(key.to_owned(), value.to_owned());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<(), String> {
            if self.refuse_deletes {
                return Err("refused".to_owned());
            }
            self.held.lock().expect("lock").remove(key);
            Ok(())
        }
    }

    #[test]
    fn an_older_keyutils_secret_moves_to_the_secret_service_on_first_read() {
        let ss = Fake::default();
        let keyutils = Fake::holding("token", "s3cret");
        assert_eq!(
            read(&ss, Some(&keyutils), "token"),
            Ok(Some("s3cret".to_owned()))
        );
        assert!(ss.has("token"), "now in the Secret Service");
        assert!(!keyutils.has("token"), "and gone from keyutils");
    }

    #[test]
    fn a_refused_move_keeps_the_secret_where_it_was_and_still_answers() {
        let ss = Fake {
            refuse_writes: true,
            ..Fake::default()
        };
        let keyutils = Fake::holding("token", "s3cret");
        assert_eq!(
            read(&ss, Some(&keyutils), "token"),
            Ok(Some("s3cret".to_owned()))
        );
        assert!(keyutils.has("token"), "nothing lost");
    }

    #[test]
    fn the_primary_wins_over_a_stale_legacy_copy() {
        let ss = Fake::holding("token", "new");
        let keyutils = Fake::holding("token", "old");
        assert_eq!(
            read(&ss, Some(&keyutils), "token"),
            Ok(Some("new".to_owned()))
        );
    }

    #[test]
    fn a_write_clears_the_legacy_copy_so_it_cannot_return() {
        let ss = Fake::default();
        let keyutils = Fake::holding("token", "old");
        write(&ss, Some(&keyutils), "token", "new").expect("write");
        assert!(!keyutils.has("token"));
        assert_eq!(
            read(&ss, Some(&keyutils), "token"),
            Ok(Some("new".to_owned()))
        );
    }

    #[test]
    fn a_delete_that_leaves_a_legacy_copy_is_an_error() {
        let ss = Fake::holding("token", "a");
        let keyutils = Fake {
            refuse_deletes: true,
            ..Fake::holding("token", "a")
        };
        assert!(remove(&ss, Some(&keyutils), "token").is_err());
    }

    #[test]
    fn keyutils_alone_reads_and_writes_without_a_legacy_store() {
        let keyutils = Fake::default();
        write(&keyutils, None, "token", "v").expect("write");
        assert_eq!(read(&keyutils, None, "token"), Ok(Some("v".to_owned())));
        remove(&keyutils, None, "token").expect("delete");
        assert_eq!(read(&keyutils, None, "token"), Ok(None));
    }
}
