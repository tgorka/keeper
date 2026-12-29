//! The Linux keychain rule of keeper's window (`DesktopPlatform`'s port,
//! Lane L) and of `keeperd` (`crate::secrets`, story E05 S1): one rule, so a
//! secret one of them rotates is the one the other reads, whichever process
//! hosts keeper's core (the security review of E05 S1, finding 3).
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
//! Two secrets are never kept only in keyutils: the at-rest passphrase and
//! the saved recovery key (`keeper_core::platform::desktop::LastingSecret`),
//! whose loss cannot be undone. A write of one goes to the Secret Service or
//! fails, and without a Secret Service it is refused with Rust's sentence.
//! (The one keyutils write they see is [`clear_older_copy`] giving an older
//! copy that will not delete the new value, after the Secret Service took
//! it.) [`persistent`] — the one fact Settings and the key backup dialog
//! offer them by — is the same "a Secret Service answered" this file's write
//! rule refuses them by.
//!
//! An unlock prompt the person leaves alone is given up on after
//! [`PROMPT_SECONDS`]; interactive unlock prompting is gated to at most once
//! per lock episode ([`PromptGate`]) so repeated calls while the keyring stays
//! locked never raise unlock dialogs in a loop, and the gate resets as soon as
//! any Secret Service read sees the keyring unlocked. Every call here holds
//! its key's lock ([`KeyLocks`]): a read's move from keyutils and a write of
//! the same key cannot interleave, and calls on one key wait on its prompt one
//! at a time. A non-prompting call uses the single persistent D-Bus connection
//! and Secret Service session ([`PersistentSession`]), releasing that lock
//! before any bounded interactive prompt opens so an unanswered desktop dialog
//! never starves other keys.
//!
//! Store selection is dynamic rather than frozen once at process startup: when
//! a desktop session bus is configured (or the Secret Service has already
//! answered in this process), an unavailable or restarting Secret Service
//! daemon returns [`KEYRING_UNAVAILABLE`] rather than `Ok(None)` so `keeperd`
//! and the window never mistake a closed or restarting keyring for an unpaired
//! device, and automatically recover on the next call once the daemon answers.
//! Pure headless environments with no session bus continue using keyutils
//! alone.
//!
//! The memo in front of this (`ipc::KEYCHAIN_CACHE`) stays the caller's.
//!
//! `keeperd` reads quietly ([`get_quiet`]) everywhere but its one start
//! check: a locked Secret Service item or locked default collection is an
//! error there, never an unlock prompt, so a background service that asks
//! again never raises a dialog (finding 2), and a keyutils copy is returned
//! without being moved (the move writes the Secret Service, which may prompt).

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use dbus_secret_service::{EncryptionType, SecretService};
use keeper_core::platform::desktop::LastingSecret;
use keyring::keyutils::KeyutilsCredential;
use keyring::{Entry, Error};

/// One secret store, by key, with its errors already worded (never a secret's
/// bytes).
trait Store {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    /// [`Store::get`] that never asks the desktop to unlock anything: a
    /// locked item is an error. A store with no prompt reads as `get` does.
    fn get_quiet(&self, key: &str) -> Result<Option<String>, String> {
        self.get(key)
    }
    /// Write `value` stamped `generation` (`None`: unstamped, as an older
    /// keeper writes), in [`stamped_set`]'s order, so an old value never
    /// carries a new stamp: an existing entry takes its value, then its
    /// stamp; a new keyutils entry takes its stamp first, cleared if the
    /// value cannot be written; a new Secret Service item is created
    /// stamped, in one call. A stamp that cannot be written fails the write.
    fn set(&self, key: &str, value: &str, generation: Option<u64>) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
    /// The generation `key`'s copy here was written at ([`next_generation`]),
    /// read with no prompt; `None` for a copy an older keeper wrote, none
    /// at all, or one that cannot be read.
    fn generation(&self, _key: &str) -> Option<u64> {
        None
    }
}

/// The item attribute (Secret Service) and the key suffix (keyutils) a
/// copy's generation is kept under. Neither changes what an older keeper
/// reads: it searches by the other attributes, and reads the key itself.
const GENERATION: &str = "keeper_generation";

/// The wall clock in milliseconds.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// A new write's generation for a key whose copies were last stamped `seen`
/// (the higher of the Secret Service's and keyutils', read with no prompt):
/// past `seen`, past the last one this process gave, and the wall clock
/// otherwise. The floor on `seen` holds across processes when the clock
/// steps back or two writes land in one millisecond (security review of
/// E05 S1): the later write always stamps above every copy it could see.
fn next_generation(seen: Option<u64>) -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    next_generation_at(now_ms(), seen, &LAST)
}

/// [`next_generation`] at the wall clock `now`, past `last` (the last one
/// this process gave, moved on).
fn next_generation_at(now: u64, seen: Option<u64>, last: &AtomicU64) -> u64 {
    let floor = seen.map_or(0, |seen| seen.saturating_add(1));
    let mut given = last.load(Ordering::Relaxed);
    loop {
        let next = now.max(given.saturating_add(1)).max(floor);
        match last.compare_exchange_weak(given, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(moved) => given = moved,
        }
    }
}

/// The order of the two writes of a stamped set, for a store that keeps a
/// value and its stamp apart: an old value never carries a new stamp
/// (security review of E05 S1).
///
/// - An `existing` entry: the value first, then the stamp. A stamp that fails
///   or is cut off leaves the new value under its old stamp, which can never
///   bring the old value back; the write answers the failure, and the copy
///   the caller falls back to is stamped past it.
/// - A new one: the stamp first, then the value. A value that cannot be
///   written clears the stamp it left; a stamp left with no value (a cut)
///   is never read, since a read asks for it only beside a value.
fn stamped_set(
    existing: bool,
    write_value: impl FnOnce() -> Result<(), String>,
    write_stamp: impl FnOnce() -> Result<(), String>,
    clear_stamp: impl FnOnce(),
) -> Result<(), String> {
    if existing {
        write_value()?;
        return write_stamp();
    }
    write_stamp()?;
    if let Err(error) = write_value() {
        clear_stamp();
        return Err(error);
    }
    Ok(())
}

/// How long keeper waits on the desktop's unlock prompt (a locked login
/// keyring) before it gives up on the Secret Service for that call. The
/// library's own default is a year: the thread that first touched a locked
/// item would hang on a prompter nobody answers.
const PROMPT_SECONDS: u64 = 60;

/// One persistent Secret Service connection/session kept for the lifetime of
/// the process, reconnecting at most once per call when the cached session
/// goes stale (for example after `gnome-keyring-daemon` restarts).
struct PersistentSession<S> {
    slot: Mutex<Option<S>>,
}

impl<S> PersistentSession<S> {
    const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }

    /// Run `op` against the kept session, connecting lazily if empty. If the
    /// call reused an existing session and `op` returns a stale-session error
    /// (`is_stale`), drop the cached session, reconnect once, and retry `op`
    /// once. A fresh connection that immediately returns a stale error is
    /// dropped without a second reconnect in the same call.
    fn with_retry<T, E>(
        &self,
        connect: impl Fn() -> Result<S, E>,
        is_stale: impl Fn(&E) -> bool,
        mut op: impl FnMut(&S) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut guard = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        let reused = guard.is_some();
        let service = match guard.as_ref() {
            Some(service) => service,
            None => guard.insert(connect()?),
        };
        match op(service) {
            Ok(value) => Ok(value),
            Err(error) if is_stale(&error) => {
                *guard = None;
                if !reused {
                    return Err(error);
                }
                let fresh = guard.insert(connect()?);
                let retry = op(fresh);
                if let Err(ref retry_error) = retry {
                    if is_stale(retry_error) {
                        *guard = None;
                    }
                }
                retry
            }
            Err(error) => Err(error),
        }
    }
}

/// Gate interactive unlock prompts to at most one per lock episode so repeated
/// calls while the keyring stays locked never pop unlock dialogs in a loop.
/// Cleared as soon as any Secret Service call observes the keyring unlocked.
struct PromptGate {
    prompted_while_locked: AtomicBool,
}

impl PromptGate {
    const fn new() -> Self {
        Self {
            prompted_while_locked: AtomicBool::new(false),
        }
    }

    /// Claim the single interactive unlock prompt for the current lock
    /// episode. Returns `true` only on the first call since the last unlocked
    /// observation.
    fn try_begin_prompt(&self) -> bool {
        !self.prompted_while_locked.swap(true, Ordering::AcqRel)
    }

    /// Clear the lock-episode latch once the Secret Service is observed
    /// unlocked (any unlocked item read, successful write, or unlocked default
    /// collection).
    fn note_unlocked(&self) {
        self.prompted_while_locked.store(false, Ordering::Release);
    }

    #[cfg(test)]
    fn is_prompted(&self) -> bool {
        self.prompted_while_locked.load(Ordering::Acquire)
    }
}

/// Rate-limits silent `org.freedesktop.Secret.Service.Unlock` attempts while
/// the keyring stays locked so `keeperd` never churns `Prompt` objects in
/// `gnome-keyring-daemon`, while re-arming immediately when:
/// 1. a D-Bus keyring change/unlock/restart signal arrives ([`Self::note_changed`]),
/// 2. any Secret Service operation succeeds unlocked ([`Self::note_unlocked`]), or
/// 3. the `login` collection transitions from locked to unlocked (for the
///    two-keyring desktop setup where `login` holds the saved password for a
///    locked `default` keyring, even when no watcher thread is attached).
struct SilentUnlockGate {
    change_gen: AtomicU64,
    attempted_gen: AtomicU64,
    login_was_locked: AtomicBool,
}

impl SilentUnlockGate {
    const fn new() -> Self {
        Self {
            change_gen: AtomicU64::new(1),
            attempted_gen: AtomicU64::new(0),
            login_was_locked: AtomicBool::new(false),
        }
    }

    fn note_changed(&self) {
        self.change_gen.fetch_add(1, Ordering::AcqRel);
    }

    fn note_unlocked(&self) {
        self.login_was_locked.store(false, Ordering::Release);
        self.change_gen.fetch_add(1, Ordering::AcqRel);
    }

    /// Claim permission to run one silent `Service.Unlock` probe.
    ///
    /// Returns `true` at most once per `change_gen`, plus once immediately if
    /// `login` transitioned from locked (`login_was_locked == true`) to
    /// unlocked (`login_unlocked == true`).
    fn try_claim(&self, login_unlocked: bool) -> bool {
        if login_unlocked {
            if self.login_was_locked.swap(false, Ordering::AcqRel) {
                self.change_gen.fetch_add(1, Ordering::AcqRel);
            }
        } else {
            self.login_was_locked.store(true, Ordering::Release);
        }
        let gen = self.change_gen.load(Ordering::Acquire);
        loop {
            let prev = self.attempted_gen.load(Ordering::Acquire);
            if prev >= gen {
                return false;
            }
            if self
                .attempted_gen
                .compare_exchange_weak(prev, gen, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return true;
            }
        }
    }
}

/// Result of attempting a non-interactive `org.freedesktop.Secret.Service.Unlock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SilentUnlock {
    /// At least one target unlocked silently (`prompt == "/"` and `unlocked`
    /// non-empty) with zero user dialog.
    Unlocked,
    /// A real prompt object was returned (`prompt != "/"`), immediately
    /// dismissed without calling `Prompt.Prompt`, or nothing unlocked.
    PromptRequired,
    /// Skipped by [`SilentUnlockGate`] (already attempted in this lock episode)
    /// or no locked object paths were available.
    Skipped,
}

/// Bounded wait for a `login`-backed silent auto-unlock prompt to emit
/// `org.freedesktop.Secret.Prompt.Completed`. Real auto-unlock from an
/// unlocked `login` keyring completes in ~1–2 ms; if a stale saved password
/// ever fell back toward an interactive prompt, we dismiss it after this short
/// cap rather than hanging.
const AUTO_UNLOCK_PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Decode a GNOME Keyring D-Bus collection identifier segment (`_XX` hex
/// escapes, matching `gkd-secret-util.c:decode_object_identifier`, e.g.
/// `Default_5fkeyring` -> `Default_keyring`).
fn decode_collection_identifier(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'_'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            let hi = char::from(bytes[i + 1]).to_digit(16)?;
            let lo = char::from(bytes[i + 2]).to_digit(16)?;
            out.push(u8::try_from((hi << 4) | lo).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Map a Secret Service collection or item D-Bus object path (e.g.
/// `/org/freedesktop/secrets/collection/Default_5fkeyring` or
/// `/org/freedesktop/secrets/collection/Default_5fkeyring/1`) to the `keyring`
/// lookup attribute GNOME Keyring's `gkm-wrap-prompt` stores in the `login`
/// collection (`LOCAL:/keyrings/<id>.keyring`).
///
/// Returns `None` for `login`, `session`, or non-collection paths (fail-closed:
/// those must never trigger `Prompt.Prompt` from a quiet read).
fn auto_unlock_keyring_location(object_path: &str) -> Option<String> {
    let rest = object_path.strip_prefix("/org/freedesktop/secrets/collection/")?;
    let encoded_id = rest.split('/').next()?;
    if encoded_id.is_empty() {
        return None;
    }
    let decoded_id = decode_collection_identifier(encoded_id)?;
    if decoded_id.is_empty()
        || decoded_id == "login"
        || decoded_id == "session"
        || decoded_id.contains('/')
        || decoded_id.contains('\0')
    {
        return None;
    }
    Some(format!("LOCAL:/keyrings/{decoded_id}.keyring"))
}

/// Core silent-unlock protocol:
/// - Calls `unlock()` -> `(unlocked_paths, prompt_path)`.
/// - When `prompt == "/"` and `!unlocked.is_empty()`, returns
///   [`SilentUnlock::Unlocked`] (already unlocked with zero prompt).
/// - When `prompt != "/"`, checks `can_auto_unlock()` (true ONLY when `login`
///   is unlocked and holds the saved auto-unlock entry for every secondary
///   target collection, so GNOME Keyring's `gkm-wrap-prompt` unlocks it
///   silently without contacting `SystemPrompter`):
///   - if `true`, calls `complete_prompt(&prompt)`;
///   - if `false`, immediately calls `dismiss(&prompt)` (never calling
///     `Prompt.Prompt`) and returns [`SilentUnlock::PromptRequired`].
fn run_silent_unlock<E>(
    unlock: impl FnOnce() -> Result<(Vec<String>, String), E>,
    can_auto_unlock: impl FnOnce() -> bool,
    complete_prompt: impl FnOnce(&str) -> Result<SilentUnlock, E>,
    dismiss: impl FnOnce(&str),
) -> Result<SilentUnlock, E> {
    let (unlocked, prompt) = unlock()?;
    if prompt == "/" {
        return if !unlocked.is_empty() {
            Ok(SilentUnlock::Unlocked)
        } else {
            Ok(SilentUnlock::PromptRequired)
        };
    }
    if can_auto_unlock() {
        return complete_prompt(&prompt);
    }
    dismiss(&prompt);
    Ok(SilentUnlock::PromptRequired)
}

fn dismiss_prompt(conn: &dbus::blocking::Connection, prompt_path: &str) {
    if let Ok(path) = dbus::Path::new(prompt_path) {
        let prompt_proxy =
            dbus::blocking::Proxy::new(SECRET_SERVICE_BUS_NAME, path, BUS_PROBE_TIMEOUT, conn);
        let _: Result<(), dbus::Error> =
            prompt_proxy.method_call("org.freedesktop.Secret.Prompt", "Dismiss", ());
    }
}

/// Check (read-only, zero prompts) whether the `login` collection is currently
/// unlocked AND contains a saved `keyring=LOCAL:/keyrings/<id>.keyring`
/// auto-unlock item for EVERY distinct target collection in `targets`.
///
/// Fails closed (`false`) if `targets` is empty, if any target is `login`
/// itself or cannot be resolved to a secondary collection, if `login` is
/// locked/missing, or if any D-Bus check fails.
fn login_holds_auto_unlock_keys(
    conn: &dbus::blocking::Connection,
    targets: &[dbus::Path<'static>],
) -> bool {
    use dbus::blocking::stdintf::org_freedesktop_dbus::Properties as _;

    if targets.is_empty() {
        return false;
    }
    let mut locations = BTreeSet::new();
    for target in targets {
        let Some(location) = auto_unlock_keyring_location(target) else {
            return false;
        };
        locations.insert(location);
    }

    let login = dbus::blocking::Proxy::new(
        SECRET_SERVICE_BUS_NAME,
        "/org/freedesktop/secrets/collection/login",
        BUS_PROBE_TIMEOUT,
        conn,
    );
    let Ok(login_locked) = login.get::<bool>("org.freedesktop.Secret.Collection", "Locked") else {
        return false;
    };
    if login_locked {
        return false;
    }

    for location in &locations {
        let attrs = HashMap::from([("keyring", location.as_str())]);
        let found: Result<(Vec<dbus::Path<'static>>,), dbus::Error> =
            login.method_call("org.freedesktop.Secret.Collection", "SearchItems", (attrs,));
        match found {
            Ok((items,)) if !items.is_empty() => {}
            _ => return false,
        }
    }
    true
}

/// Drive a prompt object created by `Service.Unlock` ONLY after
/// [`login_holds_auto_unlock_keys`] confirmed `login` holds the saved unlock
/// secret. Waits briefly for `Prompt.Completed` on the same D-Bus connection,
/// always cleans up the match rule, and calls `Prompt.Dismiss` if it does not
/// finish within [`AUTO_UNLOCK_PROMPT_TIMEOUT`].
fn complete_auto_unlock_prompt(
    conn: &dbus::blocking::Connection,
    prompt_path: &str,
) -> Result<SilentUnlock, dbus::Error> {
    use dbus::arg::RefArg as _;
    use std::sync::mpsc::{self, TryRecvError};
    use std::time::{Duration, Instant};

    let Ok(path) = dbus::Path::new(prompt_path) else {
        return Ok(SilentUnlock::PromptRequired);
    };
    let path_static = path.into_static();

    let (tx, rx) = mpsc::channel::<(bool, bool)>();
    let rule = dbus::message::MatchRule::new_signal("org.freedesktop.Secret.Prompt", "Completed")
        .with_path(path_static.clone())
        .static_clone();
    let token = conn.add_match(
        rule,
        move |(dismissed, result): (bool, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>), _, _| {
            let has_unlocked = result
                .0
                .as_iter()
                .is_some_and(|mut iter| iter.next().is_some());
            let _ = tx.send((dismissed, has_unlocked));
            false
        },
    )?;

    let prompt_proxy = dbus::blocking::Proxy::new(
        SECRET_SERVICE_BUS_NAME,
        path_static,
        BUS_PROBE_TIMEOUT,
        conn,
    );
    if let Err(err) =
        prompt_proxy.method_call::<(), _, _, _>("org.freedesktop.Secret.Prompt", "Prompt", ("",))
    {
        let _ = conn.remove_match(token);
        dismiss_prompt(conn, prompt_path);
        return Err(err);
    }

    let deadline = Instant::now() + AUTO_UNLOCK_PROMPT_TIMEOUT;
    let mut completed = None;
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(outcome) => {
                completed = Some(outcome);
                break;
            }
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        if let Err(err) = conn.process(remaining.min(Duration::from_millis(100))) {
            let _ = conn.remove_match(token);
            dismiss_prompt(conn, prompt_path);
            return Err(err);
        }
    }
    let completed = completed.or_else(|| rx.try_recv().ok());
    let _ = conn.remove_match(token);

    match completed {
        Some((false, true)) => Ok(SilentUnlock::Unlocked),
        Some(_) => Ok(SilentUnlock::PromptRequired),
        None => {
            dismiss_prompt(conn, prompt_path);
            Ok(SilentUnlock::PromptRequired)
        }
    }
}

/// Call `org.freedesktop.Secret.Service.Unlock` directly on our persistent
/// D-Bus connection (zero `OpenSession`).
///
/// - If `prompt == "/"`, returns [`SilentUnlock::Unlocked`] when `unlocked` is
///   non-empty.
/// - If `prompt != "/"` and `login` is unlocked and holds the saved
///   `keyring=LOCAL:/keyrings/<id>.keyring` auto-unlock entry for every target
///   collection, completes the prompt silently via
///   [`complete_auto_unlock_prompt`] (GNOME Keyring's `gkm-wrap-prompt` unlocks
///   the secondary keyring directly from `login` without contacting
///   `SystemPrompter`).
/// - Otherwise immediately calls `org.freedesktop.Secret.Prompt.Dismiss` on the
///   same connection so no dialog is ever shown and no prompt object leaks.
fn dbus_silent_unlock(targets: &[dbus::Path<'static>]) -> Result<SilentUnlock, dbus::Error> {
    BUS_PROBE.with_retry(
        dbus::blocking::Connection::new_session,
        |err| err.name() != Some("org.freedesktop.Secret.Error.IsLocked"),
        |conn| {
            let service = dbus::blocking::Proxy::new(
                SECRET_SERVICE_BUS_NAME,
                "/org/freedesktop/secrets",
                BUS_PROBE_TIMEOUT,
                conn,
            );
            let objects = targets.to_vec();
            run_silent_unlock(
                || {
                    let (unlocked, prompt): (Vec<dbus::Path<'static>>, dbus::Path<'static>) =
                        service.method_call(
                            "org.freedesktop.Secret.Service",
                            "Unlock",
                            (objects,),
                        )?;
                    Ok((
                        unlocked.into_iter().map(|p| p.to_string()).collect(),
                        prompt.to_string(),
                    ))
                },
                || login_holds_auto_unlock_keys(conn, targets),
                |prompt_path| complete_auto_unlock_prompt(conn, prompt_path),
                |prompt_path| dismiss_prompt(conn, prompt_path),
            )
        },
    )
}

/// Whether a `dbus-secret-service` error reports a locked keyring/item or
/// dismissed unlock prompt. `dbus-secret-service 4.1.0` delivers
/// `org.freedesktop.Secret.Error.IsLocked` inside `Error::Dbus(err)` rather
/// than `Error::Locked`, so check the D-Bus error name explicitly.
fn is_locked_error(error: &dbus_secret_service::Error) -> bool {
    match error {
        dbus_secret_service::Error::Locked | dbus_secret_service::Error::Prompt => true,
        dbus_secret_service::Error::Dbus(dbus_err) => {
            dbus_err.name() == Some("org.freedesktop.Secret.Error.IsLocked")
        }
        _ => false,
    }
}

/// Whether a `dbus-secret-service` error indicates a broken D-Bus connection
/// or stale Secret Service session (such as after `gnome-keyring-daemon`
/// restarts) that warrants dropping the cached connection and reconnecting
/// once. Mid-call lock errors (`org.freedesktop.Secret.Error.IsLocked`) are
/// never treated as stale sessions.
fn is_reconnectable(error: &dbus_secret_service::Error) -> bool {
    if is_locked_error(error) {
        return false;
    }
    matches!(
        error,
        dbus_secret_service::Error::Dbus(_) | dbus_secret_service::Error::Unavailable
    )
}

/// If the `default` collection exists and is currently locked, return its
/// D-Bus object path; `Ok(None)` when unlocked or absent (`NoResult`). An
/// encrypted binary login keyring cannot even decrypt item attributes while
/// locked, so `SearchItems` returns empty lists; checking `default.is_locked()`
/// prevents reporting a locked keyring as `Ok(None)` (unpaired).
fn default_collection_locked_path(
    ss: &SecretService,
) -> Result<Option<dbus::Path<'static>>, dbus_secret_service::Error> {
    match ss.get_default_collection() {
        Ok(collection) => {
            if collection.is_locked()? {
                Ok(Some(collection.path))
            } else {
                Ok(None)
            }
        }
        Err(dbus_secret_service::Error::NoResult) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether the `login` collection (`/org/freedesktop/secrets/collection/login`)
/// currently exists and is unlocked (only checked on the locked path so the
/// two-keyring case — `login` unlocked holding the password for a locked
/// `Default_keyring` — can re-arm silent unlock even without a watcher).
fn login_collection_unlocked(ss: &SecretService) -> bool {
    let Ok(collections) = ss.get_all_collections() else {
        return false;
    };
    collections
        .iter()
        .any(|c| c.path.ends_with("/login") && matches!(c.is_locked(), Ok(false)))
}

/// Format a read error from the Secret Service without leaking secret bytes,
/// mapping lock/prompt refusals (including D-Bus `IsLocked`) to [`LOCKED`]
/// and transport/availability failures to [`KEYRING_UNAVAILABLE`].
fn worded_read_error(error: dbus_secret_service::Error) -> String {
    if is_locked_error(&error) {
        return LOCKED.to_owned();
    }
    match error {
        dbus_secret_service::Error::Dbus(_) | dbus_secret_service::Error::Unavailable => {
            KEYRING_UNAVAILABLE.to_owned()
        }
        other => format!("could not read secret: {other}"),
    }
}

fn worded_write_error(error: dbus_secret_service::Error) -> String {
    if is_locked_error(&error) {
        return LOCKED.to_owned();
    }
    match error {
        dbus_secret_service::Error::Dbus(_) | dbus_secret_service::Error::Unavailable => {
            format!("could not store secret: {KEYRING_UNAVAILABLE}")
        }
        other => format!("could not store secret: {other}"),
    }
}

fn worded_delete_error(error: dbus_secret_service::Error) -> String {
    if is_locked_error(&error) {
        return format!("could not delete secret: {LOCKED}");
    }
    match error {
        dbus_secret_service::Error::Dbus(_) | dbus_secret_service::Error::Unavailable => {
            format!("could not delete secret: {KEYRING_UNAVAILABLE}")
        }
        other => format!("could not delete secret: {other}"),
    }
}

/// Core upsert flow for [`SecretServiceStore::prompting_set`]: search first;
/// if found, update in place; otherwise unlock (or create) the default
/// collection and **re-search** before deciding whether to update in place or
/// create a new item. Re-searching after unlock prevents duplicate items when
/// an encrypted login keyring hid the existing item's attributes while locked
/// (since `create_item(..., replace=true)` with a fresh `keeper_generation`
/// attribute would not match the older item).
fn upsert_with_unlock<I, C, E>(
    mut search_and_unlock_item: impl FnMut() -> Result<Option<I>, E>,
    unlock_default_collection: impl FnOnce() -> Result<C, E>,
    update_item: impl FnOnce(I) -> Result<(), E>,
    create_item: impl FnOnce(C) -> Result<(), E>,
) -> Result<(), E> {
    if let Some(item) = search_and_unlock_item()? {
        return update_item(item);
    }
    let collection = unlock_default_collection()?;
    if let Some(item) = search_and_unlock_item()? {
        return update_item(item);
    }
    create_item(collection)
}

enum FastGet {
    Found(Vec<u8>),
    Missing,
    Locked {
        targets: Vec<dbus::Path<'static>>,
        login_unlocked: bool,
    },
}

enum FastSet {
    Done,
    NeedsPrompt {
        targets: Vec<dbus::Path<'static>>,
        login_unlocked: bool,
    },
}

enum FastDelete {
    Done,
    NeedsPrompt {
        targets: Vec<dbus::Path<'static>>,
        login_unlocked: bool,
    },
}

/// The Secret Service under one service name, over one kept D-Bus connection
/// and Secret Service session. Items carry the service and the key as
/// attributes, in the `default` collection (the login keyring); the secret
/// crosses the local session bus in the clear, as libsecret's own `plain`
/// session does.
struct SecretServiceStore {
    service: &'static str,
    session: PersistentSession<SecretService>,
    prompt_gate: PromptGate,
    silent_unlock_gate: SilentUnlockGate,
    seen: AtomicBool,
}

impl SecretServiceStore {
    const fn new(service: &'static str) -> Self {
        Self {
            service,
            session: PersistentSession::new(),
            prompt_gate: PromptGate::new(),
            silent_unlock_gate: SilentUnlockGate::new(),
            seen: AtomicBool::new(false),
        }
    }

    /// Connect the persistent session with prompt timeout `0` so the shared
    /// session mutex can never be held across a 60-second interactive prompt.
    fn connect_persistent(&self) -> Result<SecretService, dbus_secret_service::Error> {
        SecretService::connect_with_max_prompt_timeout(EncryptionType::Plain, 0)
    }

    /// Open a one-off bounded prompting connection ONLY after releasing the
    /// shared session mutex and winning [`PromptGate::try_begin_prompt`].
    fn connect_prompting(&self) -> Result<SecretService, dbus_secret_service::Error> {
        SecretService::connect_with_max_prompt_timeout(EncryptionType::Plain, PROMPT_SECONDS)
    }

    fn note_seen(&self) {
        if !self.seen.swap(true, Ordering::AcqRel) {
            tracing::info!("secrets: stored in the Secret Service (kept across reboots)");
        }
    }

    fn seen(&self) -> bool {
        self.seen.load(Ordering::Acquire)
    }

    fn note_unlocked(&self) {
        self.note_seen();
        self.prompt_gate.note_unlocked();
        self.silent_unlock_gate.note_unlocked();
    }

    fn note_keyring_changed(&self) {
        self.silent_unlock_gate.note_changed();
    }

    /// Try a rate-limited silent `Service.Unlock` (never displays a dialog;
    /// immediately calls `Prompt.Dismiss` if `prompt != "/"`). Called ONLY
    /// after releasing `self.session`'s mutex.
    fn try_silent_unlock(
        &self,
        targets: &[dbus::Path<'static>],
        login_unlocked: bool,
    ) -> SilentUnlock {
        if targets.is_empty() || !self.silent_unlock_gate.try_claim(login_unlocked) {
            return SilentUnlock::Skipped;
        }
        match dbus_silent_unlock(targets) {
            Ok(SilentUnlock::Unlocked) => {
                tracing::info!(
                    "secrets: unlocked locked keyring collection silently without prompting"
                );
                self.note_unlocked();
                SilentUnlock::Unlocked
            }
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::debug!(%error, "secrets: silent keyring unlock did not complete");
                SilentUnlock::PromptRequired
            }
        }
    }

    fn with_service_retry<T>(
        &self,
        op: impl FnMut(&SecretService) -> Result<T, dbus_secret_service::Error>,
    ) -> Result<T, dbus_secret_service::Error> {
        self.session
            .with_retry(|| self.connect_persistent(), is_reconnectable, op)
    }

    /// Whether the Secret Service currently answers on the session bus, using
    /// the single kept connection with no prompt and no write.
    fn probe_answers(&self) -> bool {
        let answer = self.with_service_retry(|ss| {
            ss.search_items(self.attributes("keeper-store-probe"))
                .map(drop)
        });
        match answer {
            Ok(()) => {
                self.note_seen();
                true
            }
            Err(_) => false,
        }
    }

    fn attributes<'a>(&self, key: &'a str) -> HashMap<&'a str, &'a str> {
        HashMap::from([
            ("service", self.service),
            ("username", key),
            ("target", "default"),
        ])
    }

    /// Perform a quiet lookup on the persistent session without prompting.
    fn fast_get(&self, key: &str) -> Result<FastGet, dbus_secret_service::Error> {
        self.with_service_retry(|ss| {
            let found = ss.search_items(self.attributes(key))?;
            if let Some(item) = found.unlocked.first() {
                return match item.get_secret() {
                    Ok(bytes) => Ok(FastGet::Found(bytes)),
                    Err(ref error) if is_locked_error(error) => {
                        let mut targets = vec![item.path.clone()];
                        if let Ok(Some(default_path)) = default_collection_locked_path(ss) {
                            targets.push(default_path);
                        }
                        Ok(FastGet::Locked {
                            targets,
                            login_unlocked: login_collection_unlocked(ss),
                        })
                    }
                    Err(error) => Err(error),
                };
            }
            if !found.locked.is_empty() {
                let mut targets: Vec<dbus::Path<'static>> =
                    found.locked.iter().map(|i| i.path.clone()).collect();
                if let Ok(Some(default_path)) = default_collection_locked_path(ss) {
                    targets.push(default_path);
                }
                return Ok(FastGet::Locked {
                    targets,
                    login_unlocked: login_collection_unlocked(ss),
                });
            }
            if let Some(default_path) = default_collection_locked_path(ss)? {
                return Ok(FastGet::Locked {
                    targets: vec![default_path],
                    login_unlocked: login_collection_unlocked(ss),
                });
            }
            Ok(FastGet::Missing)
        })
    }

    /// Quiet lookup with one rate-limited silent `Service.Unlock` attempt when
    /// locked (e.g., two-keyring desktop where `login` is unlocked and holds
    /// the saved password for a locked `default` collection).
    fn read_with_silent_unlock(&self, key: &str) -> Result<FastGet, String> {
        match self.fast_get(key).map_err(worded_read_error)? {
            FastGet::Locked {
                targets,
                login_unlocked,
            } if self.try_silent_unlock(&targets, login_unlocked) == SilentUnlock::Unlocked => {
                self.fast_get(key).map_err(worded_read_error)
            }
            other => Ok(other),
        }
    }

    /// Non-prompting write on the persistent session.
    fn fast_set(
        &self,
        key: &str,
        value: &str,
        stamp: Option<&str>,
    ) -> Result<FastSet, dbus_secret_service::Error> {
        self.with_service_retry(|ss| {
            let attributes = self.attributes(key);
            let found = ss.search_items(attributes.clone())?;
            let mut stamped = attributes;
            if let Some(stamp) = stamp {
                stamped.insert(GENERATION, stamp);
            }
            if let Some(item) = found.unlocked.first() {
                if let Err(error) = item.set_secret(value.as_bytes(), "text/plain") {
                    if is_locked_error(&error) {
                        let mut targets = vec![item.path.clone()];
                        if let Ok(Some(default_path)) = default_collection_locked_path(ss) {
                            targets.push(default_path);
                        }
                        return Ok(FastSet::NeedsPrompt {
                            targets,
                            login_unlocked: login_collection_unlocked(ss),
                        });
                    }
                    return Err(error);
                }
                if stamp.is_some() {
                    if let Err(error) = item.set_attributes(stamped) {
                        if is_locked_error(&error) {
                            let mut targets = vec![item.path.clone()];
                            if let Ok(Some(default_path)) = default_collection_locked_path(ss) {
                                targets.push(default_path);
                            }
                            return Ok(FastSet::NeedsPrompt {
                                targets,
                                login_unlocked: login_collection_unlocked(ss),
                            });
                        }
                        return Err(error);
                    }
                }
                return Ok(FastSet::Done);
            }
            if !found.locked.is_empty() {
                let mut targets: Vec<dbus::Path<'static>> =
                    found.locked.iter().map(|i| i.path.clone()).collect();
                if let Ok(Some(default_path)) = default_collection_locked_path(ss) {
                    targets.push(default_path);
                }
                return Ok(FastSet::NeedsPrompt {
                    targets,
                    login_unlocked: login_collection_unlocked(ss),
                });
            }
            let collection = match ss.get_default_collection() {
                Ok(collection) => collection,
                Err(dbus_secret_service::Error::NoResult) => {
                    return Ok(FastSet::NeedsPrompt {
                        targets: Vec::new(),
                        login_unlocked: false,
                    });
                }
                Err(error) => return Err(error),
            };
            if collection.is_locked()? {
                return Ok(FastSet::NeedsPrompt {
                    targets: vec![collection.path],
                    login_unlocked: login_collection_unlocked(ss),
                });
            }
            match collection.create_item(
                &format!("keeper: {key}"),
                stamped,
                value.as_bytes(),
                true,
                "text/plain",
            ) {
                Ok(_) => Ok(FastSet::Done),
                Err(ref error) if is_locked_error(error) => Ok(FastSet::NeedsPrompt {
                    targets: vec![collection.path],
                    login_unlocked: login_collection_unlocked(ss),
                }),
                Err(error) => Err(error),
            }
        })
    }

    /// Non-prompting delete on the persistent session.
    fn fast_delete(&self, key: &str) -> Result<FastDelete, dbus_secret_service::Error> {
        self.with_service_retry(|ss| {
            let found = ss.search_items(self.attributes(key))?;
            let mut targets: Vec<dbus::Path<'static>> =
                found.locked.iter().map(|i| i.path.clone()).collect();
            let mut needs_prompt = !found.locked.is_empty();
            if found.unlocked.is_empty() && found.locked.is_empty() {
                if let Some(default_path) = default_collection_locked_path(ss)? {
                    targets.push(default_path);
                    needs_prompt = true;
                }
            }
            for item in &found.unlocked {
                match item.delete() {
                    Ok(()) => {}
                    Err(ref error) if is_locked_error(error) => {
                        targets.push(item.path.clone());
                        needs_prompt = true;
                    }
                    Err(error) => return Err(error),
                }
            }
            if needs_prompt {
                if let Ok(Some(default_path)) = default_collection_locked_path(ss) {
                    if !targets.contains(&default_path) {
                        targets.push(default_path);
                    }
                }
                Ok(FastDelete::NeedsPrompt {
                    targets,
                    login_unlocked: login_collection_unlocked(ss),
                })
            } else {
                Ok(FastDelete::Done)
            }
        })
    }

    /// Interactive unlock + read on a one-off bounded connection, called ONLY
    /// after the shared session mutex is released and [`PromptGate`] permits.
    fn prompting_get(&self, key: &str) -> Result<Option<String>, String> {
        let ss = self.connect_prompting().map_err(worded_read_error)?;
        let attributes = self.attributes(key);
        let found = ss
            .search_items(attributes.clone())
            .map_err(worded_read_error)?;
        let bytes = if let Some(item) = found.unlocked.first() {
            item.get_secret().map_err(worded_read_error)?
        } else if let Some(item) = found.locked.first() {
            item.unlock().map_err(worded_read_error)?;
            item.get_secret().map_err(worded_read_error)?
        } else {
            // Encrypted binary login keyring: unlock the default collection,
            // then search again once its attributes are decrypted.
            match ss.get_default_collection() {
                Ok(collection) => {
                    collection.ensure_unlocked().map_err(worded_read_error)?;
                }
                Err(dbus_secret_service::Error::NoResult) => {
                    self.note_unlocked();
                    return Ok(None);
                }
                Err(error) => return Err(worded_read_error(error)),
            }
            let after = ss.search_items(attributes).map_err(worded_read_error)?;
            let Some(item) = after.unlocked.first() else {
                self.note_unlocked();
                return Ok(None);
            };
            item.get_secret().map_err(worded_read_error)?
        };
        self.note_unlocked();
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "could not read secret: it is not text".to_owned())
    }

    /// Interactive unlock/create + write on a one-off bounded connection,
    /// called ONLY after the shared session mutex is released and
    /// [`PromptGate`] permits. Re-searches after unlocking the default
    /// collection so encrypted login keyrings update the existing item in
    /// place rather than creating duplicates.
    fn prompting_set(&self, key: &str, value: &str, generation: Option<u64>) -> Result<(), String> {
        let ss = self.connect_prompting().map_err(worded_write_error)?;
        let stamp = generation.map(|generation| generation.to_string());
        let stamped_attrs = || {
            let mut attrs = self.attributes(key);
            if let Some(stamp) = &stamp {
                attrs.insert(GENERATION, stamp.as_str());
            }
            attrs
        };
        upsert_with_unlock(
            || {
                let found = ss
                    .search_items(self.attributes(key))
                    .map_err(worded_write_error)?;
                if let Some(item) = found.unlocked.into_iter().next() {
                    return Ok(Some(item));
                }
                if let Some(item) = found.locked.into_iter().next() {
                    item.unlock().map_err(worded_write_error)?;
                    return Ok(Some(item));
                }
                Ok(None)
            },
            || {
                let collection = default_or_created(ss.get_default_collection(), || {
                    ss.create_collection(LOGIN_COLLECTION_LABEL, "default")
                })
                .map_err(worded_write_error)?;
                collection.ensure_unlocked().map_err(worded_write_error)?;
                Ok(collection)
            },
            |item| {
                stamped_set(
                    true,
                    || {
                        item.set_secret(value.as_bytes(), "text/plain")
                            .map_err(worded_write_error)
                    },
                    || match &stamp {
                        Some(_) => item
                            .set_attributes(stamped_attrs())
                            .map_err(worded_write_error),
                        None => Ok(()),
                    },
                    || {},
                )
            },
            |collection| {
                collection
                    .create_item(
                        &format!("keeper: {key}"),
                        stamped_attrs(),
                        value.as_bytes(),
                        true,
                        "text/plain",
                    )
                    .map(drop)
                    .map_err(worded_write_error)
            },
        )?;
        self.note_unlocked();
        Ok(())
    }

    /// Interactive delete on a one-off bounded connection when locked items
    /// or a locked default collection remain, called ONLY after the shared
    /// session mutex is released.
    fn prompting_delete(&self, key: &str) -> Result<(), String> {
        let ss = self.connect_prompting().map_err(worded_delete_error)?;
        let attributes = self.attributes(key);
        let found = ss
            .search_items(attributes.clone())
            .map_err(worded_delete_error)?;
        if found.unlocked.is_empty() && found.locked.is_empty() {
            match ss.get_default_collection() {
                Ok(collection) => {
                    collection.ensure_unlocked().map_err(worded_delete_error)?;
                }
                Err(dbus_secret_service::Error::NoResult) => {
                    self.note_unlocked();
                    return Ok(());
                }
                Err(error) => return Err(worded_delete_error(error)),
            }
            let after = ss.search_items(attributes).map_err(worded_delete_error)?;
            for item in after.unlocked.iter().chain(after.locked.iter()) {
                item.delete().map_err(worded_delete_error)?;
            }
        } else {
            for item in found.unlocked.iter().chain(found.locked.iter()) {
                item.delete().map_err(worded_delete_error)?;
            }
        }
        self.note_unlocked();
        Ok(())
    }
}

impl Store for SecretServiceStore {
    fn get_quiet(&self, key: &str) -> Result<Option<String>, String> {
        match self.read_with_silent_unlock(key)? {
            FastGet::Found(bytes) => {
                self.note_unlocked();
                String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|_| "could not read secret: it is not text".to_owned())
            }
            FastGet::Locked { .. } => {
                self.note_seen();
                Err(LOCKED.to_owned())
            }
            FastGet::Missing => {
                self.note_unlocked();
                Ok(None)
            }
        }
    }

    fn get(&self, key: &str) -> Result<Option<String>, String> {
        match self.read_with_silent_unlock(key)? {
            FastGet::Found(bytes) => {
                self.note_unlocked();
                String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|_| "could not read secret: it is not text".to_owned())
            }
            FastGet::Missing => {
                self.note_unlocked();
                Ok(None)
            }
            FastGet::Locked { .. } => {
                self.note_seen();
                if !self.prompt_gate.try_begin_prompt() {
                    return Err(LOCKED.to_owned());
                }
                self.prompting_get(key)
            }
        }
    }

    fn set(&self, key: &str, value: &str, generation: Option<u64>) -> Result<(), String> {
        let stamp = generation.map(|generation| generation.to_string());
        let mut fast = self
            .fast_set(key, value, stamp.as_deref())
            .map_err(worded_write_error)?;
        if let FastSet::NeedsPrompt {
            ref targets,
            login_unlocked,
        } = fast
        {
            if self.try_silent_unlock(targets, login_unlocked) == SilentUnlock::Unlocked {
                fast = self
                    .fast_set(key, value, stamp.as_deref())
                    .map_err(worded_write_error)?;
            }
        }
        match fast {
            FastSet::Done => {
                self.note_unlocked();
                Ok(())
            }
            FastSet::NeedsPrompt { .. } => {
                self.note_seen();
                if !self.prompt_gate.try_begin_prompt() {
                    return Err(LOCKED.to_owned());
                }
                self.prompting_set(key, value, generation)
            }
        }
    }

    fn generation(&self, key: &str) -> Option<u64> {
        let stamp = self
            .with_service_retry(|ss| {
                let found = ss.search_items(self.attributes(key))?;
                let Some(item) = found.unlocked.first().or_else(|| found.locked.first()) else {
                    return Ok(None);
                };
                // An item's attributes read with no unlock.
                let attrs = item.get_attributes()?;
                Ok(attrs
                    .get(GENERATION)
                    .and_then(|stamp| stamp.parse::<u64>().ok()))
            })
            .ok()?;
        self.note_seen();
        stamp
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        let mut fast = self.fast_delete(key).map_err(worded_delete_error)?;
        if let FastDelete::NeedsPrompt {
            ref targets,
            login_unlocked,
        } = fast
        {
            if self.try_silent_unlock(targets, login_unlocked) == SilentUnlock::Unlocked {
                fast = self.fast_delete(key).map_err(worded_delete_error)?;
            }
        }
        match fast {
            FastDelete::Done => {
                self.note_unlocked();
                Ok(())
            }
            FastDelete::NeedsPrompt { .. } => {
                self.note_seen();
                if !self.prompt_gate.try_begin_prompt() {
                    return Err(format!("could not delete secret: {LOCKED}"));
                }
                self.prompting_delete(key)
            }
        }
    }
}

/// A quiet read's answer for an item the Secret Service keeps locked.
pub const LOCKED: &str = "could not read secret: the keyring is locked";

/// A read's answer when a desktop session bus is present (or the Secret
/// Service previously answered in this process) but `org.freedesktop.secrets`
/// did not answer (absent, restarting, or crashed).
pub const KEYRING_UNAVAILABLE: &str = "could not read secret: the desktop keyring did not answer";

/// Whether `error` indicates a closed, locked, or non-answering desktop
/// keyring rather than a missing credential.
#[must_use]
pub fn is_closed_error(error: &str) -> bool {
    error == LOCKED
        || error == KEYRING_UNAVAILABLE
        || error.contains("the keyring is locked")
        || error.contains("the desktop keyring did not answer")
}

/// The label a login keyring keeper creates carries, as gnome-keyring's own.
const LOGIN_COLLECTION_LABEL: &str = "Login";

/// The `default` collection, created when the Secret Service has none yet (a
/// gnome-keyring with no login keyring, a KeePassXC group not exposed): its
/// `ReadAlias("default")` answers `/`, which the library reports as
/// `NoResult`. Creating one asks the desktop for the new keyring's password
/// through the same prompt [`PROMPT_SECONDS`] bounds, as libsecret does.
/// Any other failure is the answer: no collection is created over a D-Bus
/// error or a locked service.
fn default_or_created<T>(
    found: Result<T, dbus_secret_service::Error>,
    create: impl FnOnce() -> Result<T, dbus_secret_service::Error>,
) -> Result<T, dbus_secret_service::Error> {
    match found {
        Err(dbus_secret_service::Error::NoResult) => {
            tracing::info!("secrets: the Secret Service has no default keyring; creating one");
            create()
        }
        other => other,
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

/// The keyutils key a copy's generation is kept under.
fn generation_key(key: &str) -> String {
    format!("{key}#{GENERATION}")
}

impl Store for KeyutilsStore {
    fn generation(&self, key: &str) -> Option<u64> {
        self.entry(&generation_key(key))
            .ok()?
            .get_password()
            .ok()?
            .parse()
            .ok()
    }

    fn get(&self, key: &str) -> Result<Option<String>, String> {
        match self.entry(key)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(Error::NoEntry) => Ok(None),
            Err(error) => Err(format!("could not read secret: {error}")),
        }
    }

    fn set(&self, key: &str, value: &str, generation: Option<u64>) -> Result<(), String> {
        // The two writes in [`stamped_set`]'s order; an entry exists when
        // its value reads.
        let existing = matches!(self.get(key), Ok(Some(_)));
        let entry = self.entry(key)?;
        let stamp = self.entry(&generation_key(key))?;
        stamped_set(
            existing,
            || {
                entry
                    .set_password(value)
                    .map_err(|error| format!("could not store secret: {error}"))
            },
            || match generation {
                Some(generation) => stamp
                    .set_password(&generation.to_string())
                    .map_err(|error| format!("could not stamp secret: {error}")),
                None => match stamp.delete_credential() {
                    Ok(()) | Err(Error::NoEntry) => Ok(()),
                    Err(error) => Err(format!("could not clear a secret's stamp: {error}")),
                },
            },
            || {
                let _ = stamp.delete_credential();
            },
        )
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => {}
            Err(error) => return Err(format!("could not delete secret: {error}")),
        }
        // The copy is gone; a stamp left behind would only mislead a read.
        if let Ok(stamp) = self.entry(&generation_key(key)) {
            let _ = stamp.delete_credential();
        }
        Ok(())
    }
}

/// Whether `DBUS_SESSION_BUS_ADDRESS` is explicitly set to a usable address
/// (not unset, blank, or `"disabled:"`).
fn session_bus_configured_in(raw: Option<&str>) -> bool {
    raw.map(str::trim)
        .is_some_and(|addr| !addr.is_empty() && !addr.eq_ignore_ascii_case("disabled:"))
}

/// Whether `DBUS_SESSION_BUS_ADDRESS` is explicitly `"disabled:"`.
fn session_bus_disabled_in(raw: Option<&str>) -> bool {
    raw.map(str::trim)
        .is_some_and(|addr| addr.eq_ignore_ascii_case("disabled:"))
}

/// Whether the standard systemd user session bus socket (`$XDG_RUNTIME_DIR/bus`)
/// exists on disk.
fn default_user_bus_exists() -> bool {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(|dir| std::path::PathBuf::from(dir).join("bus"))
        .is_some_and(|bus| bus.exists())
}

/// The well-known D-Bus name of the freedesktop Secret Service.
const SECRET_SERVICE_BUS_NAME: &str = "org.freedesktop.secrets";

/// Bounded timeout for querying `org.freedesktop.DBus` (`NameHasOwner` and
/// `ListActivatableNames`).
const BUS_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Result of asking `org.freedesktop.DBus` (without calling `OpenSession`)
/// whether `org.freedesktop.secrets` is currently owned or activatable on the
/// session bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BusSecretsProbe {
    /// `org.freedesktop.secrets` is owned or listed in `ListActivatableNames`.
    Expected,
    /// The session bus answered explicitly that `org.freedesktop.secrets` is
    /// neither owned nor activatable (e.g., a bare Wayland compositor, SSH
    /// session, or CI runner where `pam_systemd` exports a session bus with no
    /// keyring provider installed).
    Absent,
    /// Querying `org.freedesktop.DBus` failed on a bus that appears configured
    /// or present: fail closed to the Secret Service path rather than falsely
    /// reporting `Ok(None)` (`NotPaired`).
    BusError,
}

/// Persistent session-bus connection used ONLY for `org.freedesktop.DBus`
/// discovery (`NameHasOwner` / `ListActivatableNames`) prior to first contact
/// with the Secret Service, so bare-compositor callers never churn D-Bus
/// connections either.
static BUS_PROBE: PersistentSession<dbus::blocking::Connection> = PersistentSession::new();

fn probe_bus_for_secret_service() -> BusSecretsProbe {
    let answer = BUS_PROBE.with_retry(
        dbus::blocking::Connection::new_session,
        |_| true,
        |conn| {
            let proxy = dbus::blocking::Proxy::new(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                BUS_PROBE_TIMEOUT,
                conn,
            );
            let (owned,): (bool,) = proxy.method_call(
                "org.freedesktop.DBus",
                "NameHasOwner",
                (SECRET_SERVICE_BUS_NAME,),
            )?;
            if owned {
                return Ok(true);
            }
            let (activatable,): (Vec<String>,) =
                proxy.method_call("org.freedesktop.DBus", "ListActivatableNames", ())?;
            Ok(activatable
                .iter()
                .any(|name| name == SECRET_SERVICE_BUS_NAME))
        },
    );
    match answer {
        Ok(true) => BusSecretsProbe::Expected,
        Ok(false) => BusSecretsProbe::Absent,
        Err(_) => BusSecretsProbe::BusError,
    }
}

/// Pure decision rule for whether the current call expects the Secret Service
/// (with keyutils as legacy fallback) vs pure headless keyutils-only mode:
/// - If the Secret Service was already seen in this process -> always Secret
///   Service (never silently falls back to keyutils `Ok(None)` on crash).
/// - If `DBUS_SESSION_BUS_ADDRESS` is `"disabled:"` -> pure keyutils without
///   probing D-Bus.
/// - If no session bus is configured and `$XDG_RUNTIME_DIR/bus` does not exist
///   -> pure keyutils without probing D-Bus.
/// - Otherwise query `org.freedesktop.DBus` (`NameHasOwner` +
///   `ListActivatableNames`):
///   - [`BusSecretsProbe::Expected`] (owned or activatable, covering systemd
///     `keeperd.service` using `$XDG_RUNTIME_DIR/bus` before the keyring starts
///     as well as isolated `dbus-run-session` buses) -> Secret Service.
///   - [`BusSecretsProbe::BusError`] -> fail closed to Secret Service so a
///     transiently unreachable bus never reports `Ok(None)` (`NotPaired`).
///   - [`BusSecretsProbe::Absent`] (explicitly neither owned nor activatable)
///     -> pure keyutils (bare Wayland compositor / SSH / CI without a keyring).
fn use_secret_service(
    seen: bool,
    bus_env: Option<&str>,
    default_bus: bool,
    bus_probe: impl FnOnce() -> BusSecretsProbe,
) -> bool {
    if seen {
        return true;
    }
    if session_bus_disabled_in(bus_env) {
        return false;
    }
    if !session_bus_configured_in(bus_env) && !default_bus {
        return false;
    }
    !matches!(bus_probe(), BusSecretsProbe::Absent)
}

/// The process's single persistent Secret Service store (one D-Bus connection
/// and Secret Service session for the lifetime of the process).
static SECRET_SERVICE: SecretServiceStore = SecretServiceStore::new(crate::secrets::SERVICE);

/// The process's kernel keyutils session keyring store.
static KEYUTILS: KeyutilsStore = KeyutilsStore {
    service: crate::secrets::SERVICE,
};

/// Log the keyutils-only fallback warning at most once per process.
static LOGGED_KEYUTILS: AtomicBool = AtomicBool::new(false);

/// Choose `(primary, legacy)` dynamically on every call (never frozen once at
/// startup).
fn stores_for_call() -> (&'static dyn Store, Option<&'static dyn Store>) {
    let env = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    if use_secret_service(
        SECRET_SERVICE.seen(),
        env.as_deref(),
        default_user_bus_exists(),
        probe_bus_for_secret_service,
    ) {
        return (&SECRET_SERVICE, Some(&KEYUTILS));
    }
    if !LOGGED_KEYUTILS.swap(true, Ordering::AcqRel) {
        tracing::warn!(
            "secrets: stored in the kernel session keyring; they end with this login session"
        );
    }
    (&KEYUTILS, None)
}

/// Reset the silent-unlock rate-limit latch after a D-Bus keyring change,
/// collection unlock, or `org.freedesktop.secrets` restart signal. Does NOT
/// reset [`PromptGate`] (interactive dialogs stay gated until an unlocked read
/// or write actually succeeds).
pub fn note_keyring_changed() {
    SECRET_SERVICE.note_keyring_changed();
}

/// Whether an `org.freedesktop.DBus.Properties.PropertiesChanged` signal on a
/// Secret Service collection indicates an unlock (`Locked` flipped to `false`
/// or was invalidated).
fn collection_properties_changed_unlocked(
    interface_name: &str,
    changed_properties: &dbus::arg::PropMap,
    invalidated_properties: &[String],
) -> bool {
    if interface_name != "org.freedesktop.Secret.Collection" {
        return false;
    }
    if let Some(locked) = dbus::arg::prop_cast::<bool>(changed_properties, "Locked") {
        return !*locked;
    }
    invalidated_properties.iter().any(|prop| prop == "Locked")
}

/// Whether an `org.freedesktop.DBus.NameOwnerChanged` signal reports a new
/// owner claiming `org.freedesktop.secrets` (daemon start or restart).
fn name_owner_changed_for_secrets(name: &str, new_owner: &str) -> bool {
    name == SECRET_SERVICE_BUS_NAME && !new_owner.is_empty()
}

/// Sleep up to `total` in short slices while checking `stop`, returning
/// `false` as soon as `stop` becomes `true`.
fn sleep_stoppable(stop: &AtomicBool, total: std::time::Duration) -> bool {
    let slice = std::time::Duration::from_millis(250);
    let mut waited = std::time::Duration::ZERO;
    while waited < total {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let step = (total - waited).min(slice);
        std::thread::sleep(step);
        waited += step;
    }
    !stop.load(Ordering::Acquire)
}

fn subscribe_keyring_signals(
    conn: &dbus::blocking::Connection,
    fire: &Arc<dyn Fn() + Send + Sync>,
) -> Result<(), dbus::Error> {
    let cc_rule =
        dbus::message::MatchRule::new_signal("org.freedesktop.Secret.Service", "CollectionChanged")
            .with_path("/org/freedesktop/secrets")
            .static_clone();
    let fire_cc = Arc::clone(fire);
    conn.add_match(cc_rule, move |(_path,): (dbus::Path<'static>,), _, _| {
        fire_cc();
        true
    })?;

    let cr_rule =
        dbus::message::MatchRule::new_signal("org.freedesktop.Secret.Service", "CollectionCreated")
            .with_path("/org/freedesktop/secrets")
            .static_clone();
    let fire_cr = Arc::clone(fire);
    conn.add_match(cr_rule, move |(_path,): (dbus::Path<'static>,), _, _| {
        fire_cr();
        true
    })?;

    let props_rule = dbus::message::MatchRule::new_signal(
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
    )
    .with_namespaced_path("/org/freedesktop/secrets/collection")
    .static_clone();
    let fire_props = Arc::clone(fire);
    conn.add_match(
        props_rule,
        move |(interface, changed, invalidated): (String, dbus::arg::PropMap, Vec<String>),
              _,
              _| {
            if collection_properties_changed_unlocked(&interface, &changed, &invalidated) {
                fire_props();
            }
            true
        },
    )?;

    let owner_rule =
        dbus::message::MatchRule::new_signal("org.freedesktop.DBus", "NameOwnerChanged")
            .with_path("/org/freedesktop/DBus")
            .static_clone();
    let fire_owner = Arc::clone(fire);
    conn.add_match(
        owner_rule,
        move |(name, _old_owner, new_owner): (String, String, String), _, _| {
            if name_owner_changed_for_secrets(&name, &new_owner) {
                fire_owner();
            }
            true
        },
    )?;

    Ok(())
}

/// Spawn one lightweight OS thread watching the Linux session bus for Secret
/// Service unlock/change/restart signals (`CollectionChanged`,
/// `CollectionCreated`, collection `PropertiesChanged` with `Locked=false`,
/// and `NameOwnerChanged` for `org.freedesktop.secrets`).
///
/// Whenever a matching signal arrives, calls [`note_keyring_changed`] (re-arming
/// silent `Service.Unlock`) and invokes `on_change` (e.g., waking
/// `DaemonHq::retried()` immediately instead of waiting for backoff).
///
/// Returns `None` when no session bus is configured/present (or explicitly
/// `"disabled:"`). Exits promptly once `stop` is set to `true`.
pub fn spawn_change_watcher(
    stop: Arc<AtomicBool>,
    on_change: Arc<dyn Fn() + Send + Sync>,
) -> Option<std::thread::JoinHandle<()>> {
    let env = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    if session_bus_disabled_in(env.as_deref()) {
        return None;
    }
    if !session_bus_configured_in(env.as_deref()) && !default_user_bus_exists() {
        return None;
    }
    let fire: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        note_keyring_changed();
        on_change();
    });
    match std::thread::Builder::new()
        .name("keeperd-keyring-watch".to_owned())
        .spawn(move || {
            let poll = std::time::Duration::from_millis(250);
            let mut backoff = std::time::Duration::from_secs(1);
            let max_backoff = std::time::Duration::from_secs(30);
            while !stop.load(Ordering::Acquire) {
                let conn = match dbus::blocking::Connection::new_session() {
                    Ok(conn) => conn,
                    Err(error) => {
                        tracing::debug!(
                            %error,
                            "secrets: keyring signal watcher could not connect to session bus"
                        );
                        if !sleep_stoppable(&stop, backoff) {
                            return;
                        }
                        backoff = (backoff * 2).min(max_backoff);
                        continue;
                    }
                };
                if let Err(error) = subscribe_keyring_signals(&conn, &fire) {
                    tracing::debug!(
                        %error,
                        "secrets: keyring signal watcher could not register D-Bus match rules"
                    );
                    if !sleep_stoppable(&stop, backoff) {
                        return;
                    }
                    backoff = (backoff * 2).min(max_backoff);
                    continue;
                }
                backoff = std::time::Duration::from_secs(1);
                while !stop.load(Ordering::Acquire) {
                    if let Err(error) = conn.process(poll) {
                        tracing::debug!(
                            %error,
                            "secrets: keyring signal watcher lost session bus connection"
                        );
                        break;
                    }
                }
            }
        }) {
        Ok(handle) => Some(handle),
        Err(error) => {
            tracing::warn!(%error, "secrets: could not start keyring signal watcher thread");
            None
        }
    }
}

/// One lock per secret key. A read's move from keyutils (`get` old → `set`
/// primary → clear) and a write of the same key cannot interleave and leave
/// the Secret Service with the older value; calls on different keys never
/// wait on each other, so one key's unanswered prompt (up to
/// [`PROMPT_SECONDS`]) holds up only that key. A key is held only while a
/// call on it runs, so the set stays as small as the calls in flight.
struct KeyLocks {
    held: Mutex<BTreeSet<String>>,
    released: Condvar,
}

impl KeyLocks {
    const fn new() -> Self {
        Self {
            held: Mutex::new(BTreeSet::new()),
            released: Condvar::new(),
        }
    }

    /// Wait until no other call holds `key`, then hold it until the returned
    /// guard drops (a panic in the call included).
    #[must_use = "the key is held only while the guard lives"]
    fn hold(&self, key: &str) -> KeyHold<'_> {
        // The set is only ever changed by one insert or remove under this
        // lock, so a panic elsewhere leaves nothing in it to distrust.
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        while held.contains(key) {
            held = self
                .released
                .wait(held)
                .unwrap_or_else(PoisonError::into_inner);
        }
        held.insert(key.to_owned());
        KeyHold {
            locks: self,
            key: key.to_owned(),
        }
    }
}

/// A key [`KeyLocks::hold`] holds; released on drop.
struct KeyHold<'a> {
    locks: &'a KeyLocks,
    key: String,
}

impl Drop for KeyHold<'_> {
    fn drop(&mut self) {
        let mut held = self
            .locks
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        held.remove(&self.key);
        drop(held);
        self.locks.released.notify_all();
    }
}

static KEY_LOCKS: KeyLocks = KeyLocks::new();

/// Whether this process keeps secrets across a reboot (a Secret Service
/// currently answers on the single persistent connection), or only until
/// logout (the session keyring alone). Probed dynamically rather than frozen
/// at process start, and consistent with [`stores_for_call`]: when the session
/// bus has no owned or activatable `org.freedesktop.secrets` provider, this
/// returns `false` without attempting `OpenSession`.
pub fn persistent() -> bool {
    let env = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    if !use_secret_service(
        SECRET_SERVICE.seen(),
        env.as_deref(),
        default_user_bus_exists(),
        probe_bus_for_secret_service,
    ) {
        return false;
    }
    SECRET_SERVICE.probe_answers()
}

/// Read a secret, moving one keyutils holds into the Secret Service.
pub fn get(key: &str) -> Result<Option<String>, String> {
    let _key = KEY_LOCKS.hold(key);
    let (primary, legacy) = stores_for_call();
    read(primary, legacy, key, false)
}

/// Read a secret as [`get`] does, but never prompt: a locked Secret Service
/// item or locked default collection is an error ([`LOCKED`]), an unavailable
/// daemon on a session bus is an error ([`KEYRING_UNAVAILABLE`]), and a
/// keyutils copy is returned where it is, not moved (`keeperd`'s reads,
/// story E05 S1).
pub fn get_quiet(key: &str) -> Result<Option<String>, String> {
    let _key = KEY_LOCKS.hold(key);
    let (primary, legacy) = stores_for_call();
    read(primary, legacy, key, true)
}

/// Read a secret as [`get`] does, asking for a locked keyring to be unlocked
/// (at most once per lock episode), but write nothing: a keyutils copy that
/// counts is answered where it is. For what another process writes under a
/// lock of its own (the account's session, D-102): moved without that lock, an
/// old copy could land on a newer one. Its next write clears the keyutils copy.
pub fn get_in_place(key: &str) -> Result<Option<String>, String> {
    let _key = KEY_LOCKS.hold(key);
    let (primary, legacy) = stores_for_call();
    read(&Asking(primary), legacy, key, true)
}

/// A store whose quiet read may ask as well.
struct Asking<'a>(&'a dyn Store);

impl Store for Asking<'_> {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.0.get(key)
    }
    fn get_quiet(&self, key: &str) -> Result<Option<String>, String> {
        self.0.get(key)
    }
    fn set(&self, key: &str, value: &str, generation: Option<u64>) -> Result<(), String> {
        self.0.set(key, value, generation)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.delete(key)
    }
    fn generation(&self, key: &str) -> Option<u64> {
        self.0.generation(key)
    }
}

/// Store a secret.
pub fn set(key: &str, value: &str) -> Result<(), String> {
    let _key = KEY_LOCKS.hold(key);
    let (primary, legacy) = stores_for_call();
    write(primary, legacy, key, value)
}

/// Delete a secret from both stores.
pub fn delete(key: &str) -> Result<(), String> {
    let _key = KEY_LOCKS.hold(key);
    let (primary, legacy) = stores_for_call();
    remove(primary, legacy, key)
}

/// The read rule. A keyutils copy wins over the Secret Service's: it is
/// either an older keeper's or one written while the Secret Service would not
/// take it, and newer either way (every write that reached the Secret Service
/// cleared keyutils). It is moved over the Secret Service's and cleared once
/// the Secret Service holds it, so a failed move loses nothing. A Secret
/// Service that cannot be read is an error only when keyutils has no copy.
///
/// `quiet` ([`get_quiet`]): the primary is read without a prompt, and a
/// keyutils copy is answered as it is, not moved.
///
/// Generations (E05 S1 security review): a keyutils copy wins only when it
/// is [`newer`] than the Secret Service's. A Secret Service copy stamped at
/// a later generation, or stamped while the keyutils copy is not, answers,
/// and the keyutils copy is cleared; two unstamped copies keep the rule
/// above (an older keeper wrote both).
fn read(
    primary: &dyn Store,
    legacy: Option<&dyn Store>,
    key: &str,
    quiet: bool,
) -> Result<Option<String>, String> {
    let primary_get = |key: &str| {
        if quiet {
            primary.get_quiet(key)
        } else {
            primary.get(key)
        }
    };
    let Some(legacy) = legacy else {
        return primary_get(key);
    };
    let secret = match legacy.get(key) {
        Ok(Some(secret)) => secret,
        Ok(None) => return primary_get(key),
        Err(error) => {
            tracing::debug!(%error, "secrets: the session keyring could not be read");
            return primary_get(key);
        }
    };
    let stamped = legacy.generation(key);
    if !newer(stamped, primary.generation(key)) {
        // The Secret Service holds a newer copy, stamped by keeperd or the
        // window: the keyutils copy is stale (another session's keyring kept
        // it) and never answers, nor overwrites it. Cleared, except quietly.
        let answer = primary_get(key)?;
        if answer.is_some() && !quiet {
            if let Err(error) = legacy.delete(key) {
                tracing::warn!(%error, "secrets: a stale copy stays in the session keyring");
            }
        }
        if answer.is_some() {
            return Ok(answer);
        }
    }
    if quiet {
        return Ok(Some(secret));
    }
    // Moved with its own stamp; an unstamped copy (an older keeper's) is
    // stamped as it moves, past whatever the Secret Service held.
    let generation = stamped.unwrap_or_else(|| next_generation(primary.generation(key)));
    match primary.set(key, &secret, Some(generation)) {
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

/// Whether a keyutils copy stamped `legacy` is newer than a Secret Service
/// copy stamped `primary`: when the Secret Service's is unstamped (an older
/// keeper's, or written before stamps), or both are stamped and the keyutils
/// one is later. An unstamped keyutils copy beside a stamped Secret Service
/// copy is older: every stamped write cleared the keyutils copy it could
/// see, so one that survives sat in a keyring that write could not see.
fn newer(legacy: Option<u64>, primary: Option<u64>) -> bool {
    match (legacy, primary) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(legacy), Some(primary)) => legacy > primary,
    }
}

/// The write rule. The primary, then no older keyutils copy left to win over
/// it on the next read ([`clear_older_copy`]). A Secret Service that will not
/// store it (locked, prompt dismissed or unanswered) is not a failed sign-in:
/// keyutils keeps it, with a warning, until a later read moves it.
///
/// Except a [`LastingSecret`]: it is never written to keyutils. Without a
/// Secret Service (no `legacy`: the primary is keyutils) it is refused with
/// Rust's sentence; with one, the Secret Service's refusal is the answer.
fn write(
    primary: &dyn Store,
    legacy: Option<&dyn Store>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    let lasting = LastingSecret::of_key(key);
    // Past every stamp this write can see, read with no prompt.
    let primary_seen = primary.generation(key);
    let generation =
        next_generation(primary_seen.max(legacy.and_then(|legacy| legacy.generation(key))));
    let Some(legacy) = legacy else {
        if let Some(secret) = lasting {
            return Err(secret.refusal().to_owned());
        }
        // keyutils alone (no Secret Service answered): stamped all the same,
        // so a process that sees a Secret Service with an older stamp never
        // answers that copy over this one, nor clears this one.
        return primary.set(key, value, Some(generation));
    };
    if let Err(error) = primary.set(key, value, Some(generation)) {
        if lasting.is_some() {
            return Err(error);
        }
        // Past the generation the failed write used, which it may have left
        // on the Secret Service's copy: the fallback is never a tie it loses.
        let fallback = next_generation(Some(generation));
        if let Err(kept) = legacy.set(key, value, Some(fallback)) {
            // Unstamped, beside a stamped Secret Service copy, it would lose
            // the next read and be cleared: the write fails instead.
            if primary_seen.is_some() {
                tracing::warn!(error = %kept, "secrets: the session keyring could not keep a stamped secret");
                return Err(error);
            }
            legacy.set(key, value, None).map_err(|_| error.clone())?;
        }
        tracing::warn!(%error, "secrets: the Secret Service did not take a secret; kept in the session keyring until it does");
        return Ok(());
    }
    clear_older_copy(legacy, key, Some((value, generation)))
}

/// After the Secret Service took a write (`value`) or a delete (`None`):
/// leave no keyutils copy that would win the next read. Cleared, or — if
/// keyutils will not delete it — given the new value, or an error if that
/// fails too (or on a delete, where there is no value to give it).
///
/// A keyutils that cannot be reached at all (no session keyring, or `keyctl`
/// blocked, as Docker's default seccomp profile does) holds nothing that
/// could win a read — [`read`] falls through to the primary when keyutils
/// errs — so its outage is not this write's failure.
fn clear_older_copy(
    legacy: &dyn Store,
    key: &str,
    value: Option<(&str, u64)>,
) -> Result<(), String> {
    let Err(error) = legacy.delete(key) else {
        return Ok(());
    };
    match legacy.get(key) {
        Ok(Some(_)) => {}
        Ok(None) => return Ok(()),
        Err(unreadable) => {
            tracing::debug!(%error, %unreadable, "secrets: the session keyring cannot be reached; nothing there can win a read");
            return Ok(());
        }
    }
    let Some((value, generation)) = value else {
        return Err(error);
    };
    tracing::warn!(%error, "secrets: an older copy could not be cleared from the session keyring; overwriting it");
    legacy.set(key, value, Some(generation)).map_err(|_| {
        format!("could not store secret: an older copy stays in the session keyring ({error})")
    })
}

/// The delete rule: both stores, or an error — a legacy copy that survives a
/// delete would come back on the next read.
fn remove(primary: &dyn Store, legacy: Option<&dyn Store>, key: &str) -> Result<(), String> {
    primary.delete(key)?;
    match legacy {
        Some(legacy) => clear_older_copy(legacy, key, None),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    struct Fake {
        held: Mutex<HashMap<String, String>>,
        gens: Mutex<HashMap<String, u64>>,
        refuse_reads: bool,
        refuse_writes: bool,
        refuse_deletes: bool,
        /// A stamp cannot be written (EDQUOT, a quota full).
        refuse_stamps: bool,
        /// A value cannot be written (the store locked again, a lost D-Bus
        /// reply, EDQUOT), while a stamp can.
        refuse_values: bool,
        /// The process dies between the two writes: the first lands, the
        /// second never runs.
        cut: bool,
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
        fn stamped(key: &str, value: &str, generation: u64) -> Self {
            let fake = Self::holding(key, value);
            fake.gens
                .lock()
                .expect("lock")
                .insert(key.to_owned(), generation);
            fake
        }
        fn gen(&self, key: &str) -> Option<u64> {
            self.gens.lock().expect("lock").get(key).copied()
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
        /// The real stores' order ([`stamped_set`]), with the failures the
        /// flags name.
        fn set(&self, key: &str, value: &str, generation: Option<u64>) -> Result<(), String> {
            if self.refuse_writes {
                return Err("refused".to_owned());
            }
            let existing = self.has(key);
            let wrote = std::cell::Cell::new(0_u8);
            let step = || {
                if self.cut && wrote.get() == 1 {
                    return Err("cut".to_owned());
                }
                wrote.set(wrote.get() + 1);
                Ok(())
            };
            stamped_set(
                existing,
                || {
                    step()?;
                    if self.refuse_values {
                        return Err("value refused".to_owned());
                    }
                    self.held
                        .lock()
                        .expect("lock")
                        .insert(key.to_owned(), value.to_owned());
                    Ok(())
                },
                || {
                    step()?;
                    match generation {
                        Some(_) if self.refuse_stamps => Err("quota".to_owned()),
                        Some(generation) => {
                            self.gens
                                .lock()
                                .expect("lock")
                                .insert(key.to_owned(), generation);
                            Ok(())
                        }
                        None => {
                            self.gens.lock().expect("lock").remove(key);
                            Ok(())
                        }
                    }
                },
                || {
                    self.gens.lock().expect("lock").remove(key);
                },
            )
        }
        fn delete(&self, key: &str) -> Result<(), String> {
            if self.refuse_deletes {
                return Err("refused".to_owned());
            }
            self.held.lock().expect("lock").remove(key);
            self.gens.lock().expect("lock").remove(key);
            Ok(())
        }
        fn generation(&self, key: &str) -> Option<u64> {
            if self.refuse_reads {
                return None;
            }
            self.gen(key)
        }
    }

    #[test]
    fn an_older_keyutils_secret_moves_to_the_secret_service_on_first_read() {
        let ss = Fake::default();
        let keyutils = Fake::holding("token", "s3cret");
        assert_eq!(
            read(&ss, Some(&keyutils), "token", false),
            Ok(Some("s3cret".to_owned()))
        );
        assert!(ss.has("token"), "now in the Secret Service");
        assert!(!keyutils.has("token"), "and gone from keyutils");
    }

    /// What another process writes under its own lock is read without being
    /// moved: the copy that counts answers, and both stay as they are.
    #[test]
    fn a_read_in_place_answers_the_newer_copy_and_writes_nothing() {
        let ss = Fake::stamped("account/acme/session", "old", 1);
        let keyutils = Fake::stamped("account/acme/session", "new", 2);
        let read = |key| read(&Asking(&ss), Some(&keyutils), key, true);
        assert_eq!(read("account/acme/session"), Ok(Some("new".to_owned())));
        assert_eq!(ss.value("account/acme/session").as_deref(), Some("old"));
        assert!(keyutils.has("account/acme/session"));
    }

    #[test]
    fn a_refused_move_keeps_the_secret_where_it_was_and_still_answers() {
        let ss = Fake {
            refuse_writes: true,
            ..Fake::default()
        };
        let keyutils = Fake::holding("token", "s3cret");
        assert_eq!(
            read(&ss, Some(&keyutils), "token", false),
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
            read(&ss, Some(&keyutils), "token", false),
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
            read(&ss, Some(&keyutils), "token", false),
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
            read(&ss, Some(&keyutils), "token", false),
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
            read(&ss, Some(&keyutils), "token", false),
            Ok(Some("s3cret".to_owned()))
        );
        let empty = Fake::default();
        assert!(
            read(&ss, Some(&empty), "token", false).is_err(),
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
            read(&ss, Some(&keyutils), "token", false),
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
            read(&ss, Some(&keyutils), "token", false),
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
        assert_eq!(
            read(&keyutils, None, "token", false),
            Ok(Some("v".to_owned()))
        );
        remove(&keyutils, None, "token").expect("delete");
        assert_eq!(read(&keyutils, None, "token", false), Ok(None));
    }

    /// Both families `LastingSecret` names, as keeper-core spells the keys.
    fn lasting_keys() -> [String; 2] {
        [
            keeper_core::platform::store_passphrase_keychain_key("01A"),
            "recovery_key/01A".to_owned(),
        ]
    }

    #[test]
    fn a_lasting_secret_the_secret_service_refuses_is_an_error_not_a_session_copy() {
        for key in lasting_keys() {
            let ss = Fake {
                refuse_writes: true,
                ..Fake::default()
            };
            let keyutils = Fake::default();
            assert_eq!(
                write(&ss, Some(&keyutils), &key, "pass"),
                Err("refused".to_owned()),
                "{key}"
            );
            assert!(!keyutils.has(&key), "{key} never reaches keyutils");
        }
    }

    #[test]
    fn a_lasting_secret_is_refused_where_secrets_end_with_the_session() {
        for key in lasting_keys() {
            let keyutils = Fake::default();
            let refused = write(&keyutils, None, &key, "pass").expect_err("refused");
            assert_eq!(
                Some(refused.as_str()),
                LastingSecret::of_key(&key).map(LastingSecret::refusal),
                "{key}: Rust's sentence, the one Settings and the dialog show"
            );
            assert!(!keyutils.has(&key), "{key} not kept");
        }
        // Everything else still lives in the session keyring there.
        let keyutils = Fake::default();
        write(&keyutils, None, "session/01A", "v").expect("a session may");
    }

    #[test]
    fn a_lasting_secret_goes_to_a_willing_secret_service() {
        for key in lasting_keys() {
            let ss = Fake::default();
            let keyutils = Fake::holding(&key, "older");
            write(&ss, Some(&keyutils), &key, "pass").expect("stored");
            assert_eq!(ss.value(&key).as_deref(), Some("pass"));
            assert!(!keyutils.has(&key), "the older copy cannot win");
        }
    }

    #[test]
    fn an_unreachable_session_keyring_does_not_fail_a_secret_service_write() {
        // keyctl blocked (a container's seccomp profile): every keyutils call errs.
        let keyutils = Fake {
            refuse_reads: true,
            refuse_writes: true,
            refuse_deletes: true,
            ..Fake::default()
        };
        let ss = Fake::default();
        write(&ss, Some(&keyutils), "token", "v").expect("the Secret Service has it");
        assert_eq!(
            read(&ss, Some(&keyutils), "token", false),
            Ok(Some("v".to_owned()))
        );
        remove(&ss, Some(&keyutils), "token").expect("deleted");
        assert_eq!(read(&ss, Some(&keyutils), "token", false), Ok(None));
    }

    #[test]
    fn only_a_missing_default_keyring_is_created() {
        let created = std::cell::Cell::new(false);
        let create = || {
            created.set(true);
            Ok("login")
        };
        assert_eq!(
            default_or_created(Err(dbus_secret_service::Error::NoResult), create).ok(),
            Some("login")
        );
        assert!(created.take(), "no default collection: one is created");

        for found in [
            Ok("default"),
            Err(dbus_secret_service::Error::Locked),
            Err(dbus_secret_service::Error::Unavailable),
        ] {
            let _ = default_or_created(found, || {
                created.set(true);
                Ok("login")
            });
            assert!(!created.get(), "never over an existing or unreachable one");
        }
    }

    /// A Secret Service whose write of one key puts up an unlock prompt: it
    /// says so on `entered`, then waits until the person answers on `answer`.
    struct Prompting {
        inner: Fake,
        on: &'static str,
        entered: mpsc::SyncSender<()>,
        answer: Mutex<mpsc::Receiver<()>>,
    }

    impl Store for Prompting {
        fn get(&self, key: &str) -> Result<Option<String>, String> {
            self.inner.get(key)
        }
        fn set(&self, key: &str, value: &str, generation: Option<u64>) -> Result<(), String> {
            if key == self.on {
                let _ = self.entered.send(());
                let _ = self.answer.lock().expect("lock").recv();
            }
            self.inner.set(key, value, generation)
        }
        fn delete(&self, key: &str) -> Result<(), String> {
            self.inner.delete(key)
        }
    }

    /// Long enough for any loaded runner to schedule a thread that is free to run.
    const FREE: Duration = Duration::from_secs(20);
    /// Long enough to see a thread that should wait has not finished.
    const HELD: Duration = Duration::from_millis(300);

    #[test]
    fn a_prompt_on_one_key_holds_up_that_key_and_no_other() {
        const PROMPTED: &str = "store_passphrase/01A";
        let locks = KeyLocks::new();
        let (entered_tx, entered) = mpsc::sync_channel(1);
        let (answer, answer_rx) = mpsc::channel();
        let ss = Prompting {
            inner: Fake::default(),
            on: PROMPTED,
            entered: entered_tx,
            answer: Mutex::new(answer_rx),
        };
        let keyutils = Fake::default();
        let (locks, ss, keyutils) = (&locks, &ss, &keyutils);
        let (other, same) = std::thread::scope(|scope| {
            scope.spawn(move || {
                let _key = locks.hold(PROMPTED);
                write(ss, Some(keyutils), PROMPTED, "pass")
            });
            let prompt_up = entered.recv_timeout(FREE).is_ok();

            let (other_tx, other_rx) = mpsc::channel();
            scope.spawn(move || {
                let _key = locks.hold("session/01A");
                let _ = other_tx.send(write(ss, Some(keyutils), "session/01A", "v"));
            });
            let other = other_rx.recv_timeout(FREE);

            let (same_tx, same_rx) = mpsc::channel();
            scope.spawn(move || {
                let _key = locks.hold(PROMPTED);
                let _ = same_tx.send(read(ss, Some(keyutils), PROMPTED, false));
            });
            let same_before = same_rx.recv_timeout(HELD).ok();
            // The person answers the prompt; the write finishes, then the read.
            let _ = answer.send(());
            let same_after = same_rx.recv_timeout(FREE);
            assert!(prompt_up, "the write raised its prompt");
            (other, (same_before, same_after))
        });
        assert_eq!(
            other,
            Ok(Ok(())),
            "another key is written while the prompt is up"
        );
        let (before, after) = same;
        assert_eq!(before, None, "the same key waits for the prompt's answer");
        assert_eq!(
            after,
            Ok(Ok(Some("pass".to_owned()))),
            "and then reads what the write stored, never an older value"
        );
    }

    #[test]
    fn a_key_is_free_again_once_its_call_ends_even_by_a_panic() {
        let locks = KeyLocks::new();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _key = locks.hold("token");
            panic!("inside the call");
        }));
        assert!(panicked.is_err());
        assert!(
            locks.held.lock().expect("lock").is_empty(),
            "the key was released"
        );
    }

    /// A Secret Service whose item is locked: `get` prompts (counted),
    /// `get_quiet` answers [`LOCKED`].
    struct LockedService {
        prompts: std::sync::atomic::AtomicUsize,
        value: String,
    }

    impl Store for LockedService {
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            self.prompts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Some(self.value.clone()))
        }
        fn get_quiet(&self, _: &str) -> Result<Option<String>, String> {
            Err(LOCKED.to_owned())
        }
        fn set(&self, _: &str, _: &str, _: Option<u64>) -> Result<(), String> {
            self.prompts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    /// E05 S1 review, finding 2: keeperd's quiet read of a locked item is an
    /// error and never prompts; with a keyutils copy it answers that copy and
    /// moves nothing (the move would write the Secret Service, and prompt).
    #[test]
    fn a_quiet_read_never_prompts() {
        let ss = LockedService {
            prompts: std::sync::atomic::AtomicUsize::new(0),
            value: "stale".to_owned(),
        };
        let empty = Fake::default();
        assert_eq!(
            read(&ss, Some(&empty), "token", true),
            Err(LOCKED.to_owned())
        );
        let keyutils = Fake::holding("token", "rotated");
        assert_eq!(
            read(&ss, Some(&keyutils), "token", true),
            Ok(Some("rotated".to_owned()))
        );
        assert_eq!(ss.prompts.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(keyutils.has("token"), "nothing moved");
    }

    /// E05 S1 review, finding 3, embedded → daemon: the app rotated a token
    /// into keyutils while the Secret Service would not take it; keeperd's
    /// read (quiet or not) answers the rotated token, never the Secret
    /// Service's stale one.
    #[test]
    fn keeperd_reads_the_token_the_app_rotated_into_keyutils() {
        let ss = Fake::holding("token", "stale");
        let keyutils = Fake::holding("token", "rotated");
        assert_eq!(
            read(&ss, Some(&keyutils), "token", true),
            Ok(Some("rotated".to_owned()))
        );
        assert_eq!(
            read(&ss, Some(&keyutils), "token", false),
            Ok(Some("rotated".to_owned()))
        );
        assert_eq!(ss.value("token").as_deref(), Some("rotated"), "moved");
    }

    /// E05 S1 review, finding 3, daemon → embedded: keeperd's rotation
    /// reaches the Secret Service and clears an older keyutils copy, so the
    /// app's next read answers keeperd's token, not the stale copy.
    #[test]
    fn the_app_reads_the_token_keeperd_rotated() {
        let ss = Fake::holding("token", "old");
        let keyutils = Fake::holding("token", "stale");
        write(&ss, Some(&keyutils), "token", "fresh").expect("written");
        assert!(!keyutils.has("token"), "the older copy is cleared");
        assert_eq!(
            read(&ss, Some(&keyutils), "token", false),
            Ok(Some("fresh".to_owned()))
        );
    }

    /// E05 S1 security re-check (keeperd under systemd, whose session
    /// keyring is not the login session's): the window in the login session
    /// kept T1 in its keyutils; keeperd then rotated to T2 into the Secret
    /// Service. Back in embedded mode the window's read answers T2, clears
    /// its stale T1, and never writes T1 over T2.
    #[test]
    fn a_stale_keyutils_copy_never_overrides_a_newer_rotation() {
        let login_keyring = Fake::stamped("token", "T1", next_generation(None));
        let ss = Fake::default();
        let keeperds_keyring = Fake::default();
        write(&ss, Some(&keeperds_keyring), "token", "T2").expect("keeperd rotates");
        assert_eq!(
            read(&ss, Some(&login_keyring), "token", true),
            Ok(Some("T2".to_owned())),
            "quietly too"
        );
        assert!(login_keyring.has("token"), "a quiet read clears nothing");
        assert_eq!(
            read(&ss, Some(&login_keyring), "token", false),
            Ok(Some("T2".to_owned()))
        );
        assert_eq!(
            ss.value("token").as_deref(),
            Some("T2"),
            "never overwritten"
        );
        assert!(!login_keyring.has("token"), "the stale copy is cleared");
        assert_eq!(login_keyring.gen("token"), None);
    }

    /// An older keeper's keyutils copy (no stamp) beside a stamped Secret
    /// Service copy is the stale one.
    #[test]
    fn an_unstamped_keyutils_copy_beside_a_stamped_one_is_stale() {
        let ss = Fake::stamped("token", "T2", 200);
        let keyutils = Fake::holding("token", "T1");
        assert_eq!(
            read(&ss, Some(&keyutils), "token", false),
            Ok(Some("T2".to_owned()))
        );
        assert_eq!(ss.value("token").as_deref(), Some("T2"));
    }

    /// A keyutils copy stamped later than the Secret Service's (written while
    /// the Secret Service would not take it) still wins, and moves over with
    /// its own generation.
    #[test]
    fn a_newer_keyutils_copy_wins_and_moves_with_its_generation() {
        let ss = Fake::stamped("token", "T1", 100);
        let keyutils = Fake::stamped("token", "T2", 300);
        assert_eq!(
            read(&ss, Some(&keyutils), "token", false),
            Ok(Some("T2".to_owned()))
        );
        assert_eq!(ss.value("token").as_deref(), Some("T2"));
        assert_eq!(ss.gen("token"), Some(300));
        assert!(!keyutils.has("token"));
    }

    /// Every write is stamped where it lands, later than the one before: a
    /// write the Secret Service refused is stamped in keyutils, and the next
    /// one the Secret Service takes is stamped past it.
    #[test]
    fn writes_are_stamped_where_they_land() {
        let refusing = Fake {
            refuse_writes: true,
            ..Fake::default()
        };
        let keyutils = Fake::default();
        write(&refusing, Some(&keyutils), "token", "T1").expect("kept in keyutils");
        let first = keyutils.gen("token").expect("stamped");
        let ss = Fake::default();
        let later = Fake::default();
        write(&ss, Some(&later), "token", "T2").expect("written");
        assert!(ss.gen("token").expect("stamped") > first);
    }

    /// Neon 2026-12-20, finding 1: keyutils alone (no Secret Service answered)
    /// stamps too. A process that later sees a Secret Service holding an
    /// older stamped copy answers the keyutils one and never clears it.
    #[test]
    fn a_keyutils_only_write_is_stamped() {
        let keyutils = Fake::default();
        write(&keyutils, None, "token", "T2").expect("written");
        assert!(keyutils.gen("token").is_some(), "stamped");
        let ss = Fake::stamped("token", "T1", 1);
        assert_eq!(
            read(&ss, Some(&keyutils), "token", false),
            Ok(Some("T2".to_owned()))
        );
        assert_eq!(ss.value("token").as_deref(), Some("T2"), "moved over");
        assert!(ss.gen("token") > Some(1));
    }

    /// Finding 1's regression, with a stamped Secret Service copy: a write
    /// the Secret Service refuses is kept in keyutils stamped past it, and
    /// wins the next read.
    #[test]
    fn a_secret_kept_while_the_secret_service_refuses_beats_its_stamped_copy() {
        let ss = Fake {
            refuse_writes: true,
            ..Fake::stamped("token", "T1", 5_000)
        };
        let keyutils = Fake::default();
        write(&ss, Some(&keyutils), "token", "T2").expect("kept in keyutils");
        assert!(keyutils.gen("token") > Some(5_000));
        assert_eq!(
            read(&ss, Some(&keyutils), "token", true),
            Ok(Some("T2".to_owned()))
        );
    }

    /// Finding 3 (a): keyutils cannot keep the stamp (a full quota) while the
    /// Secret Service refuses the write and holds a stamped copy: the write
    /// fails rather than leave an unstamped value that would lose and be
    /// cleared. With an unstamped Secret Service copy it is kept unstamped,
    /// as before stamps.
    #[test]
    fn an_unstampable_fallback_beside_a_stamped_copy_fails_the_write() {
        let ss = Fake {
            refuse_writes: true,
            ..Fake::stamped("token", "T1", 5_000)
        };
        let keyutils = Fake {
            refuse_stamps: true,
            ..Fake::default()
        };
        assert!(write(&ss, Some(&keyutils), "token", "T2").is_err());
        assert!(!keyutils.has("token"), "no value without its stamp");

        let unstamped = Fake {
            refuse_writes: true,
            ..Fake::holding("token", "T1")
        };
        write(&unstamped, Some(&keyutils), "token", "T2").expect("kept unstamped");
        assert_eq!(
            read(&unstamped, Some(&keyutils), "token", true),
            Ok(Some("T2".to_owned()))
        );
    }

    /// Finding 2: the generation is floored past every stamp seen, so a
    /// clock stepped back, or a write in the same millisecond as another
    /// process's, still stamps above the copy it replaces.
    #[test]
    fn a_generation_passes_what_it_saw_whatever_the_clock() {
        // A counter of this test's own: the process's is shared with every
        // other test in it (plain `cargo test`).
        let last = AtomicU64::new(0);
        // The clock stepped back below another process's stamp.
        assert_eq!(next_generation_at(1_000, Some(9_000), &last), 9_001);
        // Another process stamped this very millisecond.
        let last = AtomicU64::new(0);
        let now = 50_000;
        assert_eq!(next_generation_at(now, Some(now), &last), now + 1);
        // And past the last one given, the clock and `seen` lower.
        assert_eq!(next_generation_at(10, Some(5), &last), now + 2);
        // And a write sees the stamps of both stores before it writes.
        let ss = Fake::stamped("token", "T1", u64::MAX / 2);
        let keyutils = Fake::default();
        write(&ss, Some(&keyutils), "token", "T2").expect("written");
        assert!(ss.gen("token") > Some(u64::MAX / 2));
    }

    /// Neon on `ce34466d`, scenario 1: the Secret Service takes the stamp of
    /// no write whose value it refused. The value write fails, so the item
    /// keeps its old value and its old stamp; the fallback copy, stamped past
    /// the attempt, answers.
    #[test]
    fn a_refused_value_never_takes_the_new_stamp() {
        let ss = Fake {
            refuse_values: true,
            ..Fake::stamped("token", "T1", 100)
        };
        let keyutils = Fake::default();
        write(&ss, Some(&keyutils), "token", "T2").expect("kept in keyutils");
        assert_eq!(ss.value("token").as_deref(), Some("T1"));
        assert_eq!(
            ss.gen("token"),
            Some(100),
            "the old value keeps its old stamp"
        );
        assert_eq!(
            read(&ss, Some(&keyutils), "token", false),
            Ok(Some("T2".to_owned()))
        );
        assert!(keyutils.has("token"), "the move failed too; T2 stays");
    }

    /// Scenario 2, cut between the two writes of an existing item: the new
    /// value under the old stamp. The fallback copy, stamped past it, wins.
    #[test]
    fn a_write_cut_between_value_and_stamp_never_brings_the_old_value_back() {
        let ss = Fake {
            cut: true,
            ..Fake::stamped("token", "T1", 100)
        };
        let keyutils = Fake::default();
        write(&ss, Some(&keyutils), "token", "T2").expect("kept in keyutils");
        assert_eq!(ss.value("token").as_deref(), Some("T2"));
        assert_eq!(ss.gen("token"), Some(100));
        assert!(keyutils.gen("token") > Some(100));
        assert_eq!(
            read(&ss, Some(&keyutils), "token", true),
            Ok(Some("T2".to_owned()))
        );
        // A new keyutils entry cut after its stamp: the stamp alone is
        // never read, and the Secret Service answers.
        let orphan = Fake {
            cut: true,
            ..Fake::default()
        };
        assert!(orphan.set("other", "T9", Some(7)).is_err());
        assert!(!orphan.has("other"));
        let fresh = Fake::stamped("other", "T3", 1);
        assert_eq!(
            read(&fresh, Some(&orphan), "other", true),
            Ok(Some("T3".to_owned()))
        );
    }

    /// Scenario 3: keyutils holds a stale entry and cannot take the new value
    /// (a full quota) while the Secret Service refuses the write: the stale
    /// value keeps its old stamp, loses to the Secret Service's newer copy,
    /// and the write fails.
    #[test]
    fn a_refused_keyutils_value_over_a_stale_entry_keeps_its_old_stamp() {
        let ss = Fake {
            refuse_writes: true,
            ..Fake::stamped("token", "T2", 200)
        };
        let keyutils = Fake {
            refuse_values: true,
            ..Fake::stamped("token", "T1", 100)
        };
        assert!(write(&ss, Some(&keyutils), "token", "T3").is_err());
        assert_eq!(keyutils.gen("token"), Some(100), "no new stamp on T1");
        assert_eq!(
            read(&ss, Some(&keyutils), "token", true),
            Ok(Some("T2".to_owned()))
        );
    }

    /// Scenario 4: the failed primary write may have left its stamp (a lost
    /// D-Bus reply after the stamp landed); the fallback is stamped strictly
    /// past it, so a read never meets a tie it resolves to the stale side.
    #[test]
    fn the_fallback_is_stamped_past_the_attempt() {
        // Stamped, then answered as a failure.
        struct LostReply(Fake);
        impl Store for LostReply {
            fn get(&self, key: &str) -> Result<Option<String>, String> {
                self.0.get(key)
            }
            fn set(&self, key: &str, value: &str, generation: Option<u64>) -> Result<(), String> {
                self.0.set(key, value, generation)?;
                Err("no reply".to_owned())
            }
            fn delete(&self, key: &str) -> Result<(), String> {
                self.0.delete(key)
            }
            fn generation(&self, key: &str) -> Option<u64> {
                self.0.generation(key)
            }
        }
        let ss = LostReply(Fake::stamped("token", "T1", 100));
        let keyutils = Fake::default();
        write(&ss, Some(&keyutils), "token", "T2").expect("kept in keyutils");
        let attempt = ss.0.gen("token").expect("the attempt's stamp");
        assert!(keyutils.gen("token") > Some(attempt), "never a tie");
        assert_eq!(
            read(&ss, Some(&keyutils), "token", true),
            Ok(Some("T2".to_owned()))
        );
    }

    #[test]
    fn persistent_session_reuses_one_connection_and_reconnects_once_on_stale_error() {
        use std::sync::atomic::AtomicUsize;

        let session = PersistentSession::<usize>::new();
        let connects = AtomicUsize::new(0);
        let connect = || {
            let id = connects.fetch_add(1, Ordering::SeqCst) + 1;
            Ok::<usize, &'static str>(id)
        };
        let is_stale = |err: &&'static str| *err == "stale";

        // 100 consecutive reads reuse the single connection (1 connect total).
        for _ in 0..100 {
            let id = session
                .with_retry(connect, is_stale, |id| Ok(*id))
                .expect("read");
            assert_eq!(id, 1);
        }
        assert_eq!(connects.load(Ordering::SeqCst), 1, "100 reads = 1 session");

        // A non-stale error (e.g. Locked) does NOT drop or reconnect the session.
        assert_eq!(
            session.with_retry(connect, is_stale, |_| Err::<usize, _>("locked")),
            Err("locked")
        );
        assert_eq!(connects.load(Ordering::SeqCst), 1);

        // Simulate gnome-keyring-daemon restart: old session 1 fails with stale,
        // so `with_retry` drops it, reconnects ONCE (session 2), and succeeds.
        let recovered = session
            .with_retry(connect, is_stale, |id| {
                if *id == 1 {
                    Err("stale")
                } else {
                    Ok(*id)
                }
            })
            .expect("reconnected once and succeeded");
        assert_eq!(recovered, 2);
        assert_eq!(connects.load(Ordering::SeqCst), 2);

        // 100 more reads reuse session 2 with zero additional connects.
        for _ in 0..100 {
            let id = session
                .with_retry(connect, is_stale, |id| Ok(*id))
                .expect("read after reconnect");
            assert_eq!(id, 2);
        }
        assert_eq!(connects.load(Ordering::SeqCst), 2);

        // If the daemon stays down across the reconnect, `with_retry` drops the
        // broken session and returns the error without looping.
        assert_eq!(
            session.with_retry(connect, is_stale, |_| Err::<usize, _>("stale")),
            Err("stale")
        );
        assert_eq!(connects.load(Ordering::SeqCst), 3);

        // A subsequent call starts fresh (not reusing a broken handle) and tries
        // at most one connect when the fresh connection itself returns stale.
        assert_eq!(
            session.with_retry(connect, is_stale, |_| Err::<usize, _>("stale")),
            Err("stale")
        );
        assert_eq!(connects.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn prompt_gate_allows_at_most_one_prompt_per_lock_episode_and_resets_on_unlock() {
        use std::sync::atomic::AtomicUsize;

        let gate = PromptGate::new();
        assert!(!gate.is_prompted());
        assert!(gate.try_begin_prompt(), "first prompt in episode allowed");
        assert!(gate.is_prompted());
        for _ in 0..10 {
            assert!(
                !gate.try_begin_prompt(),
                "repeated calls while locked must never pop dialogs in a loop"
            );
        }

        // Any unlocked observation clears the latch for a future lock episode.
        gate.note_unlocked();
        assert!(!gate.is_prompted());

        // Concurrent threads racing while locked: exactly one wins the prompt.
        let winners = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    if gate.try_begin_prompt() {
                        winners.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
        });
        assert_eq!(winners.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn dynamic_store_selection_covers_bare_bus_systemd_bus_seen_and_bus_errors() {
        assert!(session_bus_configured_in(Some(
            "unix:path=/tmp/dbus-test-123"
        )));
        assert!(!session_bus_configured_in(None));
        assert!(!session_bus_configured_in(Some("")));
        assert!(!session_bus_configured_in(Some("  ")));
        assert!(!session_bus_configured_in(Some("disabled:")));
        assert!(session_bus_disabled_in(Some("disabled:")));
        assert!(session_bus_disabled_in(Some("DISABLED:")));

        // 1. Bare Wayland compositor / SSH / CI with pam_systemd session bus
        //    and NO owned or activatable org.freedesktop.secrets -> keyutils.
        assert!(!use_secret_service(
            false,
            Some("unix:path=/run/user/1000/bus"),
            true,
            || BusSecretsProbe::Absent
        ));

        // 2. systemd keeperd.service (no DBUS_SESSION_BUS_ADDRESS, relies on
        //    $XDG_RUNTIME_DIR/bus) with activatable Secret Service not yet
        //    started -> Secret Service (never silently falls back to Ok(None)).
        assert!(use_secret_service(false, None, true, || {
            BusSecretsProbe::Expected
        }));

        // 3. Previously seen Secret Service -> stays on Secret Service without
        //    re-probing org.freedesktop.DBus.
        assert!(use_secret_service(true, None, false, || {
            panic!("bus probe not needed once Secret Service was seen")
        }));

        // 4. Querying org.freedesktop.DBus failed on a configured/present
        //    session bus -> fail closed to Secret Service.
        assert!(use_secret_service(
            false,
            Some("unix:abstract=/tmp/dbus-isolated"),
            false,
            || BusSecretsProbe::BusError
        ));
        assert!(use_secret_service(false, None, true, || {
            BusSecretsProbe::BusError
        }));

        // 5. Explicitly disabled bus -> pure keyutils without probing D-Bus.
        assert!(!use_secret_service(false, Some("disabled:"), true, || {
            panic!("disabled bus must never probe D-Bus")
        }));

        // 6. Pure headless (no env, no default bus socket) -> keyutils alone.
        assert!(!use_secret_service(false, None, false, || {
            panic!("no bus socket: no probe")
        }));
    }

    #[test]
    fn dbus_is_locked_error_maps_to_locked_without_reconnecting() {
        let is_locked = dbus_secret_service::Error::Dbus(dbus::Error::new_custom(
            "org.freedesktop.Secret.Error.IsLocked",
            "Cannot get secret of a locked object",
        ));
        assert!(is_locked_error(&is_locked));
        assert!(!is_reconnectable(&is_locked));
        assert_eq!(worded_read_error(is_locked), LOCKED);

        let is_locked_write = dbus_secret_service::Error::Dbus(dbus::Error::new_custom(
            "org.freedesktop.Secret.Error.IsLocked",
            "Cannot set secret of a locked object",
        ));
        assert_eq!(worded_write_error(is_locked_write), LOCKED);

        let is_locked_del = dbus_secret_service::Error::Dbus(dbus::Error::new_custom(
            "org.freedesktop.Secret.Error.IsLocked",
            "Cannot delete locked object",
        ));
        assert_eq!(
            worded_delete_error(is_locked_del),
            format!("could not delete secret: {LOCKED}")
        );

        let unavailable_del = dbus_secret_service::Error::Dbus(dbus::Error::new_custom(
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.freedesktop.secrets was not provided",
        ));
        assert!(!is_locked_error(&unavailable_del));
        assert!(is_reconnectable(&unavailable_del));
        assert_eq!(
            worded_delete_error(unavailable_del),
            format!("could not delete secret: {KEYRING_UNAVAILABLE}")
        );
    }

    #[test]
    fn prompting_set_updates_existing_item_after_unlocking_encrypted_collection_without_duplicates()
    {
        use std::cell::{Cell, RefCell};

        // Simulates an encrypted binary login.keyring whose existing item
        // (with older keeper_generation=1) is hidden from SearchItems until
        // the default collection is unlocked.
        let locked = Cell::new(true);
        let items: RefCell<Vec<(String, u64)>> = RefCell::new(vec![("old-token".to_owned(), 1)]);
        let created = Cell::new(0usize);
        let updated = Cell::new(0usize);

        upsert_with_unlock(
            || {
                if locked.get() {
                    return Ok::<Option<usize>, String>(None);
                }
                Ok(if items.borrow().is_empty() {
                    None
                } else {
                    Some(0)
                })
            },
            || {
                locked.set(false);
                Ok(())
            },
            |idx| {
                updated.set(updated.get() + 1);
                items.borrow_mut()[idx] = ("new-token".to_owned(), 2);
                Ok(())
            },
            |()| {
                created.set(created.get() + 1);
                items.borrow_mut().push(("new-token".to_owned(), 2));
                Ok(())
            },
        )
        .expect("upsert succeeds");

        assert_eq!(updated.get(), 1, "existing item must be updated in place");
        assert_eq!(created.get(), 0, "must never create a duplicate item");
        assert_eq!(*items.borrow(), vec![("new-token".to_owned(), 2)]);
    }

    #[test]
    fn collection_identifier_decoder_and_auto_unlock_location_match_gnome_keyring() {
        assert_eq!(
            decode_collection_identifier("Default_5fkeyring").as_deref(),
            Some("Default_keyring")
        );
        assert_eq!(
            decode_collection_identifier("my_2dwork_20ring").as_deref(),
            Some("my-work ring")
        );
        assert_eq!(
            decode_collection_identifier("plain_name").as_deref(),
            Some("plain_name")
        );
        assert_eq!(
            decode_collection_identifier("trailing_").as_deref(),
            Some("trailing_")
        );

        assert_eq!(
            auto_unlock_keyring_location("/org/freedesktop/secrets/collection/Default_5fkeyring")
                .as_deref(),
            Some("LOCAL:/keyrings/Default_keyring.keyring")
        );
        assert_eq!(
            auto_unlock_keyring_location("/org/freedesktop/secrets/collection/Default_5fkeyring/1")
                .as_deref(),
            Some("LOCAL:/keyrings/Default_keyring.keyring")
        );
        // `login`, `session`, and non-collection paths must fail closed.
        assert_eq!(
            auto_unlock_keyring_location("/org/freedesktop/secrets/collection/login"),
            None
        );
        assert_eq!(
            auto_unlock_keyring_location("/org/freedesktop/secrets/collection/login/1"),
            None
        );
        assert_eq!(
            auto_unlock_keyring_location("/org/freedesktop/secrets/collection/session"),
            None
        );
        assert_eq!(
            auto_unlock_keyring_location("/org/freedesktop/secrets/aliases/default"),
            None
        );
    }

    #[test]
    fn silent_unlock_protocol_unlocks_without_prompt_and_dismisses_when_prompt_needed() {
        use std::cell::RefCell;

        // Case A: prompt == "/" and unlocked non-empty -> SilentUnlock::Unlocked,
        // neither complete_prompt nor dismiss is called, and PromptGate stays untouched.
        let gate = PromptGate::new();
        let dismissed = RefCell::new(Vec::<String>::new());
        let completed = RefCell::new(Vec::<String>::new());
        let outcome = run_silent_unlock(
            || {
                Ok::<_, ()>((
                    vec!["/org/freedesktop/secrets/collection/Default_5fkeyring".to_owned()],
                    "/".to_owned(),
                ))
            },
            || false,
            |path| {
                completed.borrow_mut().push(path.to_owned());
                Ok(SilentUnlock::Unlocked)
            },
            |path| dismissed.borrow_mut().push(path.to_owned()),
        )
        .expect("silent unlock");
        assert_eq!(outcome, SilentUnlock::Unlocked);
        assert!(dismissed.borrow().is_empty());
        assert!(completed.borrow().is_empty());
        assert!(
            !gate.is_prompted(),
            "silent unlock must never consume PromptGate"
        );

        // Case B: prompt != "/" and login cannot auto-unlock -> Prompt.Dismiss
        // is called immediately with the prompt path (never Prompt.Prompt),
        // returning PromptRequired.
        let outcome = run_silent_unlock(
            || Ok::<_, ()>((Vec::new(), "/org/freedesktop/secrets/prompt/p42".to_owned())),
            || false,
            |path| {
                completed.borrow_mut().push(path.to_owned());
                Ok(SilentUnlock::Unlocked)
            },
            |path| dismissed.borrow_mut().push(path.to_owned()),
        )
        .expect("prompt required");
        assert_eq!(outcome, SilentUnlock::PromptRequired);
        assert_eq!(
            *dismissed.borrow(),
            vec!["/org/freedesktop/secrets/prompt/p42".to_owned()]
        );
        assert!(completed.borrow().is_empty());
        assert!(!gate.is_prompted());

        // Case C: prompt != "/" and login holds the saved auto-unlock password
        // -> completes prompt silently without dismissing or consuming PromptGate.
        dismissed.borrow_mut().clear();
        let outcome = run_silent_unlock(
            || Ok::<_, ()>((Vec::new(), "/org/freedesktop/secrets/prompt/u7".to_owned())),
            || true,
            |path| {
                completed.borrow_mut().push(path.to_owned());
                Ok(SilentUnlock::Unlocked)
            },
            |path| dismissed.borrow_mut().push(path.to_owned()),
        )
        .expect("auto-unlock via login");
        assert_eq!(outcome, SilentUnlock::Unlocked);
        assert_eq!(
            *completed.borrow(),
            vec!["/org/freedesktop/secrets/prompt/u7".to_owned()]
        );
        assert!(dismissed.borrow().is_empty());
        assert!(!gate.is_prompted());

        // Case D: prompt == "/" with empty unlocked list -> PromptRequired.
        let outcome = run_silent_unlock(
            || Ok::<_, ()>((Vec::new(), "/".to_owned())),
            || true,
            |_| Ok(SilentUnlock::Unlocked),
            |path| dismissed.borrow_mut().push(path.to_owned()),
        )
        .expect("empty unlocked");
        assert_eq!(outcome, SilentUnlock::PromptRequired);
    }

    #[test]
    fn silent_unlock_gate_prevents_prompt_storm_and_rearms_on_signal_or_login_unlock() {
        let gate = SilentUnlockGate::new();

        // First locked observation (login locked) claims one silent-unlock try.
        assert!(gate.try_claim(false));
        // Repeated reads while login remains locked MUST NOT repeat Service.Unlock.
        for _ in 0..20 {
            assert!(!gate.try_claim(false));
        }

        // Two-keyring transition: user unlocks `login` -> immediately re-arms
        // once so Default_keyring unlocks silently without waiting on a signal.
        assert!(gate.try_claim(true));
        // If Default_keyring still needed its own password (not stored in login),
        // subsequent reads while login stays unlocked MUST NOT storm either.
        for _ in 0..20 {
            assert!(!gate.try_claim(true));
        }

        // A D-Bus change signal (`note_changed`) re-arms exactly once.
        gate.note_changed();
        assert!(gate.try_claim(true));
        assert!(!gate.try_claim(true));

        // Observing an unlocked Secret Service (`note_unlocked`) re-arms for a
        // future lock episode.
        gate.note_unlocked();
        assert!(gate.try_claim(false));
        assert!(!gate.try_claim(false));
    }

    #[test]
    fn dbus_signal_classifiers_match_collection_unlock_and_secret_service_restart() {
        use dbus::arg::{PropMap, RefArg, Variant};

        let mut unlocked_map: PropMap = HashMap::new();
        unlocked_map.insert(
            "Locked".to_owned(),
            Variant(Box::new(false) as Box<dyn RefArg>),
        );
        assert!(collection_properties_changed_unlocked(
            "org.freedesktop.Secret.Collection",
            &unlocked_map,
            &[],
        ));
        assert!(!collection_properties_changed_unlocked(
            "org.freedesktop.Secret.Item",
            &unlocked_map,
            &[],
        ));

        let mut locked_map: PropMap = HashMap::new();
        locked_map.insert(
            "Locked".to_owned(),
            Variant(Box::new(true) as Box<dyn RefArg>),
        );
        assert!(!collection_properties_changed_unlocked(
            "org.freedesktop.Secret.Collection",
            &locked_map,
            &[],
        ));

        let empty_map: PropMap = HashMap::new();
        assert!(collection_properties_changed_unlocked(
            "org.freedesktop.Secret.Collection",
            &empty_map,
            &["Locked".to_owned()],
        ));
        assert!(!collection_properties_changed_unlocked(
            "org.freedesktop.Secret.Collection",
            &empty_map,
            &["Modified".to_owned()],
        ));

        assert!(name_owner_changed_for_secrets(
            "org.freedesktop.secrets",
            ":1.42"
        ));
        assert!(!name_owner_changed_for_secrets(
            "org.freedesktop.secrets",
            ""
        ));
        assert!(!name_owner_changed_for_secrets(
            "org.example.Other",
            ":1.42"
        ));
    }

    #[test]
    fn closed_error_classifier_recognises_locked_and_unavailable() {
        assert!(is_closed_error(LOCKED));
        assert!(is_closed_error(KEYRING_UNAVAILABLE));
        assert!(!is_closed_error("could not read secret: invalid utf-8"));
    }

    /// Real D-Bus / Secret Service verification test driven by an isolated
    /// `dbus-run-session` harness (never touches a desktop session bus).
    #[test]
    #[ignore = "requires an isolated dbus-run-session with gnome-keyring-daemon"]
    fn isolated_dbus_persistent_session_and_restart_recovery() {
        let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .expect("DBUS_SESSION_BUS_ADDRESS must point to an isolated session bus");
        assert!(
            !bus.contains("/run/user/"),
            "refusing to run against a desktop session bus: {bus}"
        );
        let key = std::env::var("KEEPER_TEST_KEY")
            .unwrap_or_else(|_| "agents-server/https://isolated.example.test".to_owned());
        let expected = std::env::var("KEEPER_TEST_VALUE")
            .unwrap_or_else(|_| "isolated-secret-value".to_owned());
        let reads: usize = std::env::var("KEEPER_TEST_REUSE_READS")
            .ok()
            .and_then(|raw| raw.parse().ok())
            .unwrap_or(1000);

        if std::env::var_os("KEEPER_TEST_SEED_ONLY").is_some() {
            set(&key, &expected).expect("seed secret in isolated Secret Service");
            assert_eq!(
                get_quiet(&key).expect("verify seeded secret").as_deref(),
                Some(expected.as_str())
            );
            return;
        }

        if let Ok(target) = std::env::var("KEEPER_TEST_SEED_LOGIN_UNLOCK_FOR") {
            let secret = std::env::var("KEEPER_TEST_LOGIN_UNLOCK_SECRET")
                .expect("KEEPER_TEST_LOGIN_UNLOCK_SECRET must be set");
            let label = std::env::var("KEEPER_TEST_LOGIN_UNLOCK_LABEL")
                .unwrap_or_else(|_| "Unlock password for: Default keyring".to_owned());
            let keyring_location = format!("LOCAL:/keyrings/{target}.keyring");
            let ss = SecretService::connect(EncryptionType::Plain)
                .expect("connect to isolated Secret Service");
            let login_path = dbus::Path::new("/org/freedesktop/secrets/collection/login")
                .expect("valid collection path");
            let login = dbus_secret_service::Collection::new(&ss, login_path);
            let attrs = HashMap::from([("keyring", keyring_location.as_str())]);
            login
                .create_item(&label, attrs, secret.as_bytes(), true, "text/plain")
                .expect("seed unlock password item in login collection");
            return;
        }

        if std::env::var_os("KEEPER_TEST_EXPECT_LOCKED_ONLY").is_some() {
            for attempt in 0..3 {
                let err = get_quiet(&key).expect_err(
                    "locked secondary keyring with no saved login password must fail closed",
                );
                assert_eq!(
                    err, LOCKED,
                    "attempt {attempt}: expected exact LOCKED, got {err}"
                );
            }
            return;
        }

        if std::env::var_os("KEEPER_TEST_TWO_KEYRING_SILENT_UNLOCK").is_some() {
            let stop = Arc::new(AtomicBool::new(false));
            let woke = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let woke_cb = Arc::clone(&woke);
            let watcher = spawn_change_watcher(
                Arc::clone(&stop),
                Arc::new(move || {
                    woke_cb.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .expect("watcher must spawn on isolated session bus");
            // Give the watcher thread a moment to register match rules.
            std::thread::sleep(Duration::from_millis(150));

            let got = get_quiet(&key).expect(
                "two-keyring get_quiet must silently unlock Default_keyring without prompting",
            );
            assert_eq!(got.as_deref(), Some(expected.as_str()));
            assert!(
                !SECRET_SERVICE.prompt_gate.is_prompted(),
                "silent unlock must not consume PromptGate"
            );

            // Unlocking Default_keyring emits PropertiesChanged / CollectionChanged
            // which must wake the D-Bus signal watcher promptly.
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while woke.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(
                woke.load(Ordering::SeqCst) >= 1,
                "D-Bus signal watcher must fire on collection unlock"
            );

            stop.store(true, Ordering::Release);
            watcher.join().expect("watcher thread exits cleanly");
            return;
        }

        if std::env::var_os("KEEPER_TEST_SKIP_SEED").is_none() {
            set(&key, &expected).expect("seed secret in isolated Secret Service");
        }
        assert!(persistent(), "Secret Service must report persistent");
        for i in 0..reads {
            let got = get_quiet(&key).unwrap_or_else(|err| panic!("quiet read {i} failed: {err}"));
            assert_eq!(got.as_deref(), Some(expected.as_str()));
        }

        if let (Ok(ready_path), Ok(go_path)) = (
            std::env::var("KEEPER_TEST_RESTART_READY"),
            std::env::var("KEEPER_TEST_RESTART_GO"),
        ) {
            std::fs::write(&ready_path, "ready").expect("write restart ready marker");
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while !std::path::Path::new(&go_path).exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for harness restart signal at {go_path}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            if std::env::var_os("KEEPER_TEST_EXPECT_LOCKED").is_some() {
                // Repeat 5 quiet reads while locked: every call must return
                // exact LOCKED, and SilentUnlockGate must prevent repeated
                // Service.Unlock / Prompt churn after the first probe.
                for i in 0..5 {
                    let err =
                        get_quiet(&key).expect_err("locked keyring must error, never Ok(None)");
                    assert_eq!(
                        err, LOCKED,
                        "locked read {i} expected LOCKED (not KEYRING_UNAVAILABLE), got: {err}"
                    );
                }
            } else {
                let after = get_quiet(&key).expect("reconnect once after keyring restart");
                assert_eq!(after.as_deref(), Some(expected.as_str()));
            }
        }

        if std::env::var_os("KEEPER_TEST_KEEP_KEY").is_none() {
            let _ = delete(&key);
        }
    }
}
