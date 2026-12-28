//! keeper's local socket in the app (story 123.3; MA/AD-4, A-2, DR-3, SR-4,
//! A-5, DR-17; SR-20, XR-7), on macOS and Linux (E02.2).
//!
//! CI's macOS `Rust (fmt, clippy, test)` job gates the macOS lines; the
//! Linux half builds and runs its tests in `Rust (Linux: the app shell)`.
//! `keeper-cli debug app-start` is its test composition (SR-14): the same
//! order with the same calls.
//!
//! The order at start:
//! 1. The data directory's lock, held for the whole run whether the socket
//!    is on or off ([`take_lock_at`], one `keeper_wire_api::admit` for both
//!    platforms).
//!    - macOS: `take_lock` in `run()`, before the app state, the plugins
//!      and the config windows exist. While another process holds it, ask
//!      again for up to ten seconds; then `run_refused` runs a keeper with
//!      no window, no webview and no app state (Tauri starts the config
//!      windows' webviews before `setup`, so a refusal inside `setup` would
//!      already have served their IPC), which names the holder and offers to
//!      try again.
//!    - Linux: at the head of [`start`]'s task, spawned from `setup`, after
//!      the single-instance plugin has ended a second launch (in `run()` a
//!      second launch would wait ten seconds on the lock before the plugin
//!      could forward it). The bounded wait covers a restart racing the old
//!      process. A keeper that still finds the lock held (no usable session
//!      bus, so the plugin did not end it) already has its windows: it runs
//!      on with the socket off and the A2UI store closed, logs one WARN, and
//!      Settings names the holder ([`lock_holder`]); it never shows
//!      `run_refused`.
//!
//!    When the lock cannot be asked for here, the data opens, the socket
//!    stays off and one WARN is logged ([`announce`]).
//! 2. The app is built and its `setup` opens the data.
//! 3. [`start`]: the lock's holder binds the app's one core
//!    (`keeper_daemon::Core`, KD/AD-1) to this device's domains, switch on or
//!    off — its one list with the `graph` module, worker-free, over
//!    `Hq::sources()` with the person as caller, and the domains' other
//!    modules, through the shell's ports ([`crate::daemon_shell`]) — and
//!    binds it again whenever they change; that runtime is the live one for
//!    the shell and the socket alike. It opens the data directory's one A2UI
//!    store ([`crate::a2ui_store::open`], A2UI/AD-12), then serves
//!    `<data dir>/wire/wire.sock` over the live runtime while `wire.enabled`
//!    is on (a debug build also with `KEEPER_WIRE_DEBUG_ON=1`), and stops
//!    within a second of it going off; a switch-on subscribes each listed
//!    domain's replica to the graph's units and swaps nothing. The reach list (`wire.domains`)
//!    starts empty (A-9); the dispatcher reads `wire.domains`, `wire.writes`
//!    and `wire.surfaces` at every call (123.4, MA/AD-5, A2UI/AD-8), and
//!    [`crate::wire_ipc`] is the Settings section's. A process that does
//!    not hold the lock opens no store
//!    ([`crate::a2ui_store::none_opens`]) and serves nothing.
//!
//! Since story E02 S3 (KD/AD-18) the switches live in `wire/state.db`, the
//! core host's session-state store: the holder's task opens it first (its
//! one-time migration from `keeper.db` included) and fills the slot the
//! core's `wire` module, its switch and its policy read ([`STATE`]). keeper's
//! window attached to `keeperd` runs none of this: it holds `shell.lock`,
//! and `keeperd` owns these stores (`crate::shell_mode`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use keeper_core::platform::Platform as _;
#[cfg(target_os = "macos")]
use keeper_runtime::{LocalDispatcher, Runtime};
#[cfg(target_os = "macos")]
use keeper_runtime_api::Module;
use keeper_wire_api::{Admission, DataLock};
#[cfg(target_os = "macos")]
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons};

/// How long the app asks again while another process holds the lock.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// The lock, kept for the whole run.
static LOCK: OnceLock<Arc<DataLock>> = OnceLock::new();

/// `wire/state.db`, once the holder's task opened it under [`LOCK`]: the
/// embedded core's slot (`keeper_daemon::StateSlot`).
pub(crate) static STATE: OnceLock<Arc<keeper_daemon::state::StateStore>> = OnceLock::new();

/// `true` once [`open_state`] or [`serves_nothing`] has finished settling
/// [`STATE`]: what [`state_opened`] waits for so early embedded `companion.*`
/// calls do not read `companion.enabled` as `false` while `wire/state.db` is
/// still opening.
static STATE_SETTLED: std::sync::LazyLock<tokio::sync::watch::Sender<bool>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::Sender::new(false));

/// Marks [`STATE_SETTLED`] on drop so every path out of [`open_state`] settles
/// waiters.
struct StateSettles;

impl Drop for StateSettles {
    fn drop(&mut self) {
        STATE_SETTLED.send_replace(true);
    }
}

/// The embedded core's `wire/state.db` slot, answering `host`.
pub(crate) fn state_slot(host: keeper_daemon::HostState) -> keeper_daemon::StateSlot {
    keeper_daemon::StateSlot {
        store: &STATE,
        host,
    }
}

/// `wire/state.db`, once open.
pub(crate) fn state() -> Option<Arc<keeper_daemon::state::StateStore>> {
    STATE.get().cloned()
}

fn state_for(data_dir: &Path) -> Option<Arc<keeper_daemon::state::StateStore>> {
    let store = state()?;
    if store.data_dir() == data_dir {
        return Some(store);
    }
    match (
        std::fs::canonicalize(store.data_dir()),
        std::fs::canonicalize(data_dir),
    ) {
        (Ok(a), Ok(b)) if a == b => Some(store),
        _ => None,
    }
}

/// Strictly read-only, fallible lookup of the desktop installation's Story S2
/// preview opt-in decision from `wire/state.db` (`Ok(Some(trimmed))` when the
/// row exists — preserving empty/invalid rows so they never fall back to
/// `keeper.db` — `Ok(None)` ONLY when the row is confirmed absent, `Err(_)`
/// on any SQLite/IO failure).
pub(crate) fn preview_opt_in_raw(data_dir: &Path) -> Result<Option<String>, String> {
    if let Some(store) = state_for(data_dir) {
        return store
            .try_account_settings_preview_opt_in_raw()
            .map_err(|error| error.to_string());
    }
    keeper_daemon::state::read_setting_readonly(
        data_dir,
        keeper_daemon::state::ACCOUNT_SETTINGS_PREVIEW_OPT_IN,
    )
    .map(|opt| opt.map(|v| v.trim().to_owned()))
    .map_err(|error| error.to_string())
}

/// Strictly read-only, fallible lookup of a cached Story S2 machine
/// fingerprint from `wire/state.db`.
pub(crate) fn preview_machine_raw(data_dir: &Path) -> Result<Option<String>, String> {
    if let Some(store) = state_for(data_dir) {
        return store
            .try_account_settings_preview_machine()
            .map_err(|error| error.to_string());
    }
    keeper_daemon::state::read_setting_readonly(
        data_dir,
        keeper_daemon::state::ACCOUNT_SETTINGS_PREVIEW_MACHINE,
    )
    .map(|opt| opt.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()))
    .map_err(|error| error.to_string())
}

/// Strictly read-only, fallible lookup of a cached Story S2 bound device ID
/// from `wire/state.db`.
pub(crate) fn preview_bound_device_raw(data_dir: &Path) -> Result<Option<String>, String> {
    if let Some(store) = state_for(data_dir) {
        return store
            .try_account_settings_bound_device_id()
            .map_err(|error| error.to_string());
    }
    keeper_daemon::state::read_setting_readonly(
        data_dir,
        keeper_daemon::state::ACCOUNT_SETTINGS_BOUND_DEVICE_ID,
    )
    .map(|opt| opt.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()))
    .map_err(|error| error.to_string())
}

/// Strictly read-only, fallible lookup of the Story S2 consenting OIDC
/// principal hash (`ACCOUNT_SETTINGS_PREVIEW_SUBJECT`) from `wire/state.db`.
pub(crate) fn preview_subject_raw(data_dir: &Path) -> Result<Option<String>, String> {
    if let Some(store) = state_for(data_dir) {
        return store
            .try_account_settings_preview_subject()
            .map_err(|error| error.to_string());
    }
    keeper_daemon::state::read_setting_readonly(
        data_dir,
        keeper_daemon::state::ACCOUNT_SETTINGS_PREVIEW_SUBJECT,
    )
    .map(|opt| opt.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()))
    .map_err(|error| error.to_string())
}

/// Clears per-account Story S2 preview state (`opt_in`, `machine`, and
/// `bound_device_id`) from `wire/state.db` in embedded desktop mode when an
/// account is forgotten or replaced by another person.
pub(crate) fn clear_preview_state(data_dir: &Path) -> Result<(), String> {
    if let Some(store) = state_for(data_dir) {
        return store
            .clear_account_settings_preview_state()
            .map_err(|error| error.to_string());
    }
    let state_path = data_dir.join(keeper_daemon::state::STATE_DB);
    if let Some(wire_dir) = state_path.parent() {
        match std::fs::symlink_metadata(wire_dir) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("could not inspect {}: {error}", wire_dir.display())),
            Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => {
                return Err(format!(
                    "{} is a symbolic link or not a directory",
                    wire_dir.display()
                ));
            }
            Ok(_) => {}
        }
    }
    match std::fs::symlink_metadata(&state_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "could not inspect {}: {error}",
                state_path.display()
            ))
        }
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_file() => {
            return Err(format!(
                "{} is a symbolic link or not a regular file",
                state_path.display()
            ));
        }
        Ok(_) => {}
    }
    let lock = DataLock::acquire(data_dir, "keeper (settings preview forget)")
        .map_err(|error| format!("could not lock wire/state.db: {error}"))?;
    let store = keeper_daemon::state::StateStore::open(&lock).map_err(|error| error.to_string())?;
    store
        .clear_account_settings_preview_state()
        .map_err(|error| error.to_string())
}

/// Persists the desktop installation's Story S2 opt-in/opt-out decision into
/// `wire/state.db` (using the open embedded `StateStore` when it belongs to
/// `data_dir`, or a short-lived `DataLock` when invoked before `wire::start`
/// or in isolated tests) so switching between embedded and daemon modes
/// preserves the exact decision.
pub(crate) fn persist_preview_opt_in(
    data_dir: &Path,
    enabled: bool,
    machine: Option<&str>,
    subject: Option<&str>,
) -> Result<(), String> {
    if let Some(store) = state_for(data_dir) {
        return store
            .set_account_settings_preview_opt_in_for_subject(enabled, machine, subject)
            .map_err(|error| error.to_string());
    }
    let lock = DataLock::acquire(data_dir, "keeper (settings preview)")
        .map_err(|error| format!("could not lock wire/state.db: {error}"))?;
    let store = keeper_daemon::state::StateStore::open(&lock).map_err(|error| error.to_string())?;
    store
        .set_account_settings_preview_opt_in_for_subject(enabled, machine, subject)
        .map_err(|error| error.to_string())
}

/// This device's list of the drives it transcribes what arrives in
/// ([`keeper_daemon::arrivals_here`]), read only.
pub(crate) fn arrivals_here(data_dir: &Path) -> Result<keeper_daemon::arrivals_here::Kept, String> {
    if let Some(store) = state_for(data_dir) {
        return store.arrivals_here();
    }
    keeper_daemon::arrivals_here::Kept::read(|key| {
        keeper_daemon::state::read_setting_readonly(data_dir, key)
    })
}

/// Keeps `list` in `wire/state.db`, for the embedded app.
pub(crate) fn keep_arrivals_here(
    data_dir: &Path,
    list: &keeper_daemon::arrivals_here::ArrivalsHere,
) -> Result<(), String> {
    if let Some(store) = state_for(data_dir) {
        return store
            .set_arrivals_here(list)
            .map_err(|error| error.to_string());
    }
    let lock = DataLock::acquire(data_dir, "keeper (what arrives here)")
        .map_err(|error| format!("could not lock wire/state.db: {error}"))?;
    let store = keeper_daemon::state::StateStore::open(&lock).map_err(|error| error.to_string())?;
    store
        .set_arrivals_here(list)
        .map_err(|error| error.to_string())
}

/// Persists the bound `settings_devices.device_id` into `wire/state.db` on
/// desktop so embedded and daemon modes see the same cached binding.
pub(crate) fn persist_preview_bound_device(data_dir: &Path, device_id: &str) -> Result<(), String> {
    if let Some(store) = state_for(data_dir) {
        return store
            .set_account_settings_bound_device_id(device_id)
            .map_err(|error| error.to_string());
    }
    let lock = DataLock::acquire(data_dir, "keeper (settings preview)")
        .map_err(|error| format!("could not lock wire/state.db: {error}"))?;
    let store = keeper_daemon::state::StateStore::open(&lock).map_err(|error| error.to_string())?;
    store
        .set_account_settings_bound_device_id(device_id)
        .map_err(|error| error.to_string())
}

/// `keeperd`'s part, played by a test: `wire/state.db` held open under
/// `keeper.lock` until this is dropped.
#[cfg(test)]
pub(crate) struct AsTheDaemon {
    // Before the lock: fields drop in order, and the store closes under it.
    store: keeper_daemon::state::StateStore,
    _lock: DataLock,
}

#[cfg(test)]
impl AsTheDaemon {
    pub(crate) fn store(&self) -> &keeper_daemon::state::StateStore {
        &self.store
    }
}

/// Opens `wire/state.db` in `data_dir` as `keeperd` does, for a test of what
/// the embedded app reads after it. Other files' tests come here, so the scan
/// for the daemon's stores (`keeper_daemon::manifest`) keeps reading them whole.
#[cfg(test)]
pub(crate) fn as_the_daemon(data_dir: &Path, who: &str) -> AsTheDaemon {
    let lock = DataLock::acquire(data_dir, who).expect("keeper.lock is free");
    let store = keeper_daemon::state::StateStore::open(&lock).expect("wire/state.db opens");
    AsTheDaemon { store, _lock: lock }
}

/// `wire/state.db`, once its opening has settled: at once when [`STATE`] is
/// already open, else after waiting up to `wait` for [`open_state`] or
/// [`serves_nothing`] to finish. `None` when no store opened or `wait`
/// elapsed.
pub(crate) async fn state_opened(wait: Duration) -> Option<Arc<keeper_daemon::state::StateStore>> {
    if let Some(store) = state() {
        return Some(store);
    }
    let mut settled = STATE_SETTLED.subscribe();
    let _ = tokio::time::timeout(wait, settled.wait_for(|done| *done)).await;
    state()
}

/// Open `wire/state.db` under `lock` (its one-time migration first) into
/// [`STATE`]. A store that does not open is logged: the switches then read
/// off and Settings changes nothing.
pub(crate) async fn open_state(lock: Arc<DataLock>) {
    let _settles = StateSettles;
    let opened = tauri::async_runtime::spawn_blocking(move || {
        let store = keeper_daemon::state::StateStore::open(&lock)?;
        // Story E05 S2 (D-3): the embedded app holds the store too, so the
        // agents server's settings it stores in `keeper.db` reach it.
        mirror_agent_settings(&store, lock.data_dir(), None);
        // Story S2: if `wire/state.db` is CONFIRMED to have no preview opt-in
        // decision yet (`Ok(None)` — never on a read error!), mirror a legacy
        // `keeper.db` decision once using `INSERT OR IGNORE` so an existing
        // authoritative `'0'` or `'1'` in `wire/state.db` can never be overwritten.
        if matches!(store.try_account_settings_preview_opt_in_raw(), Ok(None)) {
            if let Ok(Some(raw)) = keeper_core::org_account::settings_sync::read_setting_readonly(
                lock.data_dir(),
                keeper_daemon::state::ACCOUNT_SETTINGS_PREVIEW_OPT_IN,
            ) {
                match raw.trim() {
                    "1" => {
                        let machine = match keeper_core::org_account::settings_sync::read_setting_readonly(
                            lock.data_dir(),
                            keeper_daemon::state::ACCOUNT_SETTINGS_PREVIEW_MACHINE,
                        ) {
                            Ok(val) => val,
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "settings preview: skipping startup migration because machine fingerprint could not be read"
                                );
                                return Ok::<_, keeper_daemon::state::StateError>(store);
                            }
                        };
                        let subject = match keeper_core::org_account::settings_sync::read_setting_readonly(
                            lock.data_dir(),
                            keeper_daemon::state::ACCOUNT_SETTINGS_PREVIEW_SUBJECT,
                        ) {
                            Ok(val) => val,
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "settings preview: skipping startup migration because consenting subject could not be read"
                                );
                                return Ok::<_, keeper_daemon::state::StateError>(store);
                            }
                        };
                        let _ = store.seed_account_settings_preview_opt_in_if_absent_with_subject(
                            true,
                            machine.as_deref(),
                            subject.as_deref(),
                        );
                    }
                    "0" => {
                        let _ = store.seed_account_settings_preview_opt_in_if_absent(false, None);
                    }
                    _ => {}
                }
            }
        }
        Ok::<_, keeper_daemon::state::StateError>(store)
    })
    .await;
    match opened {
        Ok(Ok(store)) => {
            let _ = STATE.set(Arc::new(store));
        }
        Ok(Err(error)) => {
            tracing::error!(%error, "wire/state.db did not open; the socket stays off");
        }
        Err(_) => tracing::error!("wire/state.db's opening did not finish; the socket stays off"),
    }
}

/// Copy the agents server's settings (`keeper_daemon::state::AGENT_KEYS`)
/// as this app's `keeper.db` stores them — rows, never a settings file's
/// value — into `store` (story E05 S2, D-3): the embedded app holds
/// `wire/state.db` under `keeper.lock`, so a change made while daemon mode is
/// off (a pairing, the server, the view mode, the name, the default agent)
/// is what `keeperd` reads at its next start.
///
/// - `only: None` (the store's opening, an account move's silenced writes):
///   each key `keeper.db` holds a row for, where it differs. A key it holds
///   no row for (`keeper.db` absent, or behind a `keeperd` that ran on
///   `state.db` alone) is never cleared: nobody changed it (the re-check).
/// - `only: Some(key)` (the settings observer heard `key` written): that key
///   alone, removed when its row is gone (an explicit clear).
///
/// Written only when it differs; a failure is a WARN line. Never in keeper's
/// window attached to `keeperd`, which holds no store.
pub(crate) fn mirror_agent_settings(
    store: &keeper_daemon::state::StateStore,
    data_dir: &Path,
    only: Option<&str>,
) {
    use keeper_daemon::state::AGENT_KEYS;
    if crate::shell_mode::is_shell() {
        return;
    }
    let keys: Vec<&str> = match only {
        Some(key) => AGENT_KEYS.iter().copied().filter(|k| *k == key).collect(),
        None => AGENT_KEYS.to_vec(),
    };
    if keys.is_empty() {
        return;
    }
    let stored = match keeper_core::registry::stored_settings(data_dir, &keys) {
        Ok(stored) => stored,
        Err(error) => {
            tracing::warn!(%error, "keeper.db's agents settings were not read for wire/state.db");
            return;
        }
    };
    let held = store.agent_settings();
    let wanted: Vec<(&str, Option<String>)> = keys
        .iter()
        .filter_map(|key| {
            let row = stored.get(*key).cloned();
            if row.is_none() && only.is_none() {
                return None;
            }
            let now = held
                .iter()
                .find(|(k, _)| k == key)
                .and_then(|(_, v)| v.clone());
            (now != row).then_some((*key, row))
        })
        .collect();
    if wanted.is_empty() {
        return;
    }
    if let Err(error) = store.set_agent_settings(&wanted) {
        tracing::warn!(%error, "the agents settings were not mirrored into wire/state.db");
    }
}

/// A setting was written to `keeper.db` (the settings observer): when it is
/// one of the agents server's, the embedded app's `wire/state.db` follows
/// for that key ([`mirror_agent_settings`]). Nothing before the store opens,
/// and nothing in keeper's window attached to `keeperd`.
pub(crate) fn agent_setting_changed(key: &str) {
    if !keeper_daemon::state::AGENT_KEYS.contains(&key) {
        return;
    }
    let (Some(store), Some(lock)) = (STATE.get(), LOCK.get()) else {
        return;
    };
    mirror_agent_settings(store, lock.data_dir(), Some(key));
}

/// Settings were written with the settings observer silenced (an account
/// move's synced records, story 121.2): the embedded app's `wire/state.db`
/// follows whatever of the agents server's keys `keeper.db` now holds
/// ([`mirror_agent_settings`] with no key: it never clears one).
pub(crate) fn agent_settings_maybe_changed() {
    let (Some(store), Some(lock)) = (STATE.get(), LOCK.get()) else {
        return;
    };
    mirror_agent_settings(store, lock.data_dir(), None);
}

/// Why the lock could not be asked for, logged once logging is up.
static UNSUPPORTED: OnceLock<String> = OnceLock::new();

/// Linux: who holds the lock this keeper was refused (a keeper the
/// single-instance plugin did not end), for Settings.
#[cfg(target_os = "linux")]
static HELD: OnceLock<String> = OnceLock::new();

/// Linux: what Settings names while the start's task is still asking for
/// the lock (up to [`LOCK_WAIT`]): this keeper is not the holder yet, so it
/// changes nothing either.
#[cfg(target_os = "linux")]
pub(crate) const LOCK_PENDING: &str =
    "lock_pending: keeper is still asking for this data directory's lock";

/// What [`prepare_data_dir`] did, logged once logging is up.
static PREPARED: OnceLock<String> = OnceLock::new();

/// First thing in `run()`, before anything creates or opens the data
/// directory (Linux, and macOS since story E02 S3, where a fresh install's
/// directory must exist before the launcher asks for its locks): create it
/// `0700` when it is missing, and take the group and other write bits off
/// one of this user's that has them (an earlier build created it under the
/// process's umask, `0775` under `0002`). The lock and the socket refuse a
/// data directory others may write (`data_dir_unsafe`), which would keep the
/// socket and the A2UI store off for good.
pub(crate) fn prepare_data_dir() {
    let Ok(data_dir) = crate::ipc::DesktopPlatform.data_dir() else {
        return;
    };
    if let Some(done) = prepare_data_dir_at(&data_dir) {
        let _ = PREPARED.set(done);
    }
}

/// [`prepare_data_dir`] on `data_dir`: what it changed, if anything.
pub(crate) fn prepare_data_dir_at(data_dir: &Path) -> Option<String> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};

    if !data_dir.exists() {
        if let Some(parent) = data_dir.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        return match std::fs::DirBuilder::new().mode(0o700).create(data_dir) {
            Ok(()) => None,
            Err(error) => Some(format!(
                "data_dir: {} could not be created 0700: {error}",
                data_dir.display()
            )),
        };
    }
    let meta = std::fs::metadata(data_dir).ok()?;
    if !meta.is_dir()
        || meta.uid() != keeper_wire_api::place::effective_uid()
        || meta.mode() & 0o022 == 0
    {
        return None;
    }
    let mode = meta.mode() & 0o7777 & !0o022;
    Some(
        match std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(mode)) {
            Ok(()) => format!(
                "data_dir: {} was writable by others; now {mode:o}",
                data_dir.display()
            ),
            Err(error) => format!(
                "data_dir: {} is writable by others and could not be tightened: {error}",
                data_dir.display()
            ),
        },
    )
}

/// Ask for `data_dir`'s lock, waiting up to `wait` while another process
/// holds it. `Some(sentence)`: another process holds it (or the directory is
/// unsafe), and the sentence names it. `None`: the lock is this process's
/// ([`LOCK`]), or it cannot be asked for here ([`UNSUPPORTED`]), so a broken
/// lock file never keeps a person out of keeper.
fn take_lock_at(data_dir: &Path, wait: Duration) -> Option<String> {
    // The launcher handed the app the lock it decided under (story E02 S3,
    // security review HIGH 2): it is this process's already.
    if LOCK.get().is_some() {
        return None;
    }
    let holder = app_holder();
    match keeper_wire_api::admit(data_dir, &holder, wait) {
        Admission::Held(lock) => {
            let _ = LOCK.set(Arc::new(lock));
            None
        }
        Admission::Unsupported(sentence) => {
            let _ = UNSUPPORTED.set(sentence);
            None
        }
        Admission::Refused(sentence) => Some(sentence),
    }
}

/// Whether this process holds the data directory's lock (`keeper.lock`).
pub(crate) fn holds_lock() -> bool {
    LOCK.get().is_some()
}

/// The app's holder line.
fn app_holder() -> String {
    format!("keeper (the app), pid {}", std::process::id())
}

/// Keep `lock`, the data directory's lock the launcher decided under, as
/// this app's for the whole run (story E02 S3, security review HIGH 2): it
/// is never dropped and asked for again, so `keeperd` cannot take it in
/// between. Its holder line names the app from now on.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn hand_lock(lock: DataLock) {
    if let Err(error) = lock.set_holder(&app_holder()) {
        tracing::debug!(%error, "the lock's holder line was not rewritten");
    }
    let _ = LOCK.set(Arc::new(lock));
}

/// Take the data directory's lock before anything opens the data or builds a
/// window (macOS, in `run()`). `Some(sentence)`: another process holds it (or
/// the directory is unsafe), so open nothing and show the sentence. A data
/// directory the platform cannot name, or a lock that cannot be asked for,
/// opens the data with the socket off.
#[cfg(target_os = "macos")]
pub(crate) fn take_lock() -> Option<String> {
    let Ok(data_dir) = crate::ipc::DesktopPlatform.data_dir() else {
        return None;
    };
    take_lock_at(&data_dir, LOCK_WAIT)
}

/// Log what the lock answered, after `debug_log::init`.
pub(crate) fn announce() {
    if let Some(done) = PREPARED.get() {
        tracing::warn!("{done}");
    }
    if let Some(sentence) = UNSUPPORTED.get() {
        tracing::warn!(code = "lock_unsupported", "{sentence}");
    }
}

/// The lock is held elsewhere (or the directory is unsafe): run a keeper
/// that opens nothing — no config window, so no webview and no IPC, no app
/// state, none of the data's plugins — says so, and offers to try again (a
/// restart asks for the lock afresh) or to quit.
#[cfg(target_os = "macos")]
pub(crate) fn run_refused(mut context: tauri::Context<tauri::Wry>, sentence: String) {
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            // Off the main thread: the dialog's answer arrives once the event
            // loop runs.
            std::thread::spawn(move || {
                let again = handle
                    .dialog()
                    .message(format!(
                        "{sentence}\n\nQuit the other keeper, then try again."
                    ))
                    .title("keeper is already open")
                    .buttons(MessageDialogButtons::OkCancelCustom(
                        "Try again".to_owned(),
                        "Quit".to_owned(),
                    ))
                    .blocking_show();
                if again {
                    handle.restart();
                } else {
                    handle.exit(0);
                }
            });
            Ok(())
        })
        .build(context);
    match app {
        Ok(app) => app.run(|_, _| {}),
        Err(error) => tracing::error!(%error, "keeper could not show why it did not open"),
    }
}

/// The agents server this device is paired with, and where its graph state
/// lives (`keeper_daemon::server_and_state`): the Graph view's, on macOS.
#[cfg(target_os = "macos")]
pub(crate) use keeper_daemon::server_and_state;

/// Settings' transient composition over `data_dir`'s domains: the one list
/// of the app's core ([`crate::shell_registry::core`]) through the shell's
/// ports, never made live.
pub(crate) fn compose_runtime(data_dir: &Path) -> Result<keeper_daemon::Composed, String> {
    let core = crate::shell_registry::core().map_err(|error| error.to_string())?;
    core.compose(data_dir, &crate::daemon_shell::ports())
}

/// The graph module alone over `Hq::sources()`, behind the in-process
/// dispatcher: what the Graph view's edits and send driver call. Composing
/// it subscribes no other module's units and opens nothing else. macOS
/// only: the Graph view answers `unsupported` elsewhere (`graph_ipc`).
#[cfg(target_os = "macos")]
pub(crate) fn compose_graph(data_dir: &Path) -> Result<LocalDispatcher, String> {
    let sources = crate::hq_ipc::service()
        .map(|hq| hq.sources())
        .unwrap_or_default();
    let (server, state) = server_and_state(data_dir);
    let (info, graph) = keeper_daemon::graph_parts(&server, state, sources);
    let graph = graph
        .editing(keeper_daemon::domain_kinds(data_dir))
        .taking_programs(keeper_daemon::takes_programs(data_dir));
    let modules: Vec<Arc<dyn Module>> = vec![Arc::new(graph)];
    Runtime::build(info, modules)
        .map(|(_, local)| local)
        .map_err(|error| error.to_string())
}

/// Why the socket cannot be switched on here, when the lock is not this
/// process's: why it could not be asked for, or (Linux) who holds it, or
/// [`LOCK_PENDING`] while the start's task is still asking.
pub(crate) fn lock_holder() -> Option<String> {
    // keeper's window attached to `keeperd` changes the switches through it.
    if LOCK.get().is_some() || crate::shell_mode::is_shell() {
        return None;
    }
    let named = UNSUPPORTED.get().cloned();
    // Linux: who holds it, or that the start's task is still asking.
    #[cfg(target_os = "linux")]
    let named = named
        .or_else(|| HELD.get().cloned())
        .or(Some(LOCK_PENDING.to_owned()));
    Some(named.unwrap_or_else(|| "another keeper".to_owned()))
}

/// The holder's task. First it binds the app's core to this device's
/// domains, switch on or off, and keeps it bound as they change
/// (`keeper_daemon::Core::follow_domains`, on a task of its own: the agents
/// server `setup` started just before is what it binds to), so the
/// webview's `core_*` commands reach the domains' modules with the socket
/// off (INV-6 gates the socket, never the person). Then it opens the data
/// directory's one A2UI store (A2UI/AD-12; with a sync target set it waits,
/// bounded, for the target's domain, E04 S1) and follows the switch for the
/// rest of the run: a switch-on serves the core's live runtime
/// (`keeper_daemon::Core::follow_switch`), a switch-off stops the socket;
/// neither swaps what the shell reaches. Every composition reaches the
/// store through its slot.
async fn serve(data_dir: PathBuf, lock: Arc<DataLock>) {
    // The app never quits the switch: the process's end stops it, and the
    // kernel releases the lock with it.
    let (quit, watching) = tokio::sync::watch::channel(false);
    let _quit = quit;
    // The session state first (KD/AD-18): the binding's policy, the switch
    // and the A2UI store's sync target read it.
    open_state(Arc::clone(&lock)).await;
    // `wire.web` on: the browser host manifests point at this install's host
    // again (a moved bundle, an updated tarball); a failure never fails the
    // start.
    if state().is_some_and(|state| state.web()) {
        if let Some(manifests) = keeper_daemon::settings::Manifests::this_install() {
            manifests.refresh();
        }
    }
    let core = match crate::shell_registry::core() {
        Ok(core) => core,
        Err(error) => {
            crate::a2ui_store::none_opens();
            tracing::error!(%error, "keeper's modules did not start; the socket stays off");
            return;
        }
    };
    bind_domains(&core, data_dir.clone(), watching.clone());
    // CO/AD-3: the companion is followed while its switch is on, for the rest
    // of the run.
    tauri::async_runtime::spawn(Arc::clone(&core).follow_companion(watching.clone()));
    // D-91: this device's figures, while its person shares them.
    tauri::async_runtime::spawn(
        Arc::clone(&core).share_figures(crate::daemon_shell::ports(), watching.clone()),
    );
    // The recording device another program serves on this computer, if a file names one.
    tauri::async_runtime::spawn(keeper_daemon::device_source::follow(
        data_dir.clone(),
        watching.clone(),
    ));
    crate::a2ui_store::open(data_dir.clone()).await;
    core.follow_switch(data_dir, lock, crate::daemon_shell::ports(), watching)
        .await;
}

/// Bind `core` to this device's domains for the rest of the run, on a task
/// of its own (`keeper_daemon::Core::follow_domains`), until `quit` says so.
fn bind_domains(
    core: &Arc<keeper_daemon::Core>,
    data_dir: PathBuf,
    quit: tokio::sync::watch::Receiver<bool>,
) {
    tauri::async_runtime::spawn(Arc::clone(core).follow_domains(
        data_dir,
        crate::daemon_shell::ports(),
        quit,
    ));
}

/// The app quits: the search index's threads end first, so that none is
/// stopped in the middle of what it writes. In daemon mode there are none.
pub(crate) fn stop_search_for_quit() {
    if let Ok(core) = crate::shell_registry::core() {
        core.stop_search();
    }
}

/// This process serves no socket and opens no A2UI store: it does not hold
/// the data directory's lock, the lock cannot be asked for here, or the data
/// directory could not be named (`data_dir` is `None`). Where the lock
/// cannot be asked for at all (a file system without locks) keeper opens
/// its data anyway, so the core still binds to its domains for the person;
/// otherwise it binds nothing. Either way a call waiting for the store or
/// the first binding answers without waiting out its bound.
pub(crate) fn serves_nothing(data_dir: Option<PathBuf>) {
    STATE_SETTLED.send_replace(true);
    crate::a2ui_store::none_opens();
    let Ok(core) = crate::shell_registry::core() else {
        return;
    };
    match data_dir {
        Some(data_dir) if UNSUPPORTED.get().is_some() => {
            // The app never quits the binding: the process's end stops it.
            let (quit, watching) = tokio::sync::watch::channel(false);
            std::mem::forget(quit);
            bind_domains(&core, data_dir, watching);
        }
        _ => core.no_binding(),
    }
}

/// Why this keeper may change none of the socket's settings or decisions:
/// on Linux, while the lock is not this process's and could be asked for —
/// refused (who holds it, or why the directory is unsafe) or still being
/// asked for ([`LOCK_PENDING`]). A keeper the single-instance plugin did not
/// end runs with its windows there, and the settings are the holder's, read
/// by its live socket. `None` once the lock is this process's, when it
/// cannot be asked for at all (nobody serves), and always on macOS, where a
/// refused keeper opens nothing.
pub(crate) fn held_elsewhere() -> Option<String> {
    #[cfg(target_os = "linux")]
    if LOCK.get().is_none() && UNSUPPORTED.get().is_none() && !crate::shell_mode::is_shell() {
        return Some(
            HELD.get()
                .cloned()
                .unwrap_or_else(|| LOCK_PENDING.to_owned()),
        );
    }
    None
}

/// Linux: take the lock (asking again for up to `wait` while another process
/// holds it), then serve as the holder; refused, keep the socket off and the
/// store closed, record the holder for Settings, and say so once.
#[cfg(target_os = "linux")]
async fn hold_then_serve(data_dir: PathBuf, wait: Duration) {
    let dir = data_dir.clone();
    let asked = tauri::async_runtime::spawn_blocking(move || {
        let refused = take_lock_at(&dir, wait);
        // The holder of `keeper.lock` holds `shell.lock` too (security
        // re-check of HIGH 2): already when the launcher handed the lock on;
        // now when this task took it (or found it unsupported). A window of
        // keeperd's still holding it after the wait: exit 3, as `hosting`.
        if refused.is_none() {
            if let Err(sentence) = crate::shell_mode::hold_shell_lock(&dir) {
                tracing::error!("{sentence}");
                std::process::exit(3);
            }
        }
        refused
    })
    .await;
    announce();
    match asked {
        Ok(None) => {}
        Ok(Some(sentence)) => {
            tracing::warn!(
                %sentence,
                "this keeper did not get the data directory's lock; its socket stays off and agent surfaces closed"
            );
            let _ = HELD.set(holder_named(&data_dir, &sentence));
        }
        Err(_) => {
            const NOT_ASKED: &str = "the data directory's lock was not asked for";
            tracing::error!("{NOT_ASKED}; the socket stays off and agent surfaces closed");
            let _ = HELD.set(NOT_ASKED.to_owned());
        }
    }
    match LOCK.get().cloned() {
        Some(lock) => serve(data_dir, lock).await,
        None => serves_nothing(Some(data_dir)),
    }
}

/// Linux: who holds the lock, as Settings names it — what the holder wrote
/// into the lock file (`keeper (the app), pid 4242`) when the refusal is a
/// held lock and the file says, else the refusal's own sentence.
#[cfg(target_os = "linux")]
fn holder_named(data_dir: &Path, sentence: &str) -> String {
    if sentence.starts_with("data_dir_locked") {
        if let Ok(written) =
            std::fs::read_to_string(data_dir.join(keeper_wire_api::lock::LOCK_FILE))
        {
            let written = written.lines().next().unwrap_or("").trim();
            if !written.is_empty() {
                return written.to_owned();
            }
        }
    }
    sentence.to_owned()
}

/// Follow the switch for the rest of the run, on the app's async runtime.
/// macOS: when the lock `run()` asked for is not this process's, the socket
/// stays off and no store opens. Linux: the task asks for the lock first
/// (`hold_then_serve`), for up to ten seconds.
pub(crate) fn start(data_dir: PathBuf) {
    #[cfg(target_os = "macos")]
    {
        let Some(lock) = LOCK.get().cloned() else {
            serves_nothing(Some(data_dir));
            return;
        };
        tauri::async_runtime::spawn(serve(data_dir, lock));
    }
    #[cfg(target_os = "linux")]
    tauri::async_runtime::spawn(hold_then_serve(data_dir, LOCK_WAIT));
}

#[cfg(test)]
mod tests {
    /// Story E05 S2 (D-3): the embedded app's `wire/state.db` holds the
    /// agents server's settings as its `keeper.db` stores them once the
    /// store opens, and follows a later change through the settings observer.
    /// Uses the process's statics (nextest runs it in a process of its own).
    #[test]
    fn the_embedded_store_mirrors_the_agents_settings() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::Arc;

        let dir = tempfile::tempdir().expect("dir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
        let server = keeper_ports::server::ServerUrl::parse("https://hq.example")
            .expect("parses")
            .expect("an address");
        keeper_core::registry::set_agents_server_url(dir.path(), Some(&server)).expect("stored");
        keeper_core::registry::set_device_name(dir.path(), "desk").expect("stored");
        let lock = Arc::new(
            keeper_wire_api::DataLock::acquire(dir.path(), "wire test").expect("the lock"),
        );
        let store = keeper_daemon::state::StateStore::open(&lock).expect("opens");
        super::mirror_agent_settings(&store, dir.path(), None);
        let value = |store: &keeper_daemon::state::StateStore, key: &str| {
            store
                .agent_settings()
                .into_iter()
                .find(|(k, _)| *k == key)
                .and_then(|(_, v)| v)
        };
        assert_eq!(
            value(&store, "agents.server_url").as_deref(),
            Some(server.as_str())
        );
        assert_eq!(value(&store, "device.name").as_deref(), Some("desk"));
        assert_eq!(value(&store, "agents.view_mode"), None);

        let _ = super::STATE.set(Arc::new(store));
        let _ = super::LOCK.set(lock);
        crate::account_ipc::watch_settings(None);
        keeper_core::registry::set_agents_view_mode(
            dir.path(),
            keeper_hq_client::live::AgentViewModeVm::Thinking,
        )
        .expect("stored");
        keeper_core::registry::clear_device_name(dir.path()).expect("cleared");
        let store = super::STATE.get().expect("the store");
        assert_eq!(
            value(store, "agents.view_mode").as_deref(),
            Some("thinking")
        );
        assert_eq!(
            value(store, "device.name"),
            None,
            "a removed row is removed"
        );
    }

    /// The re-check of story E05 S2: the embedded app's opening never clears
    /// a key `keeper.db` holds no row for (absent, or behind a `keeperd` that
    /// ran on `wire/state.db` alone), and a change mirrors its own key alone:
    /// keeperd's other values stand.
    #[test]
    fn the_embedded_open_never_clears_and_a_change_mirrors_its_key_alone() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("dir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
        let lock = keeper_wire_api::DataLock::acquire(dir.path(), "wire test").expect("the lock");
        let store = keeper_daemon::state::StateStore::open(&lock).expect("opens");
        store
            .set_agent_settings(&[
                ("agents.server_url", Some("https://kept.example".to_owned())),
                ("agents.default", Some("nixie".to_owned())),
            ])
            .expect("keeperd's values");
        let value = |key: &str| {
            store
                .agent_settings()
                .into_iter()
                .find(|(k, _)| *k == key)
                .and_then(|(_, v)| v)
        };

        // No keeper.db at all: nothing changes.
        super::mirror_agent_settings(&store, dir.path(), None);
        assert_eq!(
            value("agents.server_url").as_deref(),
            Some("https://kept.example")
        );
        assert_eq!(value("agents.default").as_deref(), Some("nixie"));

        // A keeper.db holding one key only: that key is mirrored, nothing cleared.
        keeper_core::registry::set_agents_view_mode(
            dir.path(),
            keeper_hq_client::live::AgentViewModeVm::Thinking,
        )
        .expect("stored");
        super::mirror_agent_settings(&store, dir.path(), None);
        assert_eq!(value("agents.view_mode").as_deref(), Some("thinking"));
        assert_eq!(
            value("agents.server_url").as_deref(),
            Some("https://kept.example")
        );
        assert_eq!(value("agents.default").as_deref(), Some("nixie"));

        // A change mirrors its own key, and its row removed is an explicit clear.
        keeper_core::registry::set_device_name(dir.path(), "desk").expect("stored");
        super::mirror_agent_settings(&store, dir.path(), Some("device.name"));
        assert_eq!(value("device.name").as_deref(), Some("desk"));
        keeper_core::registry::clear_device_name(dir.path()).expect("cleared");
        super::mirror_agent_settings(&store, dir.path(), Some("device.name"));
        assert_eq!(value("device.name"), None);
        assert_eq!(
            value("agents.server_url").as_deref(),
            Some("https://kept.example")
        );
        assert_eq!(value("agents.default").as_deref(), Some("nixie"));
    }

    /// E02.2: the shell's own wire task on Linux, end to end. Each test leans on
    /// the process's statics (the lock, the store), so each runs in its own
    /// process, as nextest runs them.
    #[cfg(target_os = "linux")]
    mod linux_tests {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::os::unix::fs::PermissionsExt as _;
        use std::path::{Path, PathBuf};
        use std::process::{Child, ChildStdin, Command, Stdio};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use serde_json::{json, Value};

        use super::super::{hold_then_serve, lock_holder, start};
        use crate::wire_ipc::{
            linked::{set_in, set_in_with, settings_in},
            WireSettingsChange,
        };

        const SURFACES_REFUSED: &str =
            "REFUSED: this device does not let programs draw surfaces in keeper";

        /// Poll `done` every 50 ms for up to `within`.
        fn until(within: Duration, mut done: impl FnMut() -> bool) -> bool {
            let deadline = Instant::now() + within;
            while Instant::now() < deadline {
                if done() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            done()
        }

        fn mode(path: &Path) -> u32 {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        }

        /// E02-REQ-29: a second keeper (one the single-instance plugin did not
        /// end) is refused the lock at once, names its holder, keeps its socket
        /// off and its store closed, and its commands do not wait out their
        /// bound; Settings names the holder and changes none of its switches.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_second_keeper_keeps_its_socket_off_and_its_store_closed() {
            const FIRST: &str = "keeper (the app), pid 4242";
            let t = tempfile::tempdir().expect("dir");
            let data = t.path().join("dev.tgorka.keeper");
            let keeper_wire_api::Admission::Held(_first) =
                keeper_wire_api::admit(&data, FIRST, Duration::ZERO)
            else {
                panic!("the first keeper takes the lock");
            };
            hold_then_serve(data.clone(), Duration::ZERO).await;
            assert_eq!(lock_holder().as_deref(), Some(FIRST));
            let asked = Instant::now();
            assert!(crate::a2ui_store::opened(Duration::from_secs(5))
                .await
                .is_none());
            assert!(
                asked.elapsed() < Duration::from_secs(1),
                "answered at once: {:?}",
                asked.elapsed()
            );
            assert!(crate::a2ui_store::get().is_none());
            // It is the first keeper's: nothing failed, and no window says so.
            assert!(!crate::a2ui_store::slot()
                .failed
                .load(std::sync::atomic::Ordering::Acquire));
            assert!(
                !data.join("a2ui").exists(),
                "no store, no lock file of its own"
            );
            assert!(!data.join("wire").join("wire.sock").exists());

            let settings = crate::wire_ipc::linked::settings_in(&data)
                .await
                .expect("the section reads");
            assert_eq!(settings.lock_holder.as_deref(), Some(FIRST));
            for change in [
                WireSettingsChange {
                    enabled: Some(true),
                    ..WireSettingsChange::default()
                },
                WireSettingsChange {
                    surfaces: Some(true),
                    ..WireSettingsChange::default()
                },
            ] {
                let refused = set_in(&data, change)
                    .await
                    .expect_err("the holder's switches");
                assert!(refused.message.contains(FIRST), "{}", refused.message);
            }
            for key in ["wire.enabled", "wire.surfaces"] {
                assert_eq!(
                    keeper_core::registry::get_setting(&data, key).expect("read"),
                    None,
                    "{key}"
                );
            }
        }

        /// Neon review 1: while the start's task is still asking for the lock
        /// (up to ten seconds), this keeper is not the holder either: Settings
        /// says so, and no switch, reach list, write mode, vault or proposal
        /// decision is written through it.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_keeper_still_asking_for_the_lock_changes_and_decides_nothing() {
            let t = tempfile::tempdir().expect("dir");
            let data = t.path().join("dev.tgorka.keeper");
            std::fs::create_dir(&data).expect("data dir");
            assert_eq!(
                super::super::held_elsewhere().as_deref(),
                Some(super::super::LOCK_PENDING)
            );
            assert_eq!(lock_holder().as_deref(), Some(super::super::LOCK_PENDING));
            for change in [
                WireSettingsChange {
                    enabled: Some(false),
                    ..WireSettingsChange::default()
                },
                WireSettingsChange {
                    surfaces: Some(true),
                    ..WireSettingsChange::default()
                },
                WireSettingsChange {
                    writes: Some("apply".to_owned()),
                    ..WireSettingsChange::default()
                },
                WireSettingsChange {
                    vaults: Some(Vec::new()),
                    ..WireSettingsChange::default()
                },
            ] {
                let refused = set_in(&data, change).await.expect_err("not the holder yet");
                assert!(
                    refused.message.contains(super::super::LOCK_PENDING),
                    "{}",
                    refused.message
                );
            }
            for key in [
                "wire.enabled",
                "wire.surfaces",
                "wire.writes",
                "wire.vaults",
            ] {
                assert_eq!(
                    keeper_core::registry::get_setting(&data, key).expect("read"),
                    None,
                    "{key}"
                );
            }
            let decided = crate::wire_ipc::linked::decide(
                "01J00000000000000000000000".to_owned(),
                "1".to_owned(),
                "approve".to_owned(),
            )
            .await
            .expect_err("not the holder yet");
            assert!(
                decided.message.contains(super::super::LOCK_PENDING),
                "{}",
                decided.message
            );
        }

        /// Neon review 2: a data directory an earlier build created under a
        /// `0002` umask (`0775`) is refused by the lock as unsafe for good;
        /// `prepare_data_dir` (first in `run()`) takes the group and other write
        /// bits off, and creates a missing one `0700`, so the lock is admitted.
        #[test]
        fn the_data_dir_is_made_private_before_the_lock_is_asked_for() {
            let t = tempfile::tempdir().expect("dir");
            let loose = t.path().join("loose");
            std::fs::create_dir(&loose).expect("dir");
            std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o775)).expect("0775");
            assert!(matches!(
                keeper_wire_api::admit(&loose, "probe", Duration::ZERO),
                keeper_wire_api::Admission::Refused(ref s) if s.starts_with("data_dir_unsafe")
            ));
            let said = super::super::prepare_data_dir_at(&loose).expect("it says what it changed");
            assert!(said.contains("now 755"), "{said}");
            assert_eq!(mode(&loose), 0o755);
            assert!(matches!(
                keeper_wire_api::admit(&loose, "probe", Duration::ZERO),
                keeper_wire_api::Admission::Held(_)
            ));

            let missing = t.path().join("share").join("dev.tgorka.keeper");
            assert!(super::super::prepare_data_dir_at(&missing).is_none());
            assert_eq!(mode(&missing), 0o700);
            assert!(
                super::super::prepare_data_dir_at(&missing).is_none(),
                "already private"
            );
        }

        /// The keeper-cli binary the test drives: `KEEPER_CLI_BIN`, else the one
        /// built in the profile directory this test binary lies under
        /// (`target/<profile>/keeper-cli`, whether the test binary is in
        /// `deps/` or in a build directory below the profile).
        fn keeper_cli() -> PathBuf {
            if let Some(bin) = std::env::var_os("KEEPER_CLI_BIN") {
                return PathBuf::from(bin);
            }
            let exe = std::env::current_exe().expect("the test binary");
            exe.ancestors()
                .skip(1)
                .map(|dir| dir.join("keeper-cli"))
                .find(|bin| bin.is_file())
                .unwrap_or_else(|| {
                    panic!(
                        "no keeper-cli above {}; build keeper-cli first: cargo build -p keeper-cli",
                        exe.display()
                    )
                })
        }

        /// `keeper-cli mcp` on stdio, newline-delimited JSON-RPC.
        struct Mcp {
            child: Child,
            stdin: ChildStdin,
            lines: mpsc::Receiver<String>,
            next: u64,
        }

        impl Mcp {
            fn spawn(home: &Path) -> Self {
                let mut child = Command::new(keeper_cli())
                    .arg("mcp")
                    .env_clear()
                    .env("HOME", home)
                    .env("XDG_DATA_HOME", home)
                    .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                    // Not on the door's list: the door clears its environment by
                    // running itself again, and `HOME`/`XDG_DATA_HOME` must survive
                    // that re-exec for it to find the socket (Neon review 3).
                    .env("KEEPER_E2E_NOT_KEPT", "a value the door must drop")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("keeper-cli mcp starts");
                let stdin = child.stdin.take().expect("stdin");
                let stdout = child.stdout.take().expect("stdout");
                let (tx, lines) = mpsc::channel();
                std::thread::spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { return };
                        if tx.send(line).is_err() {
                            return;
                        }
                    }
                });
                Self {
                    child,
                    stdin,
                    lines,
                    next: 1,
                }
            }

            fn send(&mut self, message: &Value) {
                writeln!(self.stdin, "{message}").expect("write");
                self.stdin.flush().expect("flush");
            }

            /// A request and its answer, read by id within ten seconds.
            fn request(&mut self, method: &str, params: Value) -> Value {
                let id = self.next;
                self.next += 1;
                self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    let line = self
                        .lines
                        .recv_timeout(left)
                        .unwrap_or_else(|_| panic!("no answer to {method} in 10 s"));
                    let Ok(message) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if message["id"] == json!(id) {
                        assert!(message.get("error").is_none(), "{method}: {message}");
                        return message["result"].clone();
                    }
                }
            }

            fn call(&mut self, operation: &str, arguments: Value) -> Value {
                self.request(
                    "tools/call",
                    json!({"name": "call_operation",
                       "arguments": {"operation": operation, "arguments": arguments,
                                     "detail": "full"}}),
                )
            }
        }

        impl Drop for Mcp {
            fn drop(&mut self) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }

        fn text(result: &Value) -> String {
            result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        }

        fn failed(result: &Value) -> bool {
            result["isError"] == json!(true)
        }

        /// The first accepted C3 vector's upsert (`syncular/a2ui.vectors.json`),
        /// under `surface_id`.
        fn upsert(surface_id: &str) -> Value {
            let vectors: Value =
                serde_json::from_str(include_str!("../../../../syncular/a2ui.vectors.json"))
                    .expect("the vectors file");
            let mut input = vectors["groups"]["C3"]["accept"][0]["steps"][0]["input"].clone();
            input["surface_id"] = Value::from(surface_id);
            input
        }

        /// E02-REQ-28, E02-REQ-30, E02-REQ-31, E02-REQ-32, E02-REQ-36,
        /// E02-REQ-37: the shell's own task takes the lock and opens the one
        /// store under it (no store lock file of its own); the Settings setter
        /// switches the socket and surfaces on; a spawned `keeper-cli mcp`, with
        /// the app's data directory from `HOME`/`XDG_DATA_HOME`, draws, patches
        /// and reads a surface through `<data dir>/wire/wire.sock`; and once the
        /// switch goes off the next patch is refused.
        #[test]
        fn keeper_cli_mcp_draws_through_the_shells_own_socket() {
            let t = tempfile::tempdir().expect("dir");
            std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o700))
                .expect("private");
            let data = t.path().join("dev.tgorka.keeper");
            start(data.clone());
            assert!(
                until(Duration::from_secs(15), || lock_holder().is_none()),
                "the task takes the lock: {:?}",
                lock_holder()
            );
            assert!(data.join(keeper_wire_api::lock::LOCK_FILE).exists());
            assert!(
                until(Duration::from_secs(15), || crate::a2ui_store::get()
                    .is_some()),
                "the store opens under the lock"
            );
            assert!(!data.join("a2ui").join("a2ui.db.lock").exists());
            // Off until switched on (MA/AD-4): a second of switch polls serves
            // nothing (Neon review 3).
            let socket = data.join("wire").join("wire.sock");
            std::thread::sleep(Duration::from_secs(1));
            assert!(!socket.exists(), "the socket is off by default");

            let settings = tauri::async_runtime::block_on(set_in(
                &data,
                WireSettingsChange {
                    enabled: Some(true),
                    surfaces: Some(true),
                    ..WireSettingsChange::default()
                },
            ))
            .expect("the Settings setter");
            assert_eq!(settings.host, "embedded");
            assert!(!settings.panels_local);
            assert!(
                data.join("wire").join("state.db").is_file(),
                "the switches live in wire/state.db"
            );
            assert_eq!(
                keeper_core::registry::get_setting(&data, "wire.enabled").expect("read"),
                None,
                "never in keeper.db"
            );
            assert!(settings.enabled && settings.surfaces);
            assert!(!settings.companion, "off until the person turns it on");
            assert_eq!(settings.lock_holder, None);
            assert!(
                until(Duration::from_secs(15), || socket.exists()),
                "the socket serves"
            );
            assert_eq!(mode(&data.join("wire")), 0o700);
            assert_eq!(mode(&socket), 0o600);

            let mut mcp = Mcp::spawn(t.path());
            mcp.request(
                "initialize",
                json!({"protocolVersion": "2025-11-25", "capabilities": {},
                   "clientInfo": {"name": "keeper-linux-test", "version": "0"}}),
            );
            mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

            // E01-REQ-02 (KD/AD-1): one live runtime. The socket's `app.modules`
            // is the shell's `local()` answer, the switch-on's list with the
            // domains' modules (`graph` among them).
            let over_socket = mcp.call("app.modules", json!({}));
            assert!(!failed(&over_socket), "{}", text(&over_socket));
            let local = crate::shell_registry::local().expect("the core started");
            let in_shell = tauri::async_runtime::block_on(local.call("app.modules", json!({})))
                .expect("app.modules in the shell");
            assert_eq!(over_socket["structuredContent"]["result"], in_shell);
            assert!(
                in_shell["modules"]
                    .as_array()
                    .is_some_and(|modules| modules.iter().any(|m| m["id"] == "graph")),
                "{in_shell}"
            );

            let created = mcp.call("a2ui.surface_upsert", upsert("linux_1"));
            assert!(!failed(&created), "{}", text(&created));
            let token = created["structuredContent"]["result"]["owner_token"]
                .as_str()
                .unwrap_or_else(|| panic!("an owner token: {created}"))
                .to_owned();
            let patch = json!({"surface_id": "linux_1", "owner_token": token,
                           "patches": [{"path": "/state/title", "value": "nixarchy"}]});
            // A token that is not the owner's reaches nothing (A2UI/AD-9), through
            // the shell's own composition (Neon review 3).
            let stranger = mcp.call(
                "a2ui.state_patch",
                json!({"surface_id": "linux_1", "owner_token": "0".repeat(64),
                   "patches": [{"path": "/state/title", "value": "taken"}]}),
            );
            assert!(failed(&stranger), "{stranger}");
            assert!(
                text(&stranger).starts_with("NOT_FOUND"),
                "{}",
                text(&stranger)
            );
            let patched = mcp.call("a2ui.state_patch", patch.clone());
            assert!(!failed(&patched), "{}", text(&patched));
            let read = mcp.call(
                "a2ui.state_get",
                json!({"surface_id": "linux_1", "owner_token": token, "path": "/state/title"}),
            );
            assert!(!failed(&read), "{}", text(&read));
            assert_eq!(
                read["structuredContent"]["result"]["value"], "nixarchy",
                "{read}"
            );

            tauri::async_runtime::block_on(set_in(
                &data,
                WireSettingsChange {
                    surfaces: Some(false),
                    ..WireSettingsChange::default()
                },
            ))
            .expect("the Settings setter");
            let refused = mcp.call("a2ui.state_patch", patch);
            assert!(failed(&refused), "{refused}");
            assert_eq!(text(&refused), SURFACES_REFUSED);

            // E04-REQ-16: the browser extension's switch writes its host
            // manifests beside the install, removes them when it goes off,
            // and names a missing host after the switch is written.
            let place = t.path().join("install");
            let host_exe = place.join("bin").join("keeper-web-host");
            std::fs::create_dir_all(place.join("bin")).expect("bin");
            std::fs::write(&host_exe, b"").expect("the host");
            let manifests = keeper_daemon::settings::Manifests {
                host_exe: host_exe.clone(),
                config_dir: place.join("config"),
                nix: false,
            };
            let paths = keeper_wire_api::browser::user_manifest_paths(&manifests.config_dir);
            let web = |on: bool| WireSettingsChange {
                web: Some(on),
                ..WireSettingsChange::default()
            };
            let on =
                tauri::async_runtime::block_on(set_in_with(&data, web(true), Some(&manifests)))
                    .expect("switched on");
            assert!(on.web);
            assert!(paths.iter().all(|path| path.exists()), "{paths:?}");
            let off =
                tauri::async_runtime::block_on(set_in_with(&data, web(false), Some(&manifests)))
                    .expect("switched off");
            assert!(!off.web);
            assert!(paths.iter().all(|path| !path.exists()), "{paths:?}");
            std::fs::remove_file(&host_exe).expect("the host gone");
            let missing =
                tauri::async_runtime::block_on(set_in_with(&data, web(true), Some(&manifests)))
                    .expect_err("no host to name");
            assert!(
                missing.message.contains("keeper-web-host"),
                "{}",
                missing.message
            );
            assert!(
                tauri::async_runtime::block_on(settings_in(&data))
                    .expect("the section reads")
                    .web,
                "the switch is where the person put it"
            );
        }
    }
}
