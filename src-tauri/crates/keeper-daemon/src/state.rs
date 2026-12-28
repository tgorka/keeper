//! The daemon's session-state store (KD/AD-18, story E02 S2;
//! E02-REQ-28, E02-REQ-29): `<data dir>/wire/state.db`, SQLite, mode 0600,
//! a `daemon` store of the ownership manifest. It holds the socket's
//! switches (`wire.*`), `daemon.mode` and the A2UI sync keys, and is read at
//! every call (MA/AD-5 step 1).
//!
//! The first time a host holding `keeper.lock` opens it without its
//! migration marker, it copies those keys once from `keeper.db`'s
//! `settings` table — read-only, only when `keeper.db` exists, and never
//! through `keeper-core`, whose reader creates and migrates `keeper.db`
//! (Decision (d)) — then never reads `keeper.db` again. Both hosts of the
//! core use it (story E02 S3): `keeperd`, and the embedded app once it holds
//! `keeper.lock`, so both modes read the same switches.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keeper_daemon_api::DaemonMode;
use keeper_runtime::{parse_policy, parse_vaults};
use keeper_runtime_api::{Listener, WirePolicy};
use keeper_wire_api::DataLock;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _};

use crate::store;

/// The store's path under the data directory.
pub const STATE_DB: &str = "wire/state.db";
/// The databases a computer's keeper cannot do without: on a device whose data
/// is protected a missing one is damage, and a key is proven on them (D-118).
pub const CORE: &[&str] = &[KEEPER_DB, STATE_DB];
/// The keys copied once from `keeper.db` (KD/AD-18).
pub const KEYS: [&str; 9] = [
    "wire.enabled",
    "wire.domains",
    "wire.writes",
    "wire.vaults",
    "wire.surfaces",
    "wire.web",
    "daemon.mode",
    "a2ui.sync_target",
    "a2ui.sync_actions",
];
/// The agents server's address (KD/AD-18): since story E05 S2 (D-3) one of
/// [`AGENT_KEYS`], which `keeperd` keeps here and feeds to keeper-core.
/// The window still reports its own `keeper.db` copy on attach and on
/// change; `keeperd` changes nothing for it (the security review: this
/// store is the one that counts in daemon mode).
pub const SERVER_URL: &str = "agents.server_url";
/// The keys keeper-core's agents server reads that `keeperd` keeps here
/// (story E05 S2, D-3): copied once, read-only, from `keeper.db` under their
/// own marker ([`MIGRATED_AGENTS`]), then read and written here only, and
/// fed to keeper-core live through its account-layer override slot
/// (`crate::daemon_hq::apply_agent_layers`). `keeperd` never writes them to
/// `keeper.db`; keeper's window keeps its own copy there and sends it on
/// attach.
pub const AGENT_KEYS: [&str; 5] = [
    SERVER_URL,
    "agents.default",
    "agents.view_mode",
    "device.name",
    "ui.default_agent_chooser_dismissed",
];
/// The group domains the socket reads (D-52): kept here beside
/// `wire.domains`, set by the same `wire.settings_set`, and never copied from
/// `keeper.db`, which never held it.
pub const GROUP_DOMAINS: &str = "wire.group_domains";
/// The companion's device switch (CO/AD-2, story companion E01 S1): kept
/// here, like `wire.enabled`, set by the same `wire.settings_set`, and never
/// copied from `keeper.db` (no file and no home document sets it, so
/// `keeper.db` holds none to copy). What the person chose to keep and what was
/// written stand beside it, in tables of their own (`crate::companion`).
pub const COMPANION_ENABLED: &str = keeper_companion_api::ENABLED_KEY;
/// Whether this device shares what it uses with the person's others (D-91): kept
/// here as `companion.enabled` is, set by the same `wire.settings_set`.
pub const SHARE_FIGURES: &str = "device.share_figures";
/// Explicit per-device opt-in for Story S2 (`settings_owner` pull and
/// `settings_devices` binding without applying `settings_values`). Stored in
/// `wire/state.db` and toggled only via window-only `window.call` (never on
/// `wire.sock`).
pub const ACCOUNT_SETTINGS_PREVIEW_OPT_IN: &str = "account.settings_preview_opt_in";
/// Non-secret SHA-256 machine fingerprint handed in by the window when opting
/// in to Story S2 binding so reinstall adoption matches `settings_devices.machine`.
pub const ACCOUNT_SETTINGS_PREVIEW_MACHINE: &str = "account.settings_preview_machine";
/// The bound `settings_devices.device_id` recorded by Story S2's opt-in bind
/// (never mutated by read-only previews).
pub const ACCOUNT_SETTINGS_BOUND_DEVICE_ID: &str = "account.settings_bound_device_id";
/// Non-secret SHA-256 hash of `(iss, sub)` for the OIDC principal that granted
/// Story S2 opt-in consent. Verified on startup/reopen so even a crash mid-sign-in
/// or failed cleanup can never carry one person's consent, binding, or
/// subject-derived fingerprint over to another person.
pub const ACCOUNT_SETTINGS_PREVIEW_SUBJECT: &str = "account.settings_preview_subject";

/// Process-local monotonic consent generation bumped on every Story S2 opt-in,
/// opt-out, or forget commit in `wire/state.db`. Checked by `keeper-replica`'s
/// `UnitExclusionPolicy` and `GatedTransport` to abort any in-flight or racing
/// replica open/pull round that began under an obsolete consent decision.
static PREVIEW_CONSENT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Current Story S2 consent generation in this process.
#[must_use]
pub fn preview_consent_generation() -> u64 {
    PREVIEW_CONSENT_GEN.load(std::sync::atomic::Ordering::SeqCst)
}

/// Bump the Story S2 consent generation so any in-flight replica open or pull
/// round re-reconciles against the new persisted consent state.
pub fn bump_preview_consent_generation() -> u64 {
    PREVIEW_CONSENT_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// Non-secret 64-hex SHA-256 hash identifying an OIDC principal `(iss, sub)`.
#[must_use]
pub fn preview_subject_hash(iss: &str, sub: &str) -> String {
    keeper_core::org_account::session::preview_subject_hash(iss, sub)
}
/// `meta`'s key that says the migration ran.
pub const MIGRATED: &str = "migrated";
/// `meta`'s key that says [`AGENT_KEYS`] were copied (story E05 S2).
pub const MIGRATED_AGENTS: &str = "migrated_agents";
/// The app's settings store, read once by the migration.
pub(crate) const KEEPER_DB: &str = "keeper.db";
/// How long a read of `keeper.db` waits on the app's write lock
/// (keeper-core's `registry::BUSY_TIMEOUT`).
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Why the store did not open, or a read or write failed.
#[derive(Debug)]
pub enum StateError {
    Place(keeper_wire_api::PlaceError),
    Io {
        path: PathBuf,
        error: std::io::Error,
    },
    Sqlite {
        path: PathBuf,
        error: rusqlite::Error,
    },
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Place(error) => error.fmt(f),
            Self::Io { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Sqlite { path, error } => write!(f, "{}: {error}", path.display()),
        }
    }
}

impl std::error::Error for StateError {}

/// `wire/state.db`, open.
pub struct StateStore {
    path: PathBuf,
    conn: Mutex<Connection>,
    /// Bumped after every write this store makes: what `keeperd`'s switch
    /// follower wakes on instead of polling the file.
    changes: tokio::sync::watch::Sender<u64>,
    /// Lock-free monotonic switch generation (starts at 1 so `StateSlot`
    /// transitioning from `None` -> `Some` always advances from 0) bumped
    /// synchronously on every settings write (Story 3.4).
    switch_gen: AtomicU64,
}

/// The wire's switch.
const ENABLED: &str = "wire.enabled";
/// How often [`ENABLED`] was written as off, in `meta`: counted in the
/// transaction that writes it, so whoever holds the file open sees both.
const OFFS: &str = "wire_offs";

/// One more switch-off, in `writes`, the transaction that writes it.
fn count_off(writes: &Connection) -> rusqlite::Result<()> {
    writes
        .execute(
            "INSERT INTO meta(key, value) VALUES (?1, '1') \
             ON CONFLICT(key) DO UPDATE SET value = CAST(value AS INTEGER) + 1",
            [OFFS],
        )
        .map(drop)
}

/// Whether `value` of [`ENABLED`] switches the wire on.
fn enables(value: &str) -> bool {
    value.trim() == "1"
}

/// Asks SQLite, where nothing is at `path`, whether a database may be made
/// there: while keeper's data is locked, or where this one is missed, the
/// opening is refused, and no empty file is to be left behind (D-118).
fn may_be_made(path: &Path) -> rusqlite::Result<()> {
    if path.symlink_metadata().is_ok() {
        return Ok(());
    }
    match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Err(error)
            if error.sqlite_error_code()
                == Some(rusqlite::ErrorCode::AuthorizationForStatementDenied) =>
        {
            Err(error)
        }
        _ => Ok(()),
    }
}

/// Makes a new file at `path` with mode 0600, never through a link. Returns
/// `Ok(true)` if created, or `Ok(false)` if `path` already existed (leaving
/// its metadata untouched until SQLite authorizes opening it).
fn create_private(path: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mut options = std::fs::OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    match options.open(path) {
        Ok(file) => {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

/// Opens the parent directory of `path` with `O_DIRECTORY | O_NOFOLLOW` and
/// returns `(dir_fd, file_name)`.
fn open_parent(path: &Path) -> std::io::Result<(rustix::fd::OwnedFd, &std::ffi::OsStr)> {
    use rustix::fs::{open, Mode, OFlags};
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "state store has no parent",
        )
    })?;
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "state store has no name")
    })?;
    let dir_fd = open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(std::io::Error::from)?;
    Ok((dir_fd, name))
}

/// Stats `name` inside `dir_fd` without following symlinks, refusing anything
/// other than a regular file.
fn regular_stat(
    dir_fd: &rustix::fd::OwnedFd,
    name: &std::ffi::OsStr,
) -> std::io::Result<rustix::fs::Stat> {
    use rustix::fs::{statat, AtFlags, FileType};
    let st = statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW).map_err(std::io::Error::from)?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "state store is not a regular file",
        ));
    }
    Ok(st)
}

/// Narrows an existing file at `path` to 0600 without opening a regular file
/// descriptor on the database file itself (on POSIX, closing any regular fd
/// referring to an already-open SQLite DB drops all process-owned `fcntl`
/// locks on that inode) and without ever following symbolic links.
///
/// - On Linux, `fchmodat` does not support `AT_SYMLINK_NOFOLLOW`, so we pin
///   the directory entry with `openat(dir_fd, name, O_PATH | O_NOFOLLOW | O_CLOEXEC)`
///   (closing an `O_PATH` fd does not release POSIX `fcntl` locks on Linux),
///   verify `fstat(&path_fd)` is a regular file matching the expected `(st_dev, st_ino)`,
///   skip if already private (`st_mode & 0o077 == 0`), and chmod the pinned inode
///   directly via `/proc/self/fd/<fd>` with no symlink-following fallback.
/// - On macOS (and other non-Linux Unix), we verify `statat(..., SYMLINK_NOFOLLOW)`
///   and `(st_dev, st_ino)` under the parent `dir_fd`, skip if already private
///   (`st_mode & 0o077 == 0`), and call `chmodat(..., AtFlags::SYMLINK_NOFOLLOW)`,
///   which XNU supports natively without opening an extra fd.
#[cfg(target_os = "linux")]
fn narrow_private(path: &Path, expected: Option<&rustix::fs::Stat>) -> std::io::Result<()> {
    use std::os::fd::AsRawFd as _;

    use rustix::fs::{chmod, fstat, openat, FileType, Mode, OFlags};

    let (dir_fd, name) = open_parent(path)?;
    let path_fd = openat(
        &dir_fd,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(std::io::Error::from)?;
    let st = fstat(&path_fd).map_err(std::io::Error::from)?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "state store is not a regular file",
        ));
    }
    if let Some(before) = expected {
        if (st.st_dev, st.st_ino) != (before.st_dev, before.st_ino) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "state store changed identity while opening",
            ));
        }
    }
    if (st.st_mode & 0o077) == 0 {
        return Ok(());
    }
    let proc_path = format!("/proc/self/fd/{}", path_fd.as_raw_fd());
    chmod(proc_path, Mode::from_raw_mode(0o600)).map_err(std::io::Error::from)
}

#[cfg(not(target_os = "linux"))]
fn narrow_private(path: &Path, expected: Option<&rustix::fs::Stat>) -> std::io::Result<()> {
    use rustix::fs::{chmodat, AtFlags, Mode};

    let (dir_fd, name) = open_parent(path)?;
    let st = regular_stat(&dir_fd, name)?;
    if let Some(before) = expected {
        if (st.st_dev, st.st_ino) != (before.st_dev, before.st_ino) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "state store changed identity while opening",
            ));
        }
    }
    if (st.st_mode & 0o077) == 0 {
        return Ok(());
    }
    chmodat(
        &dir_fd,
        name,
        Mode::from_raw_mode(0o600),
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .map_err(std::io::Error::from)
}

impl StateStore {
    /// Holding `lock`: make `wire/` (0700), create `wire/state.db` (0600)
    /// when absent and narrow an existing one to 0600 (only once opened and
    /// authorized) — never through a symbolic link — bring its tables up, and
    /// run the one-time migration from `keeper.db` when its marker is absent.
    pub fn open(lock: &DataLock) -> Result<Self, StateError> {
        let data_dir = lock.data_dir();
        keeper_wire_api::place::prepare_wire_dir(data_dir).map_err(StateError::Place)?;
        // SQLite's `NOFOLLOW` refuses a symbolic link anywhere in the path
        // (`SQLITE_CANTOPEN_SYMLINK`), and macOS reaches `/tmp` and
        // `/var/folders` through `/private`'s. `wire/` itself was just checked
        // (`prepare_wire_dir` refuses a link there), so its canonical path is
        // where the store goes; the file is still opened never through a link.
        let logical = data_dir.join(STATE_DB);
        let wire = logical.parent().unwrap_or(data_dir);
        let path = match (std::fs::canonicalize(wire), logical.file_name()) {
            (Ok(dir), Some(name)) => dir.join(name),
            (Err(error), _) => {
                return Err(StateError::Io {
                    path: wire.to_path_buf(),
                    error,
                })
            }
            (Ok(_), None) => logical.clone(),
        };
        let sqlite = |error| StateError::Sqlite {
            path: path.clone(),
            error,
        };
        may_be_made(&path).map_err(sqlite)?;
        let made = create_private(&path).map_err(|error| StateError::Io {
            path: path.clone(),
            error,
        })?;
        // For an existing store, capture its identity via `statat(SYMLINK_NOFOLLOW)`
        // before opening SQLite so `narrow_private` can verify the inode without
        // ever opening or closing a second fd on the database file.
        let before_stat = if made {
            None
        } else {
            let (dir_fd, name) = open_parent(&path).map_err(|error| StateError::Io {
                path: path.clone(),
                error,
            })?;
            Some(regular_stat(&dir_fd, name).map_err(|error| StateError::Io {
                path: path.clone(),
                error,
            })?)
        };
        store::opened(STATE_DB);
        // On a device whose data is protected an empty database is damage,
        // unless whoever made it says so.
        let name = if made {
            keeper_keyed::just_made(&path)
        } else {
            path.clone()
        };
        let conn = Connection::open_with_flags(
            name,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(sqlite)?;
        // A program's draft is in here, and it may be one the person discarded.
        keeper_core::registry::overwrites_what_it_deletes(&conn).map_err(sqlite)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);",
        )
        .and_then(|()| crate::companion::tables(&conn))
        .and_then(|()| conn.execute_batch(crate::messages::TABLES))
        .and_then(|()| conn.execute_batch(crate::drive_readers::TABLES))
        .map_err(sqlite)?;
        if !made {
            narrow_private(&path, before_stat.as_ref()).map_err(|error| StateError::Io {
                path: path.clone(),
                error,
            })?;
        }
        let this = Self {
            conn: Mutex::new(conn),
            path,
            changes: tokio::sync::watch::Sender::new(0),
            switch_gen: AtomicU64::new(1),
        };
        this.migrate(data_dir)?;
        this.migrate_agents(data_dir)?;
        Ok(this)
    }

    /// Whether [`AGENT_KEYS`] were copied from `keeper.db`.
    pub fn migrated_agents(&self) -> Result<bool, StateError> {
        self.lock()
            .query_row(
                "SELECT 1 FROM meta WHERE key = ?1",
                [MIGRATED_AGENTS],
                |_| Ok(()),
            )
            .optional()
            .map(|row| row.is_some())
            .map_err(|error| self.sqlite(error))
    }

    /// Copy [`AGENT_KEYS`] from `keeper.db` once (story E05 S2, D-3), with
    /// their marker, in one transaction: read-only, a key `keeper.db` lacks
    /// left as this store holds it, and no `keeper.db` copies nothing and
    /// creates none — the marker is set either way, so a later start reads
    /// this store only.
    fn migrate_agents(&self, data_dir: &Path) -> Result<(), StateError> {
        if self.migrated_agents()? {
            return Ok(());
        }
        let copied = read_keeper_db(data_dir, &AGENT_KEYS)?;
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|error| self.sqlite(error))?;
        for (key, value) in &copied {
            tx.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [*key, value.as_str()],
            )
            .map_err(|error| self.sqlite(error))?;
        }
        tx.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)",
            [MIGRATED_AGENTS, &copied.len().to_string()],
        )
        .map_err(|error| self.sqlite(error))?;
        tx.commit().map_err(|error| self.sqlite(error))?;
        tracing::info!(
            target: "keeper::daemon",
            keys = copied.len(),
            "wire/state.db: the agents server's settings were copied from keeper.db once"
        );
        Ok(())
    }

    /// [`AGENT_KEYS`] as this store holds them, each `None` when unset.
    #[must_use]
    pub fn agent_settings(&self) -> Vec<(&'static str, Option<String>)> {
        AGENT_KEYS
            .iter()
            .map(|key| (*key, self.read(key)))
            .collect()
    }

    /// Set one of [`AGENT_KEYS`] to `value`; `None` removes it. Any other key
    /// is refused (nothing written).
    pub fn set_agent_setting(&self, key: &str, value: Option<&str>) -> Result<(), StateError> {
        self.set_agent_settings(&[(key, value.map(str::to_owned))])
    }

    /// Set the agents server's address unless one is stored by now; a blank one
    /// is none. In one statement. Whether it was set.
    pub fn offer_server_url(&self, address: &str) -> Result<bool, StateError> {
        let set = self
            .lock()
            .execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value \
                 WHERE trim(settings.value) = ''",
                [SERVER_URL, address],
            )
            .map_err(|error| self.sqlite(error))?
            > 0;
        if set {
            self.changed();
        }
        Ok(set)
    }

    /// Set several of [`AGENT_KEYS`] in one transaction (`None` removes
    /// one): all or none. A key not of [`AGENT_KEYS`] refuses them all.
    pub fn set_agent_settings(&self, values: &[(&str, Option<String>)]) -> Result<(), StateError> {
        if let Some((key, _)) = values.iter().find(|(key, _)| !AGENT_KEYS.contains(key)) {
            return Err(StateError::Io {
                path: self.path.clone(),
                error: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{key} is not an agents server setting"),
                ),
            });
        }
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|error| self.sqlite(error))?;
        for (key, value) in values {
            match value {
                Some(value) => tx.execute(
                    "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [*key, value.as_str()],
                ),
                None => tx.execute("DELETE FROM settings WHERE key = ?1", [*key]),
            }
            .map_err(|error| self.sqlite(error))?;
        }
        tx.commit().map_err(|error| self.sqlite(error))?;
        drop(conn);
        self.changed();
        Ok(())
    }

    /// A receiver that sees a change after each write of this store.
    #[must_use]
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Who is signed in changed, and with that what the store's rows allow: whoever
    /// follows it looks again.
    pub(crate) fn look_again(&self) {
        self.changed();
    }

    /// Lock-free monotonic generation bumped synchronously after every
    /// settings write (Story 3.4). Never touches SQLite or acquires `conn`.
    #[must_use]
    pub fn switch_generation(&self) -> u64 {
        self.switch_gen.load(Ordering::SeqCst)
    }

    fn changed(&self) {
        self.switch_gen.fetch_add(1, Ordering::SeqCst);
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sqlite(&self, error: rusqlite::Error) -> StateError {
        StateError::Sqlite {
            path: self.path.clone(),
            error,
        }
    }

    /// Run `f` on the open store: a table beside `settings` whose writes
    /// change no switch, so nobody following [`Self::changes`] is woken.
    pub(crate) fn sql<T>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StateError> {
        f(&self.lock()).map_err(|error| self.sqlite(error))
    }

    /// Whether the one-time migration has run.
    pub fn migrated(&self) -> Result<bool, StateError> {
        self.lock()
            .query_row("SELECT 1 FROM meta WHERE key = ?1", [MIGRATED], |_| Ok(()))
            .optional()
            .map(|row| row.is_some())
            .map_err(|error| self.sqlite(error))
    }

    /// Copy [`KEYS`] from `keeper.db` once, with the marker, in one
    /// transaction. A key `keeper.db` lacks stays absent; no `keeper.db`
    /// leaves every key absent and creates none.
    fn migrate(&self, data_dir: &Path) -> Result<(), StateError> {
        if self.migrated()? {
            return Ok(());
        }
        let copied = read_keeper_db(data_dir, &KEYS)?;
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|error| self.sqlite(error))?;
        for (key, value) in &copied {
            tx.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [*key, value.as_str()],
            )
            .map_err(|error| self.sqlite(error))?;
        }
        tx.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)",
            [MIGRATED, &copied.len().to_string()],
        )
        .map_err(|error| self.sqlite(error))?;
        tx.commit().map_err(|error| self.sqlite(error))?;
        tracing::info!(
            target: "keeper::daemon",
            keys = copied.len(),
            "wire/state.db: the session state was copied from keeper.db once"
        );
        Ok(())
    }

    /// The value of `key`, or `None`.
    pub fn get(&self, key: &str) -> Result<Option<String>, StateError> {
        self.lock()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(|error| self.sqlite(error))
    }

    /// The data directory this store is in.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        // `<data dir>/wire/state.db`: two levels up.
        self.path
            .parent()
            .and_then(Path::parent)
            .unwrap_or_else(|| Path::new("."))
    }

    /// Remove `key`.
    pub fn remove(&self, key: &str) -> Result<(), StateError> {
        let removed = (|| {
            let mut conn = self.lock();
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM settings WHERE key = ?1", [key])?;
            if key == ENABLED {
                count_off(&tx)?;
            }
            tx.commit()
        })()
        .map_err(|error| self.sqlite(error));
        self.changed();
        removed
    }

    /// The A2UI sync settings (`a2ui.sync_target`, `a2ui.sync_actions`), as
    /// stored.
    #[must_use]
    pub fn a2ui_sync(&self) -> (Option<String>, Option<String>) {
        (
            self.read("a2ui.sync_target"),
            self.read("a2ui.sync_actions"),
        )
    }

    /// The mirror of the shell's `agents.server_url`.
    #[must_use]
    pub fn server_url(&self) -> Option<String> {
        self.read(SERVER_URL)
    }

    /// Write the mirror; `None` removes it.
    pub fn set_server_url(&self, value: Option<&str>) -> Result<(), StateError> {
        match value {
            Some(value) => self.set(SERVER_URL, value),
            None => self.remove(SERVER_URL),
        }
    }

    /// Set `key` to `value`.
    pub fn set(&self, key: &str, value: &str) -> Result<(), StateError> {
        self.set_many(&[(key, value.to_owned())])
    }

    /// Set every `(key, value)` in one transaction: all or none.
    pub fn set_many(&self, values: &[(&str, String)]) -> Result<(), StateError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|error| self.sqlite(error))?;
        for (key, value) in values {
            tx.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [key, value.as_str()],
            )
            .map_err(|error| self.sqlite(error))?;
        }
        let off = |(key, value): &(&str, String)| *key == ENABLED && !enables(value);
        if values.iter().any(off) {
            count_off(&tx).map_err(|error| self.sqlite(error))?;
        }
        tx.commit().map_err(|error| self.sqlite(error))?;
        drop(conn);
        self.changed();
        Ok(())
    }

    /// `key`'s value, a failed read logged and read as absent (the closed
    /// default of every switch).
    fn read(&self, key: &str) -> Option<String> {
        self.get(key).unwrap_or_else(|error| {
            tracing::warn!(target: "keeper::daemon", key, %error, "wire/state.db could not be read");
            None
        })
    }

    /// `daemon.mode` (KD/AD-1): `embedded` unless it says exactly `daemon`.
    #[must_use]
    pub fn daemon_mode(&self) -> DaemonMode {
        self.read("daemon.mode")
            .as_deref()
            .map(str::trim)
            .and_then(DaemonMode::parse)
            .unwrap_or(DaemonMode::Embedded)
    }

    /// Whether the socket serves the catalogue: `wire.enabled` is `1`, or a
    /// debug build's override is set (INV-6).
    #[must_use]
    pub fn switched_on(&self) -> bool {
        let enabled = self.read(ENABLED).is_some_and(|value| enables(&value));
        enabled || keeper_wire::debug_override()
    }

    /// The switch now ([`keeper_wire::Launcher::switch`]): `None` while it is
    /// off, else how often it was off so far. One statement reads both, so no
    /// write comes in between; what cannot be read is off.
    #[must_use]
    pub fn switch(&self) -> Option<u64> {
        let read = self.lock().query_row(
            "SELECT (SELECT value FROM settings WHERE key = ?1), \
                    (SELECT CAST(value AS INTEGER) FROM meta WHERE key = ?2)",
            [ENABLED, OFFS],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<u32>>(1)?,
                ))
            },
        );
        let (value, offs) = read.unwrap_or_else(|error| {
            tracing::warn!(target: "keeper::daemon", %error, "the wire's switch could not be read");
            (None, None)
        });
        let on = value.is_some_and(|value| enables(&value)) || keeper_wire::debug_override();
        on.then_some(offs.unwrap_or(0).into())
    }

    /// Whether the companion is switched on (`companion.enabled` is `1`):
    /// off when unset, unreadable or anything else (CO/AD-2).
    #[must_use]
    pub fn companion_on(&self) -> bool {
        self.read(COMPANION_ENABLED)
            .is_some_and(|value| value.trim() == "1")
    }

    /// Whether this device shares its figures (`device.share_figures` is `1`):
    /// off when unset, unreadable or anything else (D-91).
    #[must_use]
    pub fn shares_figures(&self) -> bool {
        self.read(SHARE_FIGURES)
            .is_some_and(|value| value.trim() == "1")
    }

    /// This call's policy under [`Listener::Daemon`] (MA/AD-5 step 1).
    #[must_use]
    pub fn policy(&self) -> WirePolicy {
        self.policy_for(Listener::Daemon)
    }

    /// This call's policy under `listener` (the embedded app's is
    /// [`Listener::App`]).
    #[must_use]
    pub fn policy_for(&self, listener: Listener) -> WirePolicy {
        parse_policy(
            listener,
            self.read("wire.domains").as_deref(),
            self.read(GROUP_DOMAINS).as_deref(),
            self.read("wire.writes").as_deref(),
            self.read("wire.surfaces").as_deref(),
            self.read("wire.web").as_deref(),
        )
    }

    /// The ticked notes vaults (`wire.vaults`), by id.
    #[must_use]
    pub fn ticked_vaults(&self) -> Vec<String> {
        parse_vaults(self.read("wire.vaults").as_deref())
    }

    /// Whether the Web door is ticked (`wire.web`, KD/AD-6): exactly `on`.
    #[must_use]
    pub fn web(&self) -> bool {
        self.read("wire.web").as_deref() == Some("on")
    }

    /// Fallible lookup of the raw stored Story S2 opt-in decision
    /// (`Ok(Some("1"))` = opted in, `Ok(Some("0"))` = explicitly opted out,
    /// `Ok(Some("unset"))` / `Ok(Some(""))` = present authoritative non-opted-in
    /// row, `Ok(None)` = confirmed absent row, `Err(_)` = SQLite read failure).
    ///
    /// Preserves the distinction between a confirmed absent row (`Ok(None)`)
    /// and a present empty/whitespace row (`Ok(Some(""))`) so empty
    /// authoritative rows never fall back to stale mirrors.
    pub fn try_account_settings_preview_opt_in_raw(&self) -> Result<Option<String>, StateError> {
        Ok(self
            .get(ACCOUNT_SETTINGS_PREVIEW_OPT_IN)?
            .map(|value| value.trim().to_owned()))
    }

    /// Raw stored Story S2 opt-in decision (`Some("1")` = opted in,
    /// `Some("0")` = explicitly opted out, `None` = never set or unreadable).
    #[must_use]
    pub fn account_settings_preview_opt_in_raw(&self) -> Option<String> {
        self.read(ACCOUNT_SETTINGS_PREVIEW_OPT_IN)
            .map(|value| value.trim().to_owned())
    }

    /// Whether this device explicitly opted in to Story S2 `settings_owner`
    /// pull and `settings_devices` binding (default `false`: unopted devices
    /// never subscribe `settings_owner` or write `settings_devices`).
    #[must_use]
    pub fn account_settings_preview_opted_in(&self) -> bool {
        self.account_settings_preview_opt_in_raw().as_deref() == Some("1")
    }

    /// Fallible lookup of the non-secret machine fingerprint saved alongside
    /// Story S2 opt-in.
    pub fn try_account_settings_preview_machine(&self) -> Result<Option<String>, StateError> {
        Ok(self
            .get(ACCOUNT_SETTINGS_PREVIEW_MACHINE)?
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()))
    }

    /// Non-secret machine fingerprint saved alongside Story S2 opt-in, if any.
    #[must_use]
    pub fn account_settings_preview_machine(&self) -> Option<String> {
        self.read(ACCOUNT_SETTINGS_PREVIEW_MACHINE)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    /// Fallible lookup of the `settings_devices.device_id` bound under Story S2
    /// opt-in.
    pub fn try_account_settings_bound_device_id(&self) -> Result<Option<String>, StateError> {
        Ok(self
            .get(ACCOUNT_SETTINGS_BOUND_DEVICE_ID)?
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()))
    }

    /// The `settings_devices.device_id` bound under Story S2 opt-in, if any.
    #[must_use]
    pub fn account_settings_bound_device_id(&self) -> Option<String> {
        self.read(ACCOUNT_SETTINGS_BOUND_DEVICE_ID)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    /// Fallible lookup of the non-secret SHA-256 subject hash of the OIDC
    /// principal that granted Story S2 opt-in consent, if any.
    pub fn try_account_settings_preview_subject(&self) -> Result<Option<String>, StateError> {
        Ok(self
            .get(ACCOUNT_SETTINGS_PREVIEW_SUBJECT)?
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()))
    }

    /// One-time non-destructive startup seed from `keeper.db` into
    /// `wire/state.db` using `INSERT OR IGNORE` inside one transaction so an
    /// existing authoritative `'0'` or `'1'` row in `wire/state.db` can NEVER
    /// be overwritten.
    pub fn seed_account_settings_preview_opt_in_if_absent(
        &self,
        enabled: bool,
        machine: Option<&str>,
    ) -> Result<(), StateError> {
        self.seed_account_settings_preview_opt_in_if_absent_with_subject(enabled, machine, None)
    }

    /// Like [`Self::seed_account_settings_preview_opt_in_if_absent`], also
    /// preserving any consenting principal subject hash from `keeper.db`.
    pub fn seed_account_settings_preview_opt_in_if_absent_with_subject(
        &self,
        enabled: bool,
        machine: Option<&str>,
        subject: Option<&str>,
    ) -> Result<(), StateError> {
        let flag = if enabled { "1" } else { "0" };
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|error| self.sqlite(error))?;
        let inserted = tx
            .execute(
                "INSERT OR IGNORE INTO settings(key, value) VALUES (?1, ?2)",
                [ACCOUNT_SETTINGS_PREVIEW_OPT_IN, flag],
            )
            .map_err(|error| self.sqlite(error))?;
        if inserted > 0 && enabled {
            if let Some(fp) = machine.map(str::trim).filter(|fp| !fp.is_empty()) {
                tx.execute(
                    "INSERT OR IGNORE INTO settings(key, value) VALUES (?1, ?2)",
                    [ACCOUNT_SETTINGS_PREVIEW_MACHINE, fp],
                )
                .map_err(|error| self.sqlite(error))?;
            }
            if let Some(sub) = subject.map(str::trim).filter(|sub| !sub.is_empty()) {
                tx.execute(
                    "INSERT OR IGNORE INTO settings(key, value) VALUES (?1, ?2)",
                    [ACCOUNT_SETTINGS_PREVIEW_SUBJECT, sub],
                )
                .map_err(|error| self.sqlite(error))?;
            }
        }
        tx.commit().map_err(|error| self.sqlite(error))?;
        drop(conn);
        if inserted > 0 {
            bump_preview_consent_generation();
            self.changed();
        }
        Ok(())
    }

    /// Clear all per-account Story S2 preview state (`opt_in`, `machine`,
    /// `bound_device_id`, and `subject`) atomically in one transaction when an
    /// account or server is forgotten/switched so the next person starts
    /// unopted with no stale binding or subject-derived fingerprint.
    ///
    /// Writes an explicit `"unset"` tombstone into `ACCOUNT_SETTINGS_PREVIEW_OPT_IN`
    /// rather than deleting the row so desktop embedded mode (`wire::open_state`
    /// and `account_move::preview_*_decision`) knows `wire/state.db` is
    /// authoritative and NEVER falls back to a stale `keeper.db` mirror after a
    /// daemon-only `hq_server_forget`.
    pub fn clear_account_settings_preview_state(&self) -> Result<(), StateError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|error| self.sqlite(error))?;
        tx.execute(
            "INSERT INTO settings(key, value) VALUES (?1, 'unset') \
             ON CONFLICT(key) DO UPDATE SET value = 'unset'",
            [ACCOUNT_SETTINGS_PREVIEW_OPT_IN],
        )
        .map_err(|error| self.sqlite(error))?;
        tx.execute(
            "DELETE FROM settings WHERE key IN (?1, ?2, ?3)",
            [
                ACCOUNT_SETTINGS_PREVIEW_MACHINE,
                ACCOUNT_SETTINGS_BOUND_DEVICE_ID,
                ACCOUNT_SETTINGS_PREVIEW_SUBJECT,
            ],
        )
        .map_err(|error| self.sqlite(error))?;
        tx.commit().map_err(|error| self.sqlite(error))?;
        drop(conn);
        bump_preview_consent_generation();
        self.changed();
        Ok(())
    }

    /// Enable or disable Story S2 opt-in (`settings_owner` pull +
    /// `settings_devices` binding; never applies `settings_values`).
    pub fn set_account_settings_preview_opt_in(
        &self,
        enabled: bool,
        machine: Option<&str>,
    ) -> Result<(), StateError> {
        self.set_account_settings_preview_opt_in_for_subject(enabled, machine, None)
    }

    /// Like [`Self::set_account_settings_preview_opt_in`], atomically
    /// recording (or clearing on opt-out) the consenting principal's non-secret
    /// SHA-256 subject hash alongside the opt-in decision.
    pub fn set_account_settings_preview_opt_in_for_subject(
        &self,
        enabled: bool,
        machine: Option<&str>,
        subject: Option<&str>,
    ) -> Result<(), StateError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|error| self.sqlite(error))?;
        if enabled {
            let prev_subject: Option<String> = tx
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    [ACCOUNT_SETTINGS_PREVIEW_SUBJECT],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(|error| self.sqlite(error))?
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty());
            let next_subject = subject
                .map(str::trim)
                .filter(|sub| !sub.is_empty())
                .map(str::to_owned);
            let principal_changed = prev_subject != next_subject;
            tx.execute(
                "INSERT INTO settings(key, value) VALUES (?1, '1') \
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [ACCOUNT_SETTINGS_PREVIEW_OPT_IN],
            )
            .map_err(|error| self.sqlite(error))?;
            if principal_changed {
                // Never inherit a previous principal's cached binding or
                // machine fingerprint across principal transitions (P0 #2).
                tx.execute(
                    "DELETE FROM settings WHERE key IN (?1, ?2)",
                    [
                        ACCOUNT_SETTINGS_BOUND_DEVICE_ID,
                        ACCOUNT_SETTINGS_PREVIEW_MACHINE,
                    ],
                )
                .map_err(|error| self.sqlite(error))?;
            }
            if let Some(fp) = machine.map(str::trim).filter(|fp| !fp.is_empty()) {
                tx.execute(
                    "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [ACCOUNT_SETTINGS_PREVIEW_MACHINE, fp],
                )
                .map_err(|error| self.sqlite(error))?;
            }
            if let Some(sub) = next_subject.as_deref() {
                tx.execute(
                    "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [ACCOUNT_SETTINGS_PREVIEW_SUBJECT, sub],
                )
                .map_err(|error| self.sqlite(error))?;
            } else {
                tx.execute(
                    "DELETE FROM settings WHERE key = ?1",
                    [ACCOUNT_SETTINGS_PREVIEW_SUBJECT],
                )
                .map_err(|error| self.sqlite(error))?;
            }
        } else {
            tx.execute(
                "INSERT INTO settings(key, value) VALUES (?1, '0') \
                 ON CONFLICT(key) DO UPDATE SET value = '0'",
                [ACCOUNT_SETTINGS_PREVIEW_OPT_IN],
            )
            .map_err(|error| self.sqlite(error))?;
            // Delete machine fingerprint, consenting subject, AND cached bound
            // device ID on opt-out so a disqualified binding can never survive
            // or be returned in `OptInAnswer` (P0 #2).
            tx.execute(
                "DELETE FROM settings WHERE key IN (?1, ?2, ?3)",
                [
                    ACCOUNT_SETTINGS_PREVIEW_MACHINE,
                    ACCOUNT_SETTINGS_PREVIEW_SUBJECT,
                    ACCOUNT_SETTINGS_BOUND_DEVICE_ID,
                ],
            )
            .map_err(|error| self.sqlite(error))?;
        }
        tx.commit().map_err(|error| self.sqlite(error))?;
        drop(conn);
        bump_preview_consent_generation();
        self.changed();
        Ok(())
    }

    /// Record the `settings_devices.device_id` bound under Story S2 opt-in;
    /// no-op when already stored identically so idle wakes do not loop.
    pub fn set_account_settings_bound_device_id(&self, device_id: &str) -> Result<(), StateError> {
        if self.account_settings_bound_device_id().as_deref() == Some(device_id) {
            return Ok(());
        }
        self.set(ACCOUNT_SETTINGS_BOUND_DEVICE_ID, device_id)
    }
}

/// Whether `data_dir` is currently open for account settings preview and sync
/// work (Story S2 single lock seam). Delegates directly to the startup
/// encryption state ([`keeper_keyed::is_dir_shut`]): plain unprotected devices
/// always return `true`, and locked protected devices fail closed (`false`).
#[must_use]
pub fn may_work_now(data_dir: &Path) -> bool {
    #[cfg(test)]
    if test_shut::is_shut(data_dir) {
        return false;
    }
    !keeper_keyed::is_dir_shut(data_dir)
}

/// Plain refusal sentence returned when [`may_work_now`] is `false`.
#[must_use]
pub fn locked_sentence() -> &'static str {
    keeper_keyed::Why::Locked.sentence()
}

#[cfg(test)]
pub(crate) mod test_shut {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex, PoisonError};

    static SHUT_DIRS: LazyLock<Mutex<HashMap<PathBuf, usize>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    fn key(dir: &Path) -> PathBuf {
        std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
    }

    pub(crate) struct Guard(PathBuf);

    impl Drop for Guard {
        fn drop(&mut self) {
            let mut map = SHUT_DIRS.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(count) = map.get_mut(&self.0) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    map.remove(&self.0);
                }
            }
        }
    }

    /// Mark `dir` shut for [`super::may_work_now`] for the lifetime of the
    /// returned guard without mutating global `keeper_keyed` state.
    pub(crate) fn shut(dir: &Path) -> Guard {
        let k = key(dir);
        let mut map = SHUT_DIRS.lock().unwrap_or_else(PoisonError::into_inner);
        *map.entry(k.clone()).or_insert(0) += 1;
        Guard(k)
    }

    pub(crate) fn is_shut(dir: &Path) -> bool {
        let k = key(dir);
        let map = SHUT_DIRS.lock().unwrap_or_else(PoisonError::into_inner);
        map.keys().any(|root| k.starts_with(root))
    }
}

/// `daemon.mode` before anything is created (KD/AD-1): `None` when
/// `wire/state.db` exists (the store holds it; open it to read it), else
/// what `keeper.db` says, read-only, `embedded` when it says nothing. A
/// refused `embedded` start so creates nothing and leaves the one-time
/// migration for the first start in daemon mode.
pub fn mode_before_state(lock: &DataLock) -> Result<Option<DaemonMode>, StateError> {
    let data_dir = lock.data_dir();
    if std::fs::symlink_metadata(data_dir.join(STATE_DB)).is_ok() {
        return Ok(None);
    }
    let mode = read_keeper_db(data_dir, &["daemon.mode"])?
        .into_iter()
        .find_map(|(_, value)| DaemonMode::parse(value.trim()))
        .unwrap_or(DaemonMode::Embedded);
    Ok(Some(mode))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StateFileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
}

fn state_file_stamp(path: &Path) -> Result<Option<StateFileStamp>, StateError> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(StateError::Io {
            path: path.to_path_buf(),
            error,
        }),
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_file() => {
            Err(StateError::Io {
                path: path.to_path_buf(),
                error: std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "wire/state.db (or sidecar) is a symbolic link or not a regular file",
                ),
            })
        }
        Ok(meta) => {
            #[cfg(unix)]
            let (dev, ino, ctime, ctime_nsec) = {
                use std::os::unix::fs::MetadataExt as _;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            };
            Ok(Some(StateFileStamp {
                len: meta.len(),
                modified: meta.modified().ok(),
                #[cfg(unix)]
                dev,
                #[cfg(unix)]
                ino,
                #[cfg(unix)]
                ctime,
                #[cfg(unix)]
                ctime_nsec,
            }))
        }
    }
}

fn state_sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut name = db_path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn state_readonly_uri(path: &Path, query: &str) -> Result<String, StateError> {
    let raw = path.to_str().ok_or_else(|| StateError::Io {
        path: path.to_path_buf(),
        error: std::io::Error::new(std::io::ErrorKind::InvalidInput, "path is not valid UTF-8"),
    })?;
    #[cfg(windows)]
    let normalized = {
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/");
        if stripped.starts_with('/') {
            stripped
        } else {
            format!("/{stripped}")
        }
    };
    #[cfg(not(windows))]
    let normalized = raw.to_owned();

    let mut encoded = String::with_capacity(normalized.len() + 16);
    for ch in normalized.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            other => encoded.push(other),
        }
    }
    Ok(format!("file:{encoded}?{query}"))
}

fn is_state_readonly_cantinit(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(ffi, _)
            if ffi.extended_code == rusqlite::ffi::SQLITE_READONLY_CANTINIT
    )
}

fn query_state_setting(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    let table: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'settings'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if table.is_none() {
        return Ok(None);
    }
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
        row.get::<_, String>(0)
    })
    .optional()
}

/// Strictly read-only single-key lookup against `<data_dir>/wire/state.db`'s
/// `settings` table with **zero** filesystem mutations (never creates `-wal` or
/// `-shm` sidecar files on a checkpointed WAL database, never ignores an
/// uncheckpointed WAL, and refuses symlinks fail-closed).
///
/// Returns `Ok(None)` when `data_dir`, `wire/`, `wire/state.db`, the `settings`
/// table, or `key` does not exist yet.
pub fn read_setting_readonly(data_dir: &Path, key: &str) -> Result<Option<String>, StateError> {
    let path = data_dir.join(STATE_DB);
    if let Some(wire_dir) = path.parent() {
        match std::fs::symlink_metadata(wire_dir) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(StateError::Io {
                    path: wire_dir.to_path_buf(),
                    error,
                });
            }
            Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => {
                return Err(StateError::Io {
                    path: wire_dir.to_path_buf(),
                    error: std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "wire directory is a symbolic link or not a directory",
                    ),
                });
            }
            Ok(_) => {}
        }
    }
    if state_file_stamp(&path)?.is_none() {
        return Ok(None);
    }
    let dir = std::fs::canonicalize(data_dir).map_err(|error| StateError::Io {
        path: data_dir.to_path_buf(),
        error,
    })?;
    let db_path = dir.join(STATE_DB);
    let wal_path = state_sidecar_path(&db_path, "-wal");
    let shm_path = state_sidecar_path(&db_path, "-shm");
    store::opened(STATE_DB);
    let sqlite = |error| StateError::Sqlite {
        path: db_path.clone(),
        error,
    };
    let flags = OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;

    for attempt in 0..3 {
        let Some(stamp_before) = state_file_stamp(&db_path)? else {
            return Ok(None);
        };
        let wal_before = state_file_stamp(&wal_path)?;
        let shm_before = state_file_stamp(&shm_path)?;
        let wal_len_before = wal_before.as_ref().map_or(0, |s| s.len);

        if wal_before.is_none() || (wal_len_before == 0 && shm_before.is_none()) {
            let uri = state_readonly_uri(&db_path, "mode=ro&immutable=1")?;
            let conn = Connection::open_with_flags(&uri, flags).map_err(sqlite)?;
            let result = query_state_setting(&conn, key);
            drop(conn);
            let stamp_after = state_file_stamp(&db_path)?;
            let wal_after = state_file_stamp(&wal_path)?;
            let shm_after = state_file_stamp(&shm_path)?;
            let sidecars_unchanged = if wal_before.is_none() {
                wal_after.is_none() && shm_after == shm_before
            } else {
                wal_after.as_ref().map_or(0, |s| s.len) == 0 && shm_after.is_none()
            };
            if stamp_after.as_ref() == Some(&stamp_before) && sidecars_unchanged {
                return result.map_err(sqlite);
            }
            continue;
        }

        if wal_len_before > 0 && shm_before.is_none() {
            if attempt < 2 {
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
            }
            return Err(StateError::Io {
                path: db_path,
                error: std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "wire/state.db has an uncheckpointed WAL without a shared-memory index; \
                     refusing to create sidecar files during read-only inspection",
                ),
            });
        }

        let uri = state_readonly_uri(&db_path, "mode=ro&readonly_shm=1")?;
        let conn = Connection::open_with_flags(&uri, flags).map_err(sqlite)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(sqlite)?;
        let _ = conn.pragma_update(None, "query_only", "ON");
        match query_state_setting(&conn, key) {
            Ok(value) => return Ok(value),
            Err(error) if is_state_readonly_cantinit(&error) => {
                drop(conn);
                let wal_now = state_file_stamp(&wal_path)?;
                if wal_now.as_ref().map_or(0, |s| s.len) > 0 {
                    return Err(sqlite(error));
                }
                let Some(immutable_before) = state_file_stamp(&db_path)? else {
                    return Ok(None);
                };
                let imm_uri = state_readonly_uri(&db_path, "mode=ro&immutable=1")?;
                let imm_conn = Connection::open_with_flags(&imm_uri, flags).map_err(sqlite)?;
                let result = query_state_setting(&imm_conn, key);
                drop(imm_conn);
                let immutable_after = state_file_stamp(&db_path)?;
                let wal_after = state_file_stamp(&wal_path)?;
                if immutable_after.as_ref() == Some(&immutable_before)
                    && wal_after.as_ref().map_or(0, |s| s.len) == 0
                {
                    return result.map_err(sqlite);
                }
            }
            Err(error) => return Err(sqlite(error)),
        }
    }

    Err(StateError::Io {
        path: db_path,
        error: std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "wire/state.db changed concurrently during read-only inspection",
        ),
    })
}

/// `keys`' values in `<data_dir>/keeper.db`'s `settings` table, opened
/// read-only; nothing when the file does not exist or holds no such table.
pub fn read_keeper_db(
    data_dir: &Path,
    keys: &[&'static str],
) -> Result<Vec<(&'static str, String)>, StateError> {
    // `NOFOLLOW` refuses a symbolic link anywhere in the name: the
    // directory's canonical path, as `wire/state.db` is opened (macOS's
    // `/private`), with the file itself never a link (security review).
    let dir = match std::fs::canonicalize(data_dir) {
        Ok(dir) => dir,
        Err(_) => return Ok(Vec::new()),
    };
    let path = dir.join(KEEPER_DB);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    store::opened(KEEPER_DB);
    let sqlite = |error| StateError::Sqlite {
        path: path.clone(),
        error,
    };
    let conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sqlite)?;
    // Wait on the app's briefly-held write lock, as keeper-core's own
    // read-only reader does.
    conn.busy_timeout(BUSY_TIMEOUT).map_err(sqlite)?;
    let table: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'settings'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(sqlite)?;
    if table.is_none() {
        return Ok(Vec::new());
    }
    let mut copied = Vec::new();
    for &key in keys {
        let value: Option<String> = conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .map_err(sqlite)?;
        if let Some(value) = value {
            copied.push((key, value));
        }
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    //! Security review MED 6: where `wire/state.db` opens.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::unix::fs::{symlink, PermissionsExt as _};
    use std::path::Path;

    use super::*;

    /// A directory `0700` at `path`.
    fn private(path: &Path) {
        std::fs::create_dir_all(path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// A data directory reached through a symbolic link above it (macOS's
    /// `/tmp` and `/var/folders` are) opens the store under the canonical
    /// `wire/`.
    #[test]
    fn a_symlinked_ancestor_opens() {
        let tmp = tempfile::tempdir().unwrap();
        private(&tmp.path().join("real/data"));
        symlink(tmp.path().join("real"), tmp.path().join("alias")).unwrap();
        let lock = DataLock::acquire(&tmp.path().join("alias/data"), "test").unwrap();
        let store = StateStore::open(&lock).expect("opens through the ancestor's link");
        store.set("daemon.mode", "daemon").unwrap();
        assert_eq!(store.daemon_mode(), DaemonMode::Daemon);
        assert!(tmp.path().join("real/data").join(STATE_DB).is_file());
    }

    /// A symbolic link at `wire/` is refused, and nothing is written where
    /// it points.
    #[test]
    fn a_symlink_at_wire_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let elsewhere = tmp.path().join("elsewhere");
        private(&data);
        private(&elsewhere);
        symlink(&elsewhere, data.join("wire")).unwrap();
        let lock = DataLock::acquire(&data, "test").unwrap();
        assert!(StateStore::open(&lock).is_err());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    /// A symbolic link at `wire/state.db` is refused, and the file it
    /// points at is untouched.
    #[test]
    fn a_symlink_at_the_store_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        private(&data.join("wire"));
        let target = tmp.path().join("target");
        std::fs::write(&target, b"not a database").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&target, data.join(STATE_DB)).unwrap();
        let lock = DataLock::acquire(&data, "test").unwrap();
        assert!(StateStore::open(&lock).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"not a database");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644, "never narrowed through the link");
    }

    /// Important #4: narrowing an already-open existing store must never open
    /// and close an independent fd on the database file, which on POSIX drops
    /// all process-owned `fcntl` locks held by SQLite on that inode.
    #[test]
    fn narrowing_existing_store_preserves_sqlite_posix_locks() {
        let tmp = tempfile::tempdir().unwrap();
        let wire = tmp.path().join("wire");
        private(&wire);
        let path = wire.join("state.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE t (n);").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let (dir_fd, name) = open_parent(&path).unwrap();
        let before = regular_stat(&dir_fd, name).unwrap();
        drop(dir_fd);

        // Acquire a real POSIX `fcntl` EXCLUSIVE lock through SQLite.
        conn.execute_batch("BEGIN EXCLUSIVE; INSERT INTO t VALUES (1);")
            .unwrap();

        narrow_private(&path, Some(&before)).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "existing file narrowed to 0600");

        // Probe from a separate process: if `narrow_private` opened and closed
        // an independent fd on `state.db`, SQLite's POSIX `fcntl` lock was
        // dropped and the child acquires `LOCK_EX | LOCK_NB` (exit 0).
        const PROBE: &str = "
import fcntl, sys
with open(sys.argv[1], 'r+b') as f:
    try:
        fcntl.lockf(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
        sys.exit(0)
    except BlockingIOError:
        sys.exit(42)
";
        let out = std::process::Command::new("python3")
            .args(["-c", PROBE])
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(42),
            "narrow_private dropped SQLite's POSIX fcntl lock! stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        conn.execute_batch("COMMIT;").unwrap();
    }

    /// Blocker I4: `narrow_private` must never follow a symlink (even when
    /// called directly without an earlier guard), must refuse a swapped regular
    /// file whose `(st_dev, st_ino)` no longer matches `expected`, and must
    /// leave already-private files untouched.
    #[test]
    fn narrow_private_refuses_symlink_and_swapped_inode() {
        let tmp = tempfile::tempdir().unwrap();
        let wire = tmp.path().join("wire");
        private(&wire);

        // 1. Direct symlink refusal: target permissions stay 0644.
        let target = tmp.path().join("outside-target");
        std::fs::write(&target, b"untouched").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        let link = wire.join("link.db");
        symlink(&target, &link).unwrap();
        let err = narrow_private(&link, None).expect_err("symlink must be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        let target_mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(target_mode, 0o644, "symlink target permissions changed");

        // 2. Swapped regular file (inode mismatch): replacement stays 0644.
        let orig = wire.join("state.db");
        std::fs::write(&orig, b"original").unwrap();
        let (dir_fd, name) = open_parent(&orig).unwrap();
        let before = regular_stat(&dir_fd, name).unwrap();
        drop(dir_fd);

        let replacement = wire.join("replacement.db");
        std::fs::write(&replacement, b"swapped").unwrap();
        std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::rename(&replacement, &orig).unwrap();
        let err = narrow_private(&orig, Some(&before)).expect_err("swapped inode must be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        let replaced_mode = std::fs::metadata(&orig).unwrap().permissions().mode() & 0o777;
        assert_eq!(replaced_mode, 0o644, "swapped file permissions changed");

        // 3. Already-private file (e.g. 0400) is skipped without chmod.
        let readonly = wire.join("readonly.db");
        std::fs::write(&readonly, b"ro").unwrap();
        std::fs::set_permissions(&readonly, std::fs::Permissions::from_mode(0o400)).unwrap();
        narrow_private(&readonly, None).unwrap();
        let ro_mode = std::fs::metadata(&readonly).unwrap().permissions().mode() & 0o777;
        assert_eq!(ro_mode, 0o400, "already-private file should be left alone");
    }
}
