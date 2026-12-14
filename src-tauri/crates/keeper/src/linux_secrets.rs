//! The Linux half of `DesktopPlatform`'s keychain port (Lane L).
//!
//! Two stores, one decision: the freedesktop **Secret Service** (gnome-keyring,
//! KWallet — what Omarchy and most desktops run) whenever one answers on the
//! session bus, so a login survives a reboot; the kernel **keyutils** session
//! keyring where none does (a container, CI, a bare compositor with no keyring
//! daemon), whose keys end with the login session.
//!
//! With a Secret Service, keyutils stays as the second store:
//! - keeper before this stored every secret there, and such a secret is moved
//!   to the Secret Service on first read;
//! - a Secret Service that answers but will not store or hand out a secret (a
//!   locked login keyring nobody unlocks, a dismissed prompt) never fails a
//!   sign-in: the secret goes to keyutils with a warning, and is moved on the
//!   next read that finds the Secret Service willing.
//!
//! So a keyutils copy beside a Secret Service copy is always the newer one —
//! every write that reaches the Secret Service clears keyutils — and it wins.
//!
//! The memo in front of this (`ipc::KEYCHAIN_CACHE`) stays the caller's.

use std::collections::HashMap;
use std::sync::LazyLock;

use dbus_secret_service::{EncryptionType, SecretService};
use keyring::keyutils::KeyutilsCredential;
use keyring::{Entry, Error};

/// One secret store, by key, with its errors already worded (never a secret's
/// bytes).
trait Store {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
}

/// How long keeper waits on the desktop's unlock prompt (a locked login
/// keyring) before it gives up on the Secret Service for that call. The
/// library's own default is a year: the thread that first touched a locked
/// item would hang on a prompter nobody answers.
const PROMPT_SECONDS: u64 = 60;

/// The Secret Service under one service name, over D-Bus. Items carry the
/// service and the key as attributes, in the `default` collection (the login
/// keyring); the secret crosses the local session bus in the clear, as
/// libsecret's own `plain` session does.
struct SecretServiceStore {
    service: &'static str,
}

impl SecretServiceStore {
    fn connect(&self) -> Result<SecretService, dbus_secret_service::Error> {
        SecretService::connect_with_max_prompt_timeout(EncryptionType::Plain, PROMPT_SECONDS)
    }

    fn attributes<'a>(&self, key: &'a str) -> HashMap<&'a str, &'a str> {
        HashMap::from([
            ("service", self.service),
            ("username", key),
            ("target", "default"),
        ])
    }
}

impl Store for SecretServiceStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        let worded = |error: dbus_secret_service::Error| format!("could not read secret: {error}");
        let ss = self.connect().map_err(worded)?;
        let found = ss.search_items(self.attributes(key)).map_err(worded)?;
        let item = if let Some(item) = found.unlocked.first() {
            item
        } else if let Some(item) = found.locked.first() {
            item.unlock().map_err(worded)?;
            item
        } else {
            return Ok(None);
        };
        let bytes = item.get_secret().map_err(worded)?;
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "could not read secret: it is not text".to_owned())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        let worded = |error: dbus_secret_service::Error| format!("could not store secret: {error}");
        let ss = self.connect().map_err(worded)?;
        let attributes = self.attributes(key);
        let found = ss.search_items(attributes.clone()).map_err(worded)?;
        if let Some(item) = found.unlocked.first() {
            return item
                .set_secret(value.as_bytes(), "text/plain")
                .map_err(worded);
        }
        if let Some(item) = found.locked.first() {
            item.unlock().map_err(worded)?;
            return item
                .set_secret(value.as_bytes(), "text/plain")
                .map_err(worded);
        }
        let collection = ss.get_default_collection().map_err(worded)?;
        collection.ensure_unlocked().map_err(worded)?;
        collection
            .create_item(
                &format!("keeper: {key}"),
                attributes,
                value.as_bytes(),
                true,
                "text/plain",
            )
            .map(drop)
            .map_err(worded)
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        let worded =
            |error: dbus_secret_service::Error| format!("could not delete secret: {error}");
        let ss = self.connect().map_err(worded)?;
        let found = ss.search_items(self.attributes(key)).map_err(worded)?;
        for item in found.unlocked.iter().chain(found.locked.iter()) {
            item.delete().map_err(worded)?;
        }
        Ok(())
    }
}

/// The kernel keyutils session keyring under one service name.
struct KeyutilsStore {
    service: &'static str,
}

impl KeyutilsStore {
    fn entry(&self, key: &str) -> Result<Entry, String> {
        KeyutilsCredential::new_with_target(None, self.service, key)
            .map(|credential| Entry::new_with_credential(Box::new(credential)))
            .map_err(|error| format!("could not open keychain entry: {error}"))
    }
}

impl Store for KeyutilsStore {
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
/// search for an item that never exists: a search needs no unlocked
/// collection, so no prompt, and nothing is written. Any answer means the
/// service is there; a D-Bus failure (no session bus, no
/// `org.freedesktop.secrets`) means it is not. Each D-Bus call is bounded at
/// two seconds by the library.
fn secret_service_answers(store: &SecretServiceStore) -> bool {
    let answer = store.connect().and_then(|ss| {
        ss.search_items(store.attributes("keeper-store-probe"))
            .map(drop)
    });
    match answer {
        Ok(()) => true,
        Err(error) => {
            tracing::info!(%error, "secrets: no Secret Service answered; using the session keyring");
            false
        }
    }
}

/// The stores this process uses, chosen once.
struct Stores {
    primary: Box<dyn Store + Send + Sync>,
    /// keyutils beside a Secret Service primary: an older keeper's secrets,
    /// and the ones the Secret Service would not take.
    legacy: Option<KeyutilsStore>,
    /// Whether the primary keeps a secret across a reboot.
    persistent: bool,
}

static STORES: LazyLock<Stores> = LazyLock::new(|| {
    let service = crate::ipc::KEYCHAIN_SERVICE;
    let secret_service = SecretServiceStore { service };
    if secret_service_answers(&secret_service) {
        tracing::info!("secrets: stored in the Secret Service (kept across reboots)");
        Stores {
            primary: Box::new(secret_service),
            legacy: Some(KeyutilsStore { service }),
            persistent: true,
        }
    } else {
        tracing::warn!(
            "secrets: stored in the kernel session keyring; they end with this login session"
        );
        Stores {
            primary: Box::new(KeyutilsStore { service }),
            legacy: None,
            persistent: false,
        }
    }
});

fn legacy() -> Option<&'static dyn Store> {
    STORES.legacy.as_ref().map(|store| store as &dyn Store)
}

/// Whether this process keeps secrets across a reboot (a Secret Service
/// answered), or only until logout (the session keyring alone).
pub fn persistent() -> bool {
    STORES.persistent
}

/// Read a secret, moving one keyutils holds into the Secret Service.
pub fn get(key: &str) -> Result<Option<String>, String> {
    read(STORES.primary.as_ref(), legacy(), key)
}

/// Store a secret.
pub fn set(key: &str, value: &str) -> Result<(), String> {
    write(STORES.primary.as_ref(), legacy(), key, value)
}

/// Delete a secret from both stores.
pub fn delete(key: &str) -> Result<(), String> {
    remove(STORES.primary.as_ref(), legacy(), key)
}

/// The read rule. A keyutils copy wins over the Secret Service's: it is
/// either an older keeper's or one written while the Secret Service would not
/// take it, and newer either way (every write that reached the Secret Service
/// cleared keyutils). It is moved over the Secret Service's and cleared once
/// the Secret Service holds it, so a failed move loses nothing. A Secret
/// Service that cannot be read is an error only when keyutils has no copy.
fn read(
    primary: &dyn Store,
    legacy: Option<&dyn Store>,
    key: &str,
) -> Result<Option<String>, String> {
    let Some(legacy) = legacy else {
        return primary.get(key);
    };
    let secret = match legacy.get(key) {
        Ok(Some(secret)) => secret,
        Ok(None) => return primary.get(key),
        Err(error) => {
            tracing::debug!(%error, "secrets: the session keyring could not be read");
            return primary.get(key);
        }
    };
    match primary.set(key, &secret) {
        Ok(()) => {
            if let Err(error) = legacy.delete(key) {
                tracing::warn!(%error, "secrets: moved a secret to the Secret Service; the same copy stays in the session keyring");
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

/// The write rule. The primary, then no older keyutils copy left to win over
/// it on the next read: cleared, or — if keyutils will not delete — given the
/// same value. A Secret Service that will not store it (locked, prompt
/// dismissed or unanswered) is not a failed sign-in: keyutils keeps it, with a
/// warning, until a later read moves it.
fn write(
    primary: &dyn Store,
    legacy: Option<&dyn Store>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    let Some(legacy) = legacy else {
        return primary.set(key, value);
    };
    if let Err(error) = primary.set(key, value) {
        legacy.set(key, value).map_err(|_| error.clone())?;
        tracing::warn!(%error, "secrets: the Secret Service did not take a secret; kept in the session keyring until it does");
        return Ok(());
    }
    if let Err(error) = legacy.delete(key) {
        tracing::warn!(%error, "secrets: an older copy could not be cleared from the session keyring; overwriting it");
        legacy.set(key, value).map_err(|_| {
            format!("could not store secret: an older copy stays in the session keyring ({error})")
        })?;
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
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        held: Mutex<HashMap<String, String>>,
        refuse_reads: bool,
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
        fn value(&self, key: &str) -> Option<String> {
            self.held.lock().expect("lock").get(key).cloned()
        }
    }

    impl Store for Fake {
        fn get(&self, key: &str) -> Result<Option<String>, String> {
            if self.refuse_reads {
                return Err("locked".to_owned());
            }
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
    fn a_legacy_copy_written_while_the_secret_service_was_away_wins() {
        // A process that found no Secret Service signed in again into
        // keyutils; the Secret Service still holds the spent session.
        let ss = Fake::holding("token", "old");
        let keyutils = Fake::holding("token", "new");
        assert_eq!(
            read(&ss, Some(&keyutils), "token"),
            Ok(Some("new".to_owned()))
        );
        assert_eq!(ss.value("token").as_deref(), Some("new"), "moved over");
        assert!(!keyutils.has("token"), "and cleared");
    }

    #[test]
    fn a_secret_service_that_will_not_store_does_not_fail_the_sign_in() {
        let ss = Fake {
            refuse_writes: true,
            ..Fake::default()
        };
        let keyutils = Fake::default();
        write(&ss, Some(&keyutils), "token", "s3cret").expect("kept in keyutils");
        assert_eq!(
            read(&ss, Some(&keyutils), "token"),
            Ok(Some("s3cret".to_owned()))
        );
    }

    #[test]
    fn a_refused_write_replaces_an_older_secret_service_copy_on_read() {
        let ss = Fake {
            refuse_writes: true,
            ..Fake::holding("token", "old")
        };
        let keyutils = Fake::default();
        write(&ss, Some(&keyutils), "token", "new").expect("kept in keyutils");
        assert_eq!(
            read(&ss, Some(&keyutils), "token"),
            Ok(Some("new".to_owned()))
        );
    }

    #[test]
    fn an_unreadable_secret_service_answers_from_keyutils_or_errs() {
        let ss = Fake {
            refuse_reads: true,
            refuse_writes: true,
            ..Fake::default()
        };
        let keyutils = Fake::holding("token", "s3cret");
        assert_eq!(
            read(&ss, Some(&keyutils), "token"),
            Ok(Some("s3cret".to_owned()))
        );
        let empty = Fake::default();
        assert!(
            read(&ss, Some(&empty), "token").is_err(),
            "a locked secret is not a missing one"
        );
    }

    #[test]
    fn both_stores_refusing_a_write_is_an_error() {
        let ss = Fake {
            refuse_writes: true,
            ..Fake::default()
        };
        let keyutils = Fake {
            refuse_writes: true,
            ..Fake::default()
        };
        assert!(write(&ss, Some(&keyutils), "token", "v").is_err());
    }

    #[test]
    fn a_legacy_copy_that_will_not_delete_is_given_the_new_value() {
        let ss = Fake::default();
        let keyutils = Fake {
            refuse_deletes: true,
            ..Fake::holding("token", "old")
        };
        write(&ss, Some(&keyutils), "token", "new").expect("write");
        assert_eq!(keyutils.value("token").as_deref(), Some("new"));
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
