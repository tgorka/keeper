//! The store ownership manifest (KD/AD-4, story E02 S2; E02-REQ-09): which
//! process owns each store of the app data directory, what it can contain,
//! how it is written and where each module's handlers run.
//!
//! [`violations`] is the test that holds the shell to it: shell-crate code
//! that names a `daemon` store, or calls one of its openers, is a violation,
//! unless [`EMBEDDED_ONLY`] allows that file the store until a named rung
//! removes the allowance.

/// The responsible process in desktop daemon mode. Embedded and phone builds host both
/// Daemon and Shell in the app. Readers can include other processes.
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

use keeper_daemon_api::MODULE as WIRE;
use Close::{Folder, Plain, Sealed};
use Kind::{Bodies, Database, Lock, Log, Socket, State, Webview};
use Recovery::{Local, Rebuildable, Unsent};
use Write::{
    Append, Bind, Browser, CreateNew, External, FileLock, Files, Git, Legacy, Overwrite, Replace,
    SqliteMemoryJournal, SqliteRollback, SqliteWal,
};

pub(crate) const HQ_REPLICA: &str = "hq/servers/*/*/*.sqlite";

/// App data only. User-selected drive folders, exports, platform logs,
/// credential services, the CLI state and the context installation have
/// their own roots. A phone's private drive folders are inside this one.
#[rustfmt::skip] // Keep each path together with its policy on one line.
pub static STORES: &[Store] = &[
    daemon(WIRE, crate::state::STATE_DB, Database, Unsent, SqliteRollback, Close::Database).opened_by(&["StateStore"]),
    daemon(WIRE, crate::held::PRIVATE_DB, Database, Rebuildable, SqliteWal, Close::Database),
    daemon(WIRE, "wire/proposals.jsonl", Log, Local, Append, Folder).opened_by(&[
        "record_path",
        "read_record",
        "record_proposal",
        "note_approval",
        "wire_proposals",
    ]),
    daemon("a2ui", "a2ui/a2ui.db", Database, Unsent, SqliteWal, Close::Database).opened_by(&[
        "a2ui_store::open",
        "keeper_a2ui::compose",
        "LocalSqliteBackend",
    ]),
    daemon(WIRE, "wire/wire.sock", Socket, Rebuildable, Bind, Plain("serve requests while closed")),
    shell("wire/key.sock", Socket, Rebuildable, Bind, Plain("hand over the key that opens the rest")).by(Owner::KeyKeeper),
    shell("key.lock", Lock, Rebuildable, FileLock, Plain("one program keeps the key")).by(Owner::KeyKeeper),
    shell("protection/folder.json", State, Local, Replace, Plain("locate the closed folder before opening")).by(Owner::KeyKeeper),
    shell("protection/pair.kseal", State, Local, Replace, Sealed).by(Owner::KeyKeeper),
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
    // local storage and IndexedDB. Other platforms can put these elsewhere.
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

/// Where a module's handlers run (KD/AD-5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hosting {
    /// In `keeperd` itself.
    Daemon,
    /// In keeper's window, proxied by `keeperd` over the shell channel.
    Shell,
}

/// Every module of keeper's catalogue, and where it runs in daemon mode.
pub static MODULES: &[(&str, Hosting)] = &[
    ("app", Hosting::Daemon),
    (keeper_daemon_api::MODULE, Hosting::Daemon),
    // Story E05 S1 (D-1): the modules bound over the `Hq`, run by
    // `keeperd` over its own (`crate::bound::DaemonBound`).
    ("files", Hosting::Daemon),
    ("graph", Hosting::Daemon),
    ("accounts", Hosting::Daemon),
    ("jobs", Hosting::Daemon),
    // D-62: the agenda files of the domains it holds, by day.
    (keeper_calendar_api::MODULE, Hosting::Daemon),
    // AD-56: vault IO is the window's; `keeperd` proxies it.
    ("notes", Hosting::Shell),
    ("sessions", Hosting::Daemon),
    (keeper_rooms_api::MODULE, Hosting::Daemon),
    ("agents", Hosting::Daemon),
    ("hq", Hosting::Daemon),
    ("a2ui", Hosting::Daemon),
    // KD/AD-8: `link.resolve` reads the bound domains, which `keeperd`'s
    // inner core holds.
    (keeper_link_api::MODULE, Hosting::Daemon),
    // CO/AD-3 (story companion E01 S1): the companion module runs in
    // keeperd's inner core, beside the switch it reads.
    (keeper_companion_api::MODULE, Hosting::Daemon),
    // D-53: a program's drafts wait beside the socket they came through.
    (keeper_messages_api::MODULE, Hosting::Daemon),
    // Story E05 S2 (D-1): the window's Hq-backed features over its pair,
    // keeperd's alone (`crate::window`).
    (keeper_daemon_api::window::WINDOW_MODULE, Hosting::Daemon),
];

/// A shell file allowed a `daemon` store because it opens it only as the
/// embedded core's host (under `keeper.lock`), and the shell-mode test that
/// proves daemon mode never reaches it.
#[derive(Clone, Copy, Debug)]
pub struct Allowance {
    /// The file, relative to the shell crate's `src/`.
    pub file: &'static str,
    pub store: &'static str,
    pub why: &'static str,
}

/// The test that proves keeper's window, attached to `keeperd`, opens none
/// of the daemon's stores: the real `keeperd`, launcher and shell, and the
/// stores each process holds open (`/proc/<pid>/fd`).
pub const SHELL_MODE_PROOF: &str = "keeperd/tests/shell_e2e.rs \
    `the_shell_attaches_and_opens_no_daemon_store`";

/// The allowances.
pub static EMBEDDED_ONLY: &[Allowance] = &[
    Allowance {
        file: "a2ui_store.rs",
        store: "a2ui/a2ui.db",
        why: "the embedded app opens the one A2UI store under keeper.lock (`wire::serve`); \
              in daemon mode the shell never calls it: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "wire.rs",
        store: "wire/state.db",
        why: "the embedded app opens wire/state.db under keeper.lock (`wire::serve`); in daemon \
              mode the shell takes shell.lock and never runs it: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "wire.rs",
        store: "a2ui/a2ui.db",
        why: "`wire::serve` opens the one A2UI store (`a2ui_store::open`) as the embedded \
              core's host, under keeper.lock; keeper's window attached to keeperd never runs \
              it: keeperd/tests/shell_e2e.rs `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "a2ui_store.rs",
        store: "wire/state.db",
        why: "the embedded A2UI store's tests read its sync target from wire/state.db opened \
              under keeper.lock, as the embedded app does; daemon mode never runs them: \
              keeperd/tests/shell_e2e.rs `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "core_ipc_tests.rs",
        store: "wire/state.db",
        why: "its daemon-mode test (story J2.4) plays keeperd itself: a real `Headless` under \
              keeper.lock over a temporary directory, whose state store it seeds; no code path of \
              keeper's window reaches it: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "core_ipc_tests.rs",
        store: "a2ui/a2ui.db",
        why: "the embedded runtime's test opens the one A2UI store as its holder; in daemon mode \
              the shell's commands go over the pair: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "launch.rs",
        store: "wire/state.db",
        why: "the launcher reads daemon.mode under keeper.lock and releases it before keeperd \
              or the app opens anything; keeper's window (started with its pair) never runs it: \
              keeperd/tests/shell_e2e.rs `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "hq_ipc.rs",
        store: HQ_REPLICA,
        why: "`hq_ipc::ensure` builds the embedded app's one `Hq` under keeper.lock; in daemon \
              mode `init` builds none (`builds_here`), every Hq-backed command answers \
              DAEMON_REFUSAL, and the window's fd table holds no file under hq/: \
              keeperd/tests/shell_e2e.rs `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "files_readonly_ipc.rs",
        store: HQ_REPLICA,
        why: "its tests build an `Hq` of their own over a temporary directory, as the embedded \
              app does; the window in daemon mode builds none: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
];

/// Shell code that reaches a `daemon` store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// The file, as handed to [`violations`].
    pub file: String,
    pub store: &'static str,
    /// What it names: the store's file name or one of its openers.
    pub token: String,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} names `{}`, which opens {}, a store keeperd owns",
            self.file, self.token, self.store
        )
    }
}

/// Every place in `shell_src` (`(file, source)` pairs of the shell crate,
/// the file relative to its `src/`) that names a store `stores` gives the
/// daemon, by its file name or one of its openers, outside comments, and
/// that [`EMBEDDED_ONLY`] does not allow.
#[must_use]
pub fn violations(stores: &[Store], shell_src: &[(String, String)]) -> Vec<Violation> {
    violations_with(stores, EMBEDDED_ONLY, shell_src)
}

/// [`violations`] under `allowed` instead of [`EMBEDDED_ONLY`].
#[must_use]
pub fn violations_with(
    stores: &[Store],
    allowed: &[Allowance],
    shell_src: &[(String, String)],
) -> Vec<Violation> {
    let mut found = Vec::new();
    for (file, source) in shell_src {
        let code = without_comments(source);
        for store in stores.iter().filter(|store| store.owner == Owner::Daemon) {
            // The launcher also takes the lock and talks to the socket.
            // Directories and varying names are checked by their openers.
            let name = store.path.rsplit('/').next().filter(|name| {
                name.contains('.') && !name.contains('*') && !matches!(store.kind, Lock | Socket)
            });
            let skip = allowed
                .iter()
                .any(|allowance| allowance.file == file && allowance.store == store.path);
            if skip {
                continue;
            }
            for token in name.into_iter().chain(store.openers.iter().copied()) {
                if names(&code, token) {
                    found.push(Violation {
                        file: file.clone(),
                        store: store.path,
                        token: token.to_owned(),
                    });
                }
            }
        }
    }
    found
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether `code` holds `token` as a whole name: no identifier character
/// right before or after it.
fn names(code: &str, token: &str) -> bool {
    let bytes = code.as_bytes();
    code.match_indices(token).any(|(at, _)| {
        let before = at.checked_sub(1).map(|i| bytes[i]);
        let after = bytes.get(at + token.len()).copied();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// `source` with its `//` and `/* */` comments blanked; string literals kept.
fn without_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let rest = &source[i..];
        if in_string {
            if rest.starts_with("\\\"") || rest.starts_with("\\\\") {
                out.push_str(&rest[..2]);
                i += 2;
                continue;
            }
            if rest.starts_with('"') {
                in_string = false;
            }
        } else if rest.starts_with("//") {
            let end = rest.find('\n').unwrap_or(rest.len());
            i += end;
            continue;
        } else if rest.starts_with("/*") {
            let end = rest.find("*/").map_or(rest.len(), |at| at + 2);
            out.push(' ');
            i += end;
            continue;
        } else if rest.starts_with("'\"'") {
            // A `'"'` char literal opens no string.
            out.push_str("'\"'");
            i += 3;
            continue;
        } else if rest.starts_with('"') {
            in_string = true;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
