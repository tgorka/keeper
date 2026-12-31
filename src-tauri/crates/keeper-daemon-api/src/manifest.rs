//! The store ownership and protection manifest (KD/AD-4, D-118, AD-3): every
//! store under the app data directory, which process owns it, what it can
//! contain, how it is written, and how it is closed at rest.
//!
//! Pure static data and `Copy` enums only — no storage, no runtime, no async —
//! so both composition roots (`keeper-daemon`) and the migration engine
//! (`keeper-migrate`) read a single source of truth without violating module
//! boundaries.

use crate::MODULE as WIRE;

/// `wire/state.db` relative to the app data directory.
pub const STATE_DB: &str = "wire/state.db";

/// `private.db` relative to the app data directory.
pub const PRIVATE_DB: &str = "private.db";

/// Pattern matching every server/domain/actor Syncular replica file.
pub const HQ_REPLICA: &str = "hq/servers/*/*/*.sqlite";

/// The responsible process in desktop daemon mode. Embedded and phone builds
/// host both Daemon and Shell in the app. Readers can include other processes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Daemon,
    Shell,
    /// Either host may claim the same device state under its file lock.
    DaemonAndShell,
    CompanionWindow,
    GraphWorker,
    DeviceProgram,
    /// `keeperd --keep-key`: the program that keeps the key on Linux. It holds
    /// none of keeper's data.
    KeyKeeper,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Database,
    State,
    Bodies,
    Log,
    Lock,
    Socket,
    Webview,
}

/// The strongest requirement of anything the store can contain. Only
/// Rebuildable may be made anew without losing work or device state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// May hold work the server does not have, including local-only work.
    Unsent,
    /// No pending work, but the exact local state cannot be reconstructed.
    Local,
    Rebuildable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    SqliteWal,
    SqliteRollback,
    SqliteMemoryJournal,
    /// A staged file or directory is renamed into place.
    Replace,
    Overwrite,
    CreateNew,
    Append,
    FileLock,
    Bind,
    Git,
    Browser,
    /// Supplied by the person or a separate program.
    External,
    /// Materialised or edited as ordinary files, including by other apps.
    Files,
    /// Kept for import or cleanup by an upgrade.
    Legacy,
}

/// Planned handling when the device closes its data (D-118). This describes
/// the target layout. It does not change how any writer works today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close {
    Database,
    Sealed,
    /// Planned for Linux. Phones have separate plans for webview state and file bodies.
    Folder,
    /// Needed even while closed. State the reason at the declaration.
    Plain(&'static str),
}

/// One store relative to the app data directory. A star varies within one
/// path component. A trailing slash denotes a tree managed as a unit (such
/// as a webview or a folder of bodies). Other directories are implicit.
/// SQLite's journal, WAL and shared memory belong to their database.
#[derive(Clone, Copy, Debug)]
pub struct Store {
    pub path: &'static str,
    pub owner: Owner,
    pub kind: Kind,
    pub recovery: Recovery,
    pub write: Write,
    pub close: Close,
    pub module: Option<&'static str>,
    /// Functions and types the shell ownership check treats as an open.
    pub openers: &'static [&'static str],
}

impl Store {
    #[must_use]
    pub const fn may_hold_unsent_work(&self) -> bool {
        matches!(self.recovery, Recovery::Unsent)
    }

    #[must_use]
    pub const fn can_rebuild(&self) -> bool {
        matches!(self.recovery, Recovery::Rebuildable)
    }

    const fn opened_by(mut self, openers: &'static [&'static str]) -> Self {
        self.openers = openers;
        self
    }

    const fn by(mut self, owner: Owner) -> Self {
        self.owner = owner;
        self
    }
}

const fn shell(
    path: &'static str,
    kind: Kind,
    recovery: Recovery,
    write: Write,
    close: Close,
) -> Store {
    Store {
        path,
        owner: Owner::Shell,
        kind,
        recovery,
        write,
        close,
        module: None,
        openers: &[],
    }
}

const fn daemon(
    module: &'static str,
    path: &'static str,
    kind: Kind,
    recovery: Recovery,
    write: Write,
    close: Close,
) -> Store {
    Store {
        owner: Owner::Daemon,
        module: Some(module),
        ..shell(path, kind, recovery, write, close)
    }
}

use Close::{Folder, Plain, Sealed};
use Kind::{Bodies, Database, Lock, Log, Socket, State, Webview};
use Recovery::{Local, Rebuildable, Unsent};
use Write::{
    Append, Bind, Browser, CreateNew, External, FileLock, Files, Git, Legacy, Overwrite, Replace,
    SqliteMemoryJournal, SqliteRollback, SqliteWal,
};

/// App data only. User-selected drive folders, exports, platform logs,
/// credential services, the CLI state and the context installation have
/// their own roots. A phone's private drive folders are inside this one.
#[rustfmt::skip] // Keep each path together with its policy on one line.
pub static STORES: &[Store] = &[
    daemon(WIRE, STATE_DB, Database, Unsent, SqliteRollback, Close::Database).opened_by(&["StateStore"]),
    daemon(WIRE, PRIVATE_DB, Database, Rebuildable, SqliteWal, Close::Database),
    daemon(WIRE, "wire/proposals.jsonl", Log, Local, Append, Folder).opened_by(&[
        "record_path",
        "read_record",
        "record_proposal",
        "note_approval",
        "wire_proposals",
    ]),
    // Live agent panels, locally kept last states (`kept*`), and per-account unsent
    // typed text (`typed`, `kept_typed`): Unsent because typed text and locally kept
    // states live nowhere else (D-125).
    daemon("a2ui", "a2ui/a2ui.db", Database, Unsent, SqliteWal, Close::Database).opened_by(&[
        "a2ui_store::open",
        "keeper_a2ui::compose",
        "LocalSqliteBackend",
    ]),
    // A copy left before the schema of `a2ui/a2ui.db` was stepped, for the way back,
    // including its in-progress `.part` / `.part-journal` staging files: holds no
    // unsent typed text and expires after 14 days or on `kept_remove` (D-125).
    daemon("a2ui", "a2ui/a2ui.db.v*", Bodies, Local, Replace, Folder),
    daemon(WIRE, "wire/wire.sock", Socket, Rebuildable, Bind, Plain("serve requests while closed")),
    shell("wire/key.sock", Socket, Rebuildable, Bind, Plain("hand over the key that opens the rest")).by(Owner::KeyKeeper),
    shell("key.lock", Lock, Rebuildable, FileLock, Plain("one program keeps the key")).by(Owner::KeyKeeper),
    shell("protection/envelope", State, Local, Replace, Plain("unwrap the root key before opening")).by(Owner::KeyKeeper),
    shell("protection/envelope.previous", State, Local, Replace, Plain("recover from the previous envelope")).by(Owner::KeyKeeper),
    shell("protection/envelope.new", State, Rebuildable, CreateNew, Plain("staged replacement envelope")).by(Owner::KeyKeeper),
    shell("protection/folder.json", State, Local, Replace, Plain("locate the closed folder before opening")).by(Owner::KeyKeeper),
    shell("protection/pair.kseal", State, Local, Replace, Sealed).by(Owner::KeyKeeper),
    shell("protection/migration.json", State, Local, Replace, Plain("coordinate and resume migration before opening")).by(Owner::KeyKeeper),
    shell("protection/migration.json.new", State, Rebuildable, CreateNew, Plain("staged migration journal")).by(Owner::KeyKeeper),
    shell("protection/migration.reserve", State, Rebuildable, Overwrite, Plain("reserved disk room for migration journal writes")).by(Owner::KeyKeeper),
    shell("protection/migration.lock", Lock, Rebuildable, FileLock, Plain("coordinate migration runs before opening")).by(Owner::KeyKeeper),
    daemon(WIRE, "keeper.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")),
    shell("shell.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")),
    shell("keeper.db", Database, Unsent, SqliteWal, Close::Database),
    shell("archive.db", Database, Unsent, SqliteWal, Close::Database),
    shell("sync.db", Database, Local, Legacy, Close::Database),
    shell("config.json", State, Local, External, Sealed),
    shell("account.toml", State, Local, Replace, Sealed),
    shell(".account.toml.*.tmp", State, Local, Overwrite, Sealed),
    shell("account/session.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")).by(Owner::DaemonAndShell),
    shell("account/forge.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")),
    shell("account/*/repo/", Bodies, Unsent, Git, Folder),
    shell("keeper-log-upload.log", Log, Rebuildable, Overwrite, Plain("content-free diagnostics")),
    shell("accounts/*/sdk/", Database, Unsent, SqliteWal, Close::Database),
    shell("agents/*/sdk/", Database, Local, Legacy, Close::Database),
    shell(".agents-matrix-cleaned", State, Rebuildable, Overwrite, Sealed),
    shell("outbox-files/", Bodies, Unsent, Overwrite, Folder),
    shell("thread-files/", Bodies, Unsent, Overwrite, Folder),
    shell("sealed-files/", Bodies, Unsent, Replace, Folder),
    shell("bots/attachments/", Bodies, Unsent, Overwrite, Folder),
    // One unsaved text per file. Each recording entry holds its folder and retry state.
    // Its author, as a hash, and its own id. Whatever is no text is set aside and kept.
    shell("unsaved-files/*.json", State, Unsent, Replace, Sealed),
    shell("unsaved-files/*.tmp", State, Unsent, CreateNew, Sealed),
    shell("unsaved-files/*.unread", State, Unsent, Replace, Sealed),
    // Who worked here last, as a hash.
    shell("unsaved-files/last-here", State, Rebuildable, Overwrite, Sealed),
    shell(
        "unsaved-files/kept.lock",
        Lock,
        Rebuildable,
        FileLock,
        Plain("coordinate access to unsaved-files before reading or writing"),
    ),
    shell("unfinished-recordings/*.json", State, Local, Replace, Sealed),
    shell("unfinished-recordings/*.tmp", State, Local, Overwrite, Sealed),
    shell("unfinished-recordings/*.lock", Lock, Rebuildable, FileLock, Plain("coordinate the window and recorder while finishing a session")),
    shell("transcription-arrivals.json", State, Local, Replace, Sealed),
    shell("models/", Bodies, Rebuildable, Replace, Folder),
    shell("settings-device-id", State, Local, Replace, Plain("identify the device before opening")).by(Owner::DaemonAndShell),
    shell("settings-device-id.recovered", State, Local, Legacy, Plain("identify the device before opening")).by(Owner::DaemonAndShell),
    shell("settings-device-id.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")).by(Owner::DaemonAndShell),
    shell("telemetry-consent-v1.json", State, Local, Replace, Plain("honour consent at startup")),
    shell("disk-encryption.json", State, Local, Replace, Plain("remember whether the unencrypted-disk notice was already shown")),
    shell("disk-encryption.json.tmp", State, Rebuildable, CreateNew, Plain("staged write for disk-encryption.json")),

    // Staged files that can remain after an interrupted write.
    shell(".settings-device-id.tmp", State, Local, Overwrite, Plain("identify the device before opening")).by(Owner::DaemonAndShell),
    shell(".settings-preview-staging/", State, Rebuildable, CreateNew, Plain("ephemeral offline dry-run copy, refused on protected devices")),
    shell(".telemetry-*.tmp", State, Local, CreateNew, Plain("honour consent at startup")),
    shell(".keeper.*.tmp", State, Local, Overwrite, Sealed),

    // Mobile platform state and the files of a phone's drives.
    shell(".keeper-moving", State, Local, Overwrite, Sealed),
    shell(".keeper-moved", State, Local, Overwrite, Sealed),
    shell("secrets.bin", State, Local, Replace, Sealed),
    shell("secrets.bin.tmp", State, Local, Overwrite, Sealed),
    shell("unifiedpush-endpoint", State, Rebuildable, Overwrite, Sealed),
    shell("unifiedpush-distributor", State, Local, Overwrite, Sealed),
    shell("files/*/", Bodies, Unsent, Files, Folder),

    // Hand-offs in opposite directions between the window and the core.
    shell("shell/attach/", Bodies, Unsent, CreateNew, Folder),
    daemon("window", "shell/blobs/", Bodies, Rebuildable, Replace, Folder),
    daemon("window", "device-source.json", State, Local, External, Sealed),
    daemon("window", "device-source/notes.json", State, Local, Replace, Sealed),
    daemon("window", "device-source/notes.part", State, Local, Overwrite, Sealed),
    // Includes raw sound kept by the device program before delivery.
    shell("device-source/program/", Bodies, Unsent, External, Folder).by(Owner::DeviceProgram),

    // WebKitGTK shares the app data root. Drafts and the journal live in
    // local storage and IndexedDB; on Linux (`tauri://localhost`, no cookie jar),
    // `cookie-writer.ts` also stores UI cookies under `localStorage["keeper.cookies"]`,
    // including `keeper_a2ui_save_place` and `keeper_a2ui_nodes_owed` (D-125).
    // Other platforms can put these elsewhere.
    shell("localstorage/", Webview, Unsent, Browser, Folder),
    shell("databases/indexeddb/", Webview, Unsent, Browser, Folder),
    shell("storage/", Webview, Unsent, Browser, Folder),
    shell("WebKitCache/", Webview, Rebuildable, Browser, Folder),
    shell("CacheStorage/", Webview, Rebuildable, Browser, Folder),
    shell("serviceworkers/", Webview, Unsent, Browser, Folder),
    shell("deviceidhashsalts/", Webview, Local, Browser, Folder),
    shell("mediakeyshashsalts/", Webview, Local, Browser, Folder),
    shell("itp/", Webview, Local, Browser, Folder),
    shell("applications/", Webview, Unsent, Browser, Folder),
    shell("resourcemonitorthrottler/", Webview, Rebuildable, Browser, Folder),
    shell("icondatabase/", Webview, Rebuildable, Browser, Folder),
    shell("mediakeys/", Webview, Local, Browser, Folder),
    // Small UI cookies on platforms with a cookie jar, including the saved-panel
    // device cookies `keeper_a2ui_save_place` (last drives + reader-id digest) and
    // `keeper_a2ui_nodes_owed` (per-signed-in-person hash + entry/node ids owed to
    // the graph); neither holds titles, names, or panel values (D-125).
    shell("cookies", Webview, Local, Browser, Folder),
    shell("hsts-storage.sqlite", Webview, Rebuildable, Browser, Folder),
    shell("companion/window/", Webview, Unsent, Browser, Folder).by(Owner::CompanionWindow),
    // Digests of requests already shown on this device.
    shell("companion/told", State, Local, Replace, Sealed),
    shell("companion/told.new", State, Local, CreateNew, Sealed),
    shell("companion/window.current", State, Local, Replace, Sealed),
    shell("companion/window.json", State, Local, Replace, Sealed),
    shell("companion/window.current.*.*.new", State, Local, CreateNew, Sealed),
    shell("companion/window.json.*.*.new", State, Local, CreateNew, Sealed),

    // Hq opens the replica family under keeper.lock. Its local replica
    // has no server. The server layout is server/domain/actor.
    daemon("hq", HQ_REPLICA, Database, Unsent, SqliteWal, Close::Database).opened_by(&[
        "SyncularOpener",
        "Hq::new",
        "SyncularReplica::open",
        "open_pull_only",
        "databases::replica",
        "local_replica",
        "Indexes::open",
    ]),
    daemon("hq", "hq/local/local.sqlite", Database, Unsent, SqliteWal, Close::Database),
    daemon("hq", "hq/local/local.blob-access.sqlite", Database, Unsent, SqliteRollback, Close::Database),
    daemon("hq", "hq/local/local.sqlite.prev-context", Database, Unsent, SqliteRollback, Close::Database),
    daemon("hq", "hq/last-server.json", State, Local, Replace, Sealed),
    daemon("hq", "hq/servers/*/authorization.json", State, Local, Replace, Plain("read by the extension and the closed service")),
    daemon("accounts", "hq/servers/*/domains.json", State, Rebuildable, Replace, Plain("read by the extension and the closed service")),
    daemon("hq", "hq/servers/*.waiting-stale.json", State, Local, Replace, Plain("read beside server directories before opening replicas")),
    daemon("hq", "hq/decisions.json", State, Unsent, Overwrite, Sealed),
    daemon("sessions", "hq/choices.json", State, Local, Overwrite, Sealed),
    daemon("hq", "hq/focus-withheld.json", State, Local, Overwrite, Sealed),
    daemon("hq", "hq/drive-ticks-seen.json", State, Local, Replace, Sealed),
    daemon("hq", "hq/drive-settings.json", State, Rebuildable, Replace, Sealed),
    daemon("hq", "hq/servers/*/*/*.blob-access.sqlite", Database, Unsent, SqliteRollback, Close::Database),
    daemon("hq", "hq/servers/*/*/*.sqlite.prev-context", Database, Unsent, SqliteRollback, Close::Database),
    daemon("hq", "hq/servers/*/*/.syncular-image-*.tmp", Bodies, Rebuildable, CreateNew, Folder),
    daemon("hq", "hq/servers/*/*/*.sqlite.pull-only.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")),
    daemon("hq", "hq/servers/*/*/*.search", Database, Rebuildable, SqliteWal, Close::Database),
    daemon("hq", "hq/servers/*/*/*.settings/", State, Unsent, Replace, Sealed),
    daemon("jobs", "hq/servers/*/*/*.jobs/jobs-queue.json", State, Unsent, Replace, Sealed),
    daemon("calendar", "hq/servers/*/*/*.days/", Bodies, Unsent, Overwrite, Folder),
    daemon("calendar", "hq/servers/*/*/*.recordings.json", State, Local, Replace, Sealed),

    // A queued put can refer to the only body in the cache.
    daemon("files", "hq/servers/*/*/*.files/files.sqlite", Database, Local, SqliteWal, Close::Database),
    daemon("files", "hq/servers/*/*/*.files/files-queue.json", State, Unsent, Replace, Sealed),
    daemon("files", "hq/servers/*/*/*.files/files-queue.json.lock", Lock, Rebuildable, FileLock, Plain("coordinate access to the queue")),
    daemon("files", "hq/servers/*/*/*.files/files-queue.json.*.lock", Lock, Rebuildable, FileLock, Plain("coordinate staging and settlement per request")),
    daemon("files", "hq/servers/*/*/*.files/files-queue.json.*.handoff", State, Unsent, Replace, Sealed),
    daemon("files", "hq/servers/*/*/*.files/plans/", State, Unsent, Replace, Sealed),
    daemon("files", "hq/servers/*/*/*.files/laid-by/", Bodies, Unsent, Replace, Folder),
    daemon("files", "hq/servers/*/*/*.files/live-drafts/*.json", State, Unsent, Replace, Sealed),
    daemon("files", "hq/servers/*/*/*.files/live-drafts/*.copy", State, Unsent, Replace, Sealed),
    daemon("files", "hq/servers/*/*/*.files/live-drafts/*.words", State, Unsent, Replace, Sealed),
    daemon("files", "hq/servers/*/*/*.files/live-drafts/*.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")),
    daemon("files", "hq/servers/*/*/*.files/cache/sha256/", Bodies, Unsent, Replace, Folder),
    daemon("files", "hq/servers/*/*/*.files/cache/sha256/.evicting/.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")),

    // Intermediate files of the queue and metadata writers.
    daemon("hq", "hq/last-server.json.new", State, Local, Overwrite, Sealed),
    daemon("hq", "hq/drive-settings.json.new", State, Rebuildable, Overwrite, Sealed),
    daemon("hq", "hq/drive-ticks-seen.json.new", State, Local, Overwrite, Sealed),
    daemon("hq", "hq/servers/*/authorization.json.new", State, Local, Overwrite, Plain("read by the extension and the closed service")),
    daemon("accounts", "hq/servers/*/domains.json.new", State, Rebuildable, Overwrite, Plain("read by the extension and the closed service")),
    daemon("hq", "hq/servers/*.waiting-stale.json.new", State, Local, Overwrite, Plain("read beside server directories before opening replicas")),
    daemon("calendar", "hq/servers/*/*/*.recordings.tmp", State, Local, Overwrite, Sealed),
    daemon("jobs", "hq/servers/*/*/*.jobs/jobs-queue.json.tmp", State, Unsent, Overwrite, Sealed),
    daemon("files", "hq/servers/*/*/*.files/files-queue.json.tmp", State, Unsent, Overwrite, Sealed),
    daemon("files", "hq/servers/*/*/*.files/files-queue.json.*.json.tmp", State, Unsent, Overwrite, Sealed),
    daemon("files", "hq/servers/*/*/*.files/live-drafts/*.tmp", State, Unsent, CreateNew, Sealed),

    // The graph UI uses a domain stem. Per-replica callers use an actor
    // stem. The worker writes staging, the host publishes each generation.
    daemon("graph", "hq/servers/*/*.projection/current.tmp", State, Rebuildable, Overwrite, Folder),
    daemon("graph", "hq/servers/*/*/*.projection/current.tmp", State, Rebuildable, Overwrite, Folder),
    daemon("graph", "hq/servers/*/*.graph-queue", Database, Unsent, SqliteWal, Close::Database),
    daemon("graph", "hq/servers/*/*/*.graph-queue", Database, Unsent, SqliteWal, Close::Database),
    daemon("graph", "hq/servers/*/*.projection/*.staging", Database, Rebuildable, SqliteMemoryJournal, Folder)
        .by(Owner::GraphWorker),
    daemon("graph", "hq/servers/*/*/*.projection/*.staging", Database, Rebuildable, SqliteMemoryJournal, Folder)
        .by(Owner::GraphWorker),
    daemon("graph", "hq/servers/*/*.projection/*.db", Database, Rebuildable, Replace, Folder),
    daemon("graph", "hq/servers/*/*/*.projection/*.db", Database, Rebuildable, Replace, Folder),
    daemon("graph", "hq/servers/*/*.projection/current", State, Rebuildable, Replace, Folder),
    daemon("graph", "hq/servers/*/*/*.projection/current", State, Rebuildable, Replace, Folder),
    daemon("graph", "hq/servers/*/*.projection/prefix.export", Bodies, Rebuildable, Overwrite, Folder),
    daemon("graph", "hq/servers/*/*/*.projection/prefix.export", Bodies, Rebuildable, Overwrite, Folder),
    daemon("graph", "hq/servers/*/*.projection/.projection.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")),
    daemon("graph", "hq/servers/*/*/*.projection/.projection.lock", Lock, Rebuildable, FileLock, Plain("coordinate access before opening")),
];

/// Two managed trees with their own configurable roots. Keep them separate
/// so neither pattern can admit an unrelated path in the app data directory.
/// A recording destination can also be a folder inside a drive.
#[rustfmt::skip]
pub static OTHER_ROOTS: &[Store] = &[
    shell("<recordings>/", Bodies, Unsent, Files, Folder),
    daemon("hq", "$KEEPER_CONTEXT_DIR/state-*/", Database, Rebuildable, Replace, Folder),
];

/// Matches one path component against a pattern segment that may contain zero,
/// one, or multiple `*` wildcards, where each `*` matches one or more
/// characters (never empty).
#[must_use]
pub fn match_component(pattern: &str, actual: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return actual == pattern;
    }
    let Some(mut rest) = actual.strip_prefix(parts[0]) else {
        return false;
    };
    let last = parts[parts.len() - 1];
    let Some(middle_slice) = rest.strip_suffix(last) else {
        return false;
    };
    rest = middle_slice;
    // Each wildcard between adjacent literal segments must consume at least 1
    // byte (non-empty match), including the trailing wildcard before `last`.
    for literal in &parts[1..parts.len() - 1] {
        // Need at least 1 byte before `literal` for the preceding `*`.
        let mut chars = rest.char_indices();
        let Some(_) = chars.next() else {
            return false;
        };
        let search_from = chars.next().map_or(rest.len(), |(idx, _)| idx);
        let Some(pos) = rest[search_from..].find(literal) else {
            return false;
        };
        rest = &rest[search_from + pos + literal.len()..];
    }
    // Final `*` before `last` must consume at least 1 character.
    !rest.is_empty()
}

/// Whether a manifest `pattern` covers `relative` (using `/` separators), where
/// `directory` indicates whether the inspected entry is a directory.
#[must_use]
pub fn pattern_covers(pattern: &str, relative: &str, directory: bool) -> bool {
    let tree = pattern.ends_with('/');
    let mut parts = pattern.trim_end_matches('/').split('/');
    for name in relative.split('/') {
        let Some(part) = parts.next() else {
            return tree;
        };
        if !match_component(part, name) {
            return false;
        }
    }
    directory == (tree || parts.next().is_some())
}

/// Specificity key for selecting the narrowest matching pattern in [`STORES`]
/// so broader patterns like `hq/servers/*/*/*.sqlite` never shadow narrower
/// siblings like `hq/servers/*/*/*.blob-access.sqlite`.
fn pattern_specificity(pattern: &str) -> (u8, usize, usize, usize) {
    let non_tree = u8::from(!pattern.ends_with('/'));
    let segments = pattern.trim_end_matches('/').split('/').count();
    let literal_bytes = pattern.bytes().filter(|&b| b != b'*').count();
    let wildcards = pattern.bytes().filter(|&b| b == b'*').count();
    (non_tree, segments, literal_bytes, usize::MAX - wildcards)
}

/// Whether `relative` names a managed tree root declared with a trailing `/`
/// whose exact segment depth matches `relative`.
#[must_use]
pub fn is_managed_tree_root(store: &Store, relative: &str) -> bool {
    store.path.ends_with('/')
        && pattern_covers(store.path, relative, true)
        && store.path.matches('/').count() == relative.split('/').count()
}

/// SQLite sidecar suffixes that belong exclusively to a `Close::Database` file.
pub const SQLITE_SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Database filename extensions eligible for SQLite sidecars.
pub const SQLITE_DB_EXTENSIONS: [&str; 6] = [
    ".sqlite",
    ".sqlite3",
    ".db",
    ".search",
    ".graph-queue",
    ".prev-context",
];

/// Finds the most specific `Store` in `STORES` matching `relative` (file or
/// directory).
#[must_use]
pub fn find_store(relative: &str, directory: bool) -> Option<&'static Store> {
    STORES
        .iter()
        .filter(|store| pattern_covers(store.path, relative, directory))
        .max_by_key(|store| pattern_specificity(store.path))
}

/// If `relative` is a SQLite sidecar (`-wal`, `-shm`, `-journal`) beside a
/// declared database in `STORES`, returns its most specific owning `Store`.
#[must_use]
pub fn find_sqlite_sidecar_owner(relative: &str) -> Option<&'static Store> {
    SQLITE_SIDECAR_SUFFIXES.iter().find_map(|suffix| {
        let base = relative.strip_suffix(suffix)?;
        if !SQLITE_DB_EXTENSIONS.iter().any(|ext| base.ends_with(ext)) {
            return None;
        }
        STORES
            .iter()
            .filter(|store| pattern_covers(store.path, base, false))
            .max_by_key(|store| pattern_specificity(store.path))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_access_is_not_shadowed_by_replica_pattern() {
        let store = find_store("hq/servers/s1/tgdrive/ana.blob-access.sqlite", false)
            .expect("blob-access store");
        assert_eq!(store.path, "hq/servers/*/*/*.blob-access.sqlite");
        assert_eq!(store.write, Write::SqliteRollback);

        let wal_owner =
            find_sqlite_sidecar_owner("hq/servers/s1/tgdrive/ana.blob-access.sqlite-journal")
                .expect("blob-access sidecar owner");
        assert_eq!(wal_owner.path, "hq/servers/*/*/*.blob-access.sqlite");

        let replica = find_store("hq/servers/s1/tgdrive/ana.sqlite", false).expect("replica");
        assert_eq!(replica.path, HQ_REPLICA);
    }

    #[test]
    fn multi_wildcard_manifest_patterns_match_and_reject_empty_segments() {
        assert!(match_component(
            "window.current.*.*.new",
            "window.current.12.34.new"
        ));
        assert!(!match_component(
            "window.current.*.*.new",
            "window.current..34.new"
        ));
        assert!(!match_component(
            "window.current.*.*.new",
            "window.current.12..new"
        ));
        assert!(!match_component(
            "window.current.*.*.new",
            "window.current.12.new"
        ));
        assert!(match_component(
            ".account.toml.*.tmp",
            ".account.toml.abc.tmp"
        ));
        assert!(!match_component(
            ".account.toml.*.tmp",
            ".account.toml..tmp"
        ));

        let cw = find_store("companion/window.current.100.200.new", false).expect("window.current");
        assert_eq!(cw.path, "companion/window.current.*.*.new");

        let qtmp = find_store(
            "hq/servers/s1/tgdrive/ana.files/files-queue.json.req1.json.tmp",
            false,
        )
        .expect("queue tmp");
        assert_eq!(
            qtmp.path,
            "hq/servers/*/*/*.files/files-queue.json.*.json.tmp"
        );

        let laid_dir =
            find_store("hq/servers/s1/tgdrive/ana.files/laid-by", true).expect("laid-by tree root");
        assert_eq!(laid_dir.path, "hq/servers/*/*/*.files/laid-by/");
        assert!(is_managed_tree_root(
            laid_dir,
            "hq/servers/s1/tgdrive/ana.files/laid-by"
        ));
        assert!(laid_dir.may_hold_unsent_work());
        assert!(!laid_dir.can_rebuild());
        assert_eq!(laid_dir.close, Close::Folder);

        let laid_nested = find_store(
            "hq/servers/s1/tgdrive/ana.files/laid-by/0123456789abcdef/files-queue.json",
            false,
        )
        .expect("nested laid-by file");
        assert_eq!(laid_nested.path, "hq/servers/*/*/*.files/laid-by/");
    }

    #[test]
    fn a2ui_saved_states_stores_and_cookies_are_classified() {
        let db = find_store("a2ui/a2ui.db", false).expect("a2ui.db");
        assert_eq!(db.owner, Owner::Daemon);
        assert_eq!(db.kind, Kind::Database);
        assert_eq!(db.recovery, Recovery::Unsent);
        assert_eq!(db.write, Write::SqliteWal);
        assert_eq!(db.close, Close::Database);
        for sidecar in ["a2ui/a2ui.db-wal", "a2ui/a2ui.db-shm"] {
            let owner = find_sqlite_sidecar_owner(sidecar).expect(sidecar);
            assert_eq!(owner.path, "a2ui/a2ui.db");
        }

        for copy in [
            "a2ui/a2ui.db.v7",
            "a2ui/a2ui.db.v8",
            "a2ui/a2ui.db.v8.part",
            "a2ui/a2ui.db.v8.part-journal",
        ] {
            let entry = find_store(copy, false).expect(copy);
            assert_eq!(entry.path, "a2ui/a2ui.db.v*", "{copy}");
            assert_eq!(entry.owner, Owner::Daemon, "{copy}");
            assert_eq!(entry.kind, Kind::Bodies, "{copy}");
            assert_eq!(entry.recovery, Recovery::Local, "{copy}");
            assert_eq!(entry.write, Write::Replace, "{copy}");
            assert_eq!(entry.close, Close::Folder, "{copy}");
            // Must not be misclassified as an orphaned SQLite sidecar during preflight.
            assert!(find_sqlite_sidecar_owner(copy).is_none(), "{copy}");
        }

        let cookies = find_store("cookies", false).expect("cookies");
        assert_eq!(cookies.owner, Owner::Shell);
        assert_eq!(cookies.kind, Kind::Webview);
        assert_eq!(cookies.recovery, Recovery::Local);
        assert_eq!(cookies.write, Write::Browser);
        assert_eq!(cookies.close, Close::Folder);

        let ls = find_store("localstorage", true).expect("localstorage");
        assert_eq!(ls.owner, Owner::Shell);
        assert_eq!(ls.kind, Kind::Webview);
        assert_eq!(ls.recovery, Recovery::Unsent);
        assert_eq!(ls.write, Write::Browser);
        assert_eq!(ls.close, Close::Folder);
    }
}
