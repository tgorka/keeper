//! Looking at a data directory without a key (D-118): vault files by name,
//! and the first bytes of a database when neither envelope nor latch settles
//! protection already.

use std::io::{ErrorKind, Read as _};
use std::path::Path;

use keeper_paths::protection::envelope_folder;

use crate::device::Device;

/// The files of the vault and the latch (vault format 64, 75, 82). None of
/// them is opened here; their names alone say that protection stands.
pub const PROTECTION_FILES: [&str; 4] =
    ["envelope", "envelope.previous", "latch", "latch.previous"];

/// The first 16 bytes of a plain SQLite 3 database.
const PLAIN: &[u8; 16] = b"SQLite format 3\0";

/// What a program without a key finds in a data directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// No vault file, no latch, and no closed database.
    Nothing,
    /// Something of protection stands here.
    Something,
    /// A folder or file could not be inspected; never taken for nothing.
    Unknown,
}

/// Pre-unlock protection standing for a data directory (D-118, E02-REQ-14,
/// INV-6, vault format §48 & §75).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectionStanding {
    /// Neither envelope, latch, previous file, nor closed store stands here (`INV-2`).
    Never,
    /// Protection stands with a present envelope; needs unlock before opening.
    Locked,
    /// Protection stands without a usable envelope, or an encrypted store/latch
    /// survived alone, or inspection failed; needs recovery and never falls back to plain.
    Recovery,
}

impl Standing {
    /// Looks at `device` without writing a byte and without disturbing any
    /// locks this process has on it. When envelope or latch already settles
    /// protection (or fails closed), no database file is opened.
    pub(crate) fn of(device: &Device) -> Self {
        let env = vault(&envelope_folder(&device.dir));
        if env == Self::Something {
            return Self::Something;
        }
        // Nobody can say where the latch is: nobody can say that there is none.
        let latch = device
            .latch()
            .map_or(Self::Unknown, |folder| vault(&folder));
        if latch == Self::Something {
            return Self::Something;
        }
        if env == Self::Unknown || latch == Self::Unknown {
            return Self::Unknown;
        }
        let (core, is_plain) = core_stores(device);
        if core == Self::Something {
            return core;
        }
        let mut answer = core;
        if device.scan_stores {
            match scan_stores(&device.dir, is_plain) {
                Self::Nothing => {}
                Self::Something => return Self::Something,
                Self::Unknown => answer = Self::Unknown,
            }
        }
        answer
    }
}

/// Inspects `device` read-only without opening any database that `device`
/// does not ask for, returning [`ProtectionStanding::Never`],
/// [`ProtectionStanding::Locked`], or [`ProtectionStanding::Recovery`].
///
/// Mirrors vault format §48 & §75/§82:
/// - `envelope=no, latch=no, previous=no, encrypted_store=no` -> `Never`
/// - `envelope=no` with latch, previous file, or any encrypted store -> `Recovery`; what is no SQLite
///   beside a plain core database is damaged and no such store (below)
/// - `envelope=yes, latch=no` -> `Locked` (unlock rewrites latch per §48)
/// - any unreadable/symlinked protection or latch folder/file, or unresolvable
///   latch path -> `Recovery` (never `Never`).
///
/// Where a core database is plain, another one that is not SQLite is damaged and not encrypted: where
/// protection stands without its files all of them are closed. It is for whoever opens it to say so,
/// and stops no other.
///
/// When envelope or latch already settles protection, no database file is probed.
#[must_use]
pub fn inspect(device: &Device) -> ProtectionStanding {
    let env_dir = envelope_folder(&device.dir);
    let env = inspect_folder(
        &env_dir,
        "envelope",
        &["envelope.previous", "latch", "latch.previous"],
    );
    let latch = match device.latch() {
        Ok(folder) => inspect_folder(
            &folder,
            "latch",
            &["latch.previous", "envelope", "envelope.previous"],
        ),
        Err(_) => FolderSeen::Error,
    };
    let (env_primary, env_other) = match env {
        FolderSeen::Error => return ProtectionStanding::Recovery,
        FolderSeen::Clear { primary, other } => (primary, other),
    };
    let (latch_primary, latch_other) = match latch {
        FolderSeen::Error => return ProtectionStanding::Recovery,
        FolderSeen::Clear { primary, other } => (primary, other),
    };
    if env_primary {
        return ProtectionStanding::Locked;
    }
    if latch_primary || env_other || latch_other {
        return ProtectionStanding::Recovery;
    }
    // Neither envelope, latch, nor previous files stand: probe core stores and
    // (when requested) the full encrypted-store inventory.
    let (core, is_plain) = core_stores(device);
    if core != Standing::Nothing {
        return ProtectionStanding::Recovery;
    }
    if device.scan_stores && scan_stores(&device.dir, is_plain) != Standing::Nothing {
        return ProtectionStanding::Recovery;
    }
    ProtectionStanding::Never
}

/// What the core databases of `device` say, and whether one of them stands there as plain SQLite and
/// none says anything else. Each is looked at once.
fn core_stores(device: &Device) -> (Standing, bool) {
    let (mut answer, mut is_plain) = (Standing::Nothing, false);
    for name in device.core {
        match header(&device.dir.join(name)) {
            Header::Nothing => {}
            Header::Plain => is_plain = true,
            Header::Other => return (Standing::Something, false),
            Header::Unknown => answer = Standing::Unknown,
        }
    }
    (answer, is_plain && answer == Standing::Nothing)
}

enum FolderSeen {
    Clear { primary: bool, other: bool },
    Error,
}

/// Inspects `folder` without following symlinks: `primary` must be a regular
/// file if present; any symlink/non-directory for `folder` or non-regular file
/// / I/O error for `primary` or `others` fails closed as [`FolderSeen::Error`].
fn inspect_folder(folder: &Path, primary: &str, others: &[&str]) -> FolderSeen {
    match std::fs::symlink_metadata(folder) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return FolderSeen::Error,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return FolderSeen::Clear {
                primary: false,
                other: false,
            };
        }
        Err(_) => return FolderSeen::Error,
    }
    let primary_present = match std::fs::symlink_metadata(folder.join(primary)) {
        Ok(meta) if meta.file_type().is_file() => true,
        Ok(_) => return FolderSeen::Error,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(_) => return FolderSeen::Error,
    };
    let mut other_present = false;
    for name in others {
        match std::fs::symlink_metadata(folder.join(name)) {
            Ok(_) => other_present = true,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return FolderSeen::Error,
        }
    }
    FolderSeen::Clear {
        primary: primary_present,
        other: other_present,
    }
}

fn vault(folder: &Path) -> Standing {
    match std::fs::symlink_metadata(folder) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Standing::Unknown,
        Err(error) if error.kind() == ErrorKind::NotFound => return Standing::Nothing,
        Err(_) => return Standing::Unknown,
    }
    for name in PROTECTION_FILES {
        match std::fs::symlink_metadata(folder.join(name)) {
            Ok(_) => return Standing::Something,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Standing::Unknown,
        }
    }
    Standing::Nothing
}

/// Root-level encrypted SQLite databases declared in `keeper-daemon::manifest::STORES`
/// (`Close::Database`). Keeping root scanning to these exact names avoids treating
/// unrelated standalone CLI files (such as an unreadable `--home` `<org>.sqlite` in
/// `keeper-cli serve`) as a protected installation while catching every app root DB
/// and every `*.kseal` file.
const ROOT_DATABASES: &[&str] = &["keeper.db", "archive.db", "sync.db"];

fn is_db_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && matches!(
            ext,
            "db" | "sqlite" | "sqlite3" | "search" | "graph-queue" | "prev-context"
        )
}

fn is_sealed_name(name: &str) -> bool {
    name.len() > ".kseal".len() && name.ends_with(".kseal")
}

/// Inspects known store roots under `dir` for any surviving encrypted SQLite
/// database or `.kseal` sealed file (AD-9, vault format §48 row 2, INV-6),
/// resolving a symlink alias on `dir` itself (matching `keeper-paths::protection::real`)
/// while never following symlinks for entries inside `dir` and without walking
/// WebView/user-body folders. On a device that `is_plain` a database that is not SQLite is damaged,
/// and says nothing of protection.
fn scan_stores(dir: &Path, is_plain: bool) -> Standing {
    let root = match keeper_paths::protection::real(dir) {
        Ok(root) => root,
        Err(_) => return Standing::Unknown,
    };
    match std::fs::symlink_metadata(&root) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Standing::Unknown,
        Err(error) if error.kind() == ErrorKind::NotFound => return Standing::Nothing,
        Err(_) => return Standing::Unknown,
    }
    let mut unknown = false;
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Standing::Unknown;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            unknown = true;
            continue;
        };
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if is_sealed_name(name) {
            match sealed_file(&path) {
                Standing::Nothing => {}
                Standing::Something => return Standing::Something,
                Standing::Unknown => unknown = true,
            }
        } else if ROOT_DATABASES.contains(&name) {
            match database(&path) {
                Standing::Nothing => {}
                Standing::Something if is_plain => {}
                Standing::Something => return Standing::Something,
                Standing::Unknown => unknown = true,
            }
        }
    }
    // Known subtrees holding Close::Database and Close::Sealed stores.
    // Depth for `hq/` covers `hq/servers/<server>/<domain>/<actor>.files/{live-drafts,plans}/*.kseal`.
    let subtrees: &[(&str, usize, bool, SubtreeKind)] = &[
        ("wire", 1, true, SubtreeKind::Plain),
        ("a2ui", 1, true, SubtreeKind::Plain),
        ("hq", 8, true, SubtreeKind::Hq),
        ("accounts", 4, true, SubtreeKind::Plain),
        ("agents", 4, true, SubtreeKind::Plain),
        ("companion", 3, false, SubtreeKind::Companion),
        ("unsaved-files", 3, false, SubtreeKind::Plain),
        ("unfinished-recordings", 3, false, SubtreeKind::Plain),
        ("device-source", 3, false, SubtreeKind::DeviceSource),
    ];
    for &(sub, max_depth, check_dbs, kind) in subtrees {
        let seen = Databases {
            check_dbs,
            is_plain,
        };
        match scan_subtree(&root.join(sub), max_depth, seen, kind, true) {
            Standing::Nothing => {}
            Standing::Something => return Standing::Something,
            Standing::Unknown => unknown = true,
        }
    }
    if unknown {
        Standing::Unknown
    } else {
        Standing::Nothing
    }
}

/// Whether the databases of a subtree are looked at, and on what device.
#[derive(Clone, Copy)]
struct Databases {
    check_dbs: bool,
    is_plain: bool,
}

#[derive(Clone, Copy)]
enum SubtreeKind {
    Plain,
    /// `hq/`: skip `cache` only directly inside a `*.files` parent; skip `*.projection` and `*.days`.
    Hq,
    /// `companion/`: skip top-level `window/` (WebView) only.
    Companion,
    /// `device-source/`: skip top-level `program/` (external bodies) only.
    DeviceSource,
}

fn should_skip_subdir(parent: &Path, name: &str, kind: SubtreeKind, at_top: bool) -> bool {
    match kind {
        SubtreeKind::Plain => false,
        SubtreeKind::Companion => at_top && name == "window",
        SubtreeKind::DeviceSource => at_top && name == "program",
        SubtreeKind::Hq => {
            if name.ends_with(".projection") || name.ends_with(".days") {
                return true;
            }
            // Only skip `hq/servers/<server>/<domain>/<actor>.files/cache/`,
            // never a domain named `cache`, `window`, or `program`.
            name == "cache"
                && parent
                    .file_name()
                    .and_then(|parent| parent.to_str())
                    .is_some_and(|parent| parent.ends_with(".files"))
        }
    }
}

fn scan_subtree(
    dir: &Path,
    depth_left: usize,
    databases: Databases,
    kind: SubtreeKind,
    at_top: bool,
) -> Standing {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Standing::Unknown,
        Err(error) if error.kind() == ErrorKind::NotFound => return Standing::Nothing,
        Err(_) => return Standing::Unknown,
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Standing::Unknown;
    };
    let mut unknown = false;
    for entry in entries {
        let Ok(entry) = entry else {
            unknown = true;
            continue;
        };
        let path = entry.path();
        let name_os = entry.file_name();
        let name = name_os.to_str().unwrap_or("");
        if is_sealed_name(name) {
            match sealed_file(&path) {
                Standing::Nothing => {}
                Standing::Something => return Standing::Something,
                Standing::Unknown => unknown = true,
            }
            continue;
        }
        if databases.check_dbs && is_db_name(name) {
            match database(&path) {
                Standing::Nothing => {}
                Standing::Something if databases.is_plain => {}
                Standing::Something => return Standing::Something,
                Standing::Unknown => unknown = true,
            }
            continue;
        }
        if depth_left > 1 {
            if should_skip_subdir(dir, name, kind, at_top) {
                continue;
            }
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_dir() => {
                    match scan_subtree(&path, depth_left - 1, databases, kind, false) {
                        Standing::Nothing => {}
                        Standing::Something => return Standing::Something,
                        Standing::Unknown => unknown = true,
                    }
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(_) => unknown = true,
            }
        }
    }
    if unknown {
        Standing::Unknown
    } else {
        Standing::Nothing
    }
}

/// Safe non-blocking probe of a `.kseal` file: never follows symlinks and
/// never blocks on a FIFO.
#[cfg(unix)]
fn sealed_file(path: &Path) -> Standing {
    use rustix::fs::{fstat, open, FileType, Mode, OFlags};
    use rustix::io::Errno;

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    match open(path, flags, Mode::empty()) {
        Ok(fd) => match fstat(&fd) {
            Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile => {
                Standing::Something
            }
            _ => Standing::Unknown,
        },
        Err(Errno::NOENT) => match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Standing::Nothing,
            _ => Standing::Unknown,
        },
        Err(_) => Standing::Unknown,
    }
}

#[cfg(not(unix))]
fn sealed_file(path: &Path) -> Standing {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => Standing::Something,
        Ok(_) => Standing::Unknown,
        Err(error) if error.kind() == ErrorKind::NotFound => Standing::Nothing,
        Err(_) => Standing::Unknown,
    }
}

/// How a database begins.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Header {
    /// Not there, or not begun yet.
    Nothing,
    Plain,
    /// Closed, or damaged.
    Other,
    Unknown,
}

/// What the database at `path` says of protection by itself.
fn database(path: &Path) -> Standing {
    match header(path) {
        Header::Nothing | Header::Plain => Standing::Nothing,
        Header::Other => Standing::Something,
        Header::Unknown => Standing::Unknown,
    }
}

/// Safe non-blocking database header probe (`O_NOFOLLOW | O_NONBLOCK` on Unix):
/// never follows symlinks, never blocks on a FIFO, and treats dangling
/// symlinks, directories, FIFOs, and unreadable entries as `Header::Unknown`.
///
/// A regular file shorter than 16 bytes is no sign of encryption: plain SQLite
/// creates an empty file and populates it later.
#[cfg(unix)]
fn header(path: &Path) -> Header {
    use rustix::fs::{fstat, open, FileType, Mode, OFlags};
    use rustix::io::Errno;

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match open(path, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => {
            return match std::fs::symlink_metadata(path) {
                Err(error) if error.kind() == ErrorKind::NotFound => Header::Nothing,
                _ => Header::Unknown,
            };
        }
        Err(_) => return Header::Unknown,
    };
    let Ok(st) = fstat(&fd) else {
        return Header::Unknown;
    };
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Header::Unknown;
    }
    if st.st_size < 16 {
        return Header::Nothing;
    }
    let mut file = std::fs::File::from(fd);
    let mut head = [0_u8; 16];
    match file.read_exact(&mut head) {
        Ok(()) if &head == PLAIN => Header::Plain,
        // Closed, or damaged: nothing is made anew over either.
        Ok(()) => Header::Other,
        Err(_) => Header::Unknown,
    }
}

#[cfg(not(unix))]
fn header(path: &Path) -> Header {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => {
            if meta.len() < 16 {
                return Header::Nothing;
            }
        }
        Ok(_) => return Header::Unknown,
        Err(error) if error.kind() == ErrorKind::NotFound => return Header::Nothing,
        Err(_) => return Header::Unknown,
    }
    let mut head = [0_u8; 16];
    let read = std::fs::File::open(path).and_then(|mut file| {
        if file.metadata()?.len() < 16 {
            return Ok(false);
        }
        file.read_exact(&mut head).map(|()| true)
    });
    match read {
        Ok(false) => Header::Nothing,
        Ok(true) if &head == PLAIN => Header::Plain,
        Ok(true) => Header::Other,
        Err(error) if error.kind() == ErrorKind::NotFound => Header::Nothing,
        Err(_) => Header::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_distinguishes_never_locked_and_recovery() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        std::fs::create_dir(&data).expect("data");
        let device = Device::new(&data, &["keeper.db"]);

        // Neither envelope, latch, nor encrypted DB -> Never.
        assert_eq!(inspect(&device), ProtectionStanding::Never);

        // Plain SQLite header -> still Never.
        let mut plain = Vec::from(PLAIN);
        plain.extend_from_slice(&[0_u8; 32]);
        std::fs::write(data.join("keeper.db"), &plain).expect("plain db");
        assert_eq!(inspect(&device), ProtectionStanding::Never);

        // Non-plain core DB with no envelope or latch -> Recovery.
        std::fs::write(data.join("keeper.db"), [0x5a_u8; 64]).expect("encrypted db");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);

        // Envelope present, latch absent -> Locked (§48 row 4).
        let env_dir = envelope_folder(&data);
        std::fs::create_dir(&env_dir).expect("protection");
        std::fs::write(env_dir.join("envelope"), b"KENV").expect("envelope");
        assert_eq!(inspect(&device), ProtectionStanding::Locked);

        // Envelope + latch present -> Locked.
        let latch_dir = device.latch().expect("latch path");
        std::fs::create_dir(&latch_dir).expect("latch dir");
        std::fs::write(latch_dir.join("latch"), b"KLAT").expect("latch");
        assert_eq!(inspect(&device), ProtectionStanding::Locked);

        // Envelope removed while latch remains -> Recovery.
        std::fs::remove_file(env_dir.join("envelope")).expect("rm envelope");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);

        // Missing data dir with surviving latch -> Recovery.
        std::fs::remove_dir_all(&data).expect("rm data");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);
    }

    #[test]
    fn store_scan_detects_non_core_encrypted_stores_and_kseal() {
        let mut plain = Vec::from(PLAIN);
        plain.extend_from_slice(&[0_u8; 32]);

        let cases: &[(&str, &[u8], ProtectionStanding)] = &[
            ("a2ui/a2ui.db", &[0x5a; 64], ProtectionStanding::Recovery),
            ("archive.db", &[0x5a; 64], ProtectionStanding::Recovery),
            (
                "hq/servers/s/d/ana.sqlite",
                &[0x5a; 64],
                ProtectionStanding::Recovery,
            ),
            // B2: domain names `cache`, `window`, `program` under `hq/servers/<server>/`
            // must never be excluded by non-store folder skips.
            (
                "hq/servers/s/cache/ana.sqlite",
                &[0x5a; 64],
                ProtectionStanding::Recovery,
            ),
            (
                "hq/servers/s/window/ana.sqlite",
                &[0x5a; 64],
                ProtectionStanding::Recovery,
            ),
            (
                "hq/servers/s/program/ana.sqlite",
                &[0x5a; 64],
                ProtectionStanding::Recovery,
            ),
            // B2: deep `.kseal` stores declared in `manifest.rs` under `*.files/`.
            (
                "hq/servers/s/d/drive.files/live-drafts/x.kseal",
                b"KSEA\x01draft",
                ProtectionStanding::Recovery,
            ),
            (
                "hq/servers/s/d/drive.files/plans/x.kseal",
                b"KSEA\x01plan",
                ProtectionStanding::Recovery,
            ),
            (
                "accounts/one/sdk/matrix-sdk-crypto.sqlite3",
                &[0x5a; 64],
                ProtectionStanding::Recovery,
            ),
            ("wire/state.db", &[0x5a; 64], ProtectionStanding::Recovery),
            (
                "companion/told.kseal",
                b"KSEA\x01payload",
                ProtectionStanding::Recovery,
            ),
            // Plain SQLite and WebView HSTS DB stay Never.
            ("a2ui/a2ui.db", &plain, ProtectionStanding::Never),
            (
                "hsts-storage.sqlite",
                &[0x5a; 64],
                ProtectionStanding::Never,
            ),
        ];

        for (rel, bytes, expected) in cases {
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            let target = data.join(rel);
            std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
            std::fs::write(&target, bytes).expect("write");
            let device = Device::new(&data, &[]).with_store_scan();
            assert_eq!(inspect(&device), *expected, "case {rel}");
        }
    }

    #[test]
    fn a_damaged_store_beside_a_plain_core_is_no_encrypted_one() {
        let mut plain = Vec::from(PLAIN);
        plain.extend_from_slice(&[0_u8; 32]);
        let closed = [0x5a_u8; 64];
        // What a sudden stop leaves of a file whose first page never reached the disk.
        let zeros = [0_u8; 4096];
        const CORE: &[&str] = &["keeper.db", "wire/state.db"];
        let standing = |files: &[(&str, &[u8])]| {
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            for (rel, bytes) in files {
                let target = data.join(rel);
                std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
                std::fs::write(&target, bytes).expect("write");
            }
            let device = Device::new(&data, CORE).with_store_scan();
            let told = Standing::of(&device);
            let inspected = inspect(&device);
            assert_eq!(
                told == Standing::Nothing,
                inspected == ProtectionStanding::Never
            );
            inspected
        };
        let stores = [
            "a2ui/a2ui.db",
            "archive.db",
            "sync.db",
            "hq/servers/s/d/ana.sqlite",
            "hq/servers/s/d/ana.search",
            "accounts/one/sdk/matrix-sdk-crypto.sqlite3",
        ];
        for store in stores {
            for bytes in [&closed[..], &zeros[..]] {
                for core in CORE {
                    let beside = standing(&[(core, &plain), (store, bytes)]);
                    assert_eq!(beside, ProtectionStanding::Never, "{store} beside {core}");
                }
                // One core store plain, the other only just made.
                let begun = standing(&[
                    ("keeper.db", &plain),
                    ("wire/state.db", b""),
                    (store, bytes),
                ]);
                assert_eq!(begun, ProtectionStanding::Never, "{store}");
                // Nothing says what this device is: no core store, one that keeper only just made,
                // or one that is no SQLite itself.
                let unsure: [&[(&str, &[u8])]; 4] = [
                    &[],
                    &[("keeper.db", b"")],
                    &[("keeper.db", &PLAIN[..15])],
                    &[("keeper.db", &closed)],
                ];
                for core in unsure {
                    let mut files = vec![(store, bytes)];
                    files.extend_from_slice(core);
                    assert_eq!(standing(&files), ProtectionStanding::Recovery, "{store}");
                }
            }
        }
        // One core store plain and the other not: half of a device is no plain one.
        let torn = standing(&[("keeper.db", &plain), ("wire/state.db", &closed)]);
        assert_eq!(torn, ProtectionStanding::Recovery);
        // A sealed file is made by protection alone, and so are its own files.
        let sealed = standing(&[("keeper.db", &plain), ("companion/told.kseal", b"KSEA")]);
        assert_eq!(sealed, ProtectionStanding::Recovery);
    }

    /// A link where a store should be cannot be looked into, on a plain device as on any.
    #[cfg(unix)]
    #[test]
    fn a_link_for_a_store_is_not_passed_by_beside_a_plain_core() {
        let mut plain = Vec::from(PLAIN);
        plain.extend_from_slice(&[0_u8; 32]);
        for link in ["archive.db", "a2ui/a2ui.db", "wire/state.db"] {
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            let link = data.join(link);
            std::fs::create_dir_all(link.parent().expect("parent")).expect("mkdir");
            std::fs::write(data.join("keeper.db"), &plain).expect("plain core");
            std::fs::create_dir_all(data.join("hq")).expect("mkdir");
            std::fs::write(data.join("hq/ana.sqlite"), [0_u8; 64]).expect("damaged");
            std::os::unix::fs::symlink(data.join("keeper.db"), &link).expect("a link");
            let device = Device::new(&data, &["keeper.db", "wire/state.db"]).with_store_scan();
            assert_eq!(inspect(&device), ProtectionStanding::Recovery, "{link:?}");
            assert_ne!(Standing::of(&device), Standing::Nothing, "{link:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn inspect_fails_closed_on_symlinked_or_non_regular_entries() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        std::fs::create_dir(&data).expect("data");
        let device = Device::new(&data, &[]);

        let env_dir = envelope_folder(&data);
        std::fs::create_dir(&env_dir).expect("protection");
        std::fs::create_dir(env_dir.join("envelope")).expect("dir as envelope");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);

        std::fs::remove_dir(env_dir.join("envelope")).expect("rm");
        std::fs::write(env_dir.join("envelope"), b"KENV").expect("regular envelope");
        let latch_dir = device.latch().expect("latch");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("elsewhere");
        symlink(&elsewhere, &latch_dir).expect("symlink latch dir");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);
    }

    #[cfg(unix)]
    #[test]
    fn database_probe_never_follows_symlinks_or_blocks_on_fifo_and_short_circuits_on_envelope() {
        use std::os::unix::fs::symlink;
        use std::sync::mpsc;
        use std::time::Duration;

        let run_bounded = |f: Box<dyn FnOnce() -> ProtectionStanding + Send>| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(f());
            });
            rx.recv_timeout(Duration::from_secs(2))
                .expect("probe must not block")
        };

        // 1. Dangling symlink at core DB path -> Recovery (never treated as missing).
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            std::fs::create_dir(&data).expect("data");
            symlink(dir.path().join("missing.db"), data.join("keeper.db")).expect("symlink");
            let d = Device::new(&data, &["keeper.db"]);
            assert_eq!(
                run_bounded(Box::new(move || inspect(&d))),
                ProtectionStanding::Recovery
            );
        }

        // 2. Symlink to a plain SQLite DB -> Recovery (never followed).
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            std::fs::create_dir(&data).expect("data");
            let outside = dir.path().join("outside.db");
            let mut plain = Vec::from(PLAIN);
            plain.extend_from_slice(&[0_u8; 32]);
            std::fs::write(&outside, &plain).expect("plain");
            symlink(&outside, data.join("keeper.db")).expect("symlink");
            let d = Device::new(&data, &["keeper.db"]);
            assert_eq!(
                run_bounded(Box::new(move || inspect(&d))),
                ProtectionStanding::Recovery
            );
        }

        // 3. Directory at core DB path -> Recovery.
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            std::fs::create_dir_all(data.join("keeper.db")).expect("dir as db");
            let d = Device::new(&data, &["keeper.db"]);
            assert_eq!(
                run_bounded(Box::new(move || inspect(&d))),
                ProtectionStanding::Recovery
            );
        }

        // 4. FIFO at core DB path -> Recovery without blocking; and when an
        // envelope is present, short-circuits to Locked without probing the FIFO.
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            std::fs::create_dir(&data).expect("data");
            let fifo = data.join("keeper.db");
            let made = std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .expect("mkfifo runs");
            assert!(made.success(), "mkfifo failed");

            let d = Device::new(&data, &["keeper.db"]);
            assert_eq!(
                run_bounded(Box::new(move || inspect(&d))),
                ProtectionStanding::Recovery
            );
            assert_eq!(
                Standing::of(&Device::new(&data, &["keeper.db"])),
                Standing::Unknown
            );

            // With envelope present, short-circuits to Locked before probing DBs.
            let env_dir = envelope_folder(&data);
            std::fs::create_dir(&env_dir).expect("protection");
            std::fs::write(env_dir.join("envelope"), b"KENV").expect("envelope");
            let d2 = Device::new(&data, &["keeper.db"]);
            assert_eq!(
                run_bounded(Box::new(move || inspect(&d2))),
                ProtectionStanding::Locked
            );
        }
    }

    /// INV-2: a symlink alias pointing to an unprotected data directory root is
    /// resolved once (matching `keeper-paths::protection::real`) and returns
    /// `Never`, while a symlinked database inside that directory still fails
    /// closed as `Recovery`.
    #[cfg(unix)]
    #[test]
    fn root_symlink_alias_on_plain_install_is_never_while_inner_symlink_is_recovery() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let real_data = dir.path().join("real-data");
        std::fs::create_dir_all(real_data.join("a2ui")).expect("mkdir");
        let mut plain = Vec::from(PLAIN);
        plain.extend_from_slice(&[0_u8; 32]);
        std::fs::write(real_data.join("keeper.db"), &plain).expect("plain keeper.db");
        std::fs::write(real_data.join("a2ui/a2ui.db"), &plain).expect("plain a2ui.db");

        let alias = dir.path().join("alias-data");
        symlink(&real_data, &alias).expect("root symlink");
        let device = Device::new(&alias, &["keeper.db"]).with_store_scan();
        assert_eq!(inspect(&device), ProtectionStanding::Never);
        assert_eq!(Standing::of(&device), Standing::Nothing);

        // Symlinked DB *inside* the aliased root still fails closed.
        let outside = dir.path().join("outside.db");
        std::fs::write(&outside, &plain).expect("outside db");
        symlink(&outside, real_data.join("archive.db")).expect("inner symlink");
        assert_eq!(inspect(&device), ProtectionStanding::Recovery);
        assert_eq!(Standing::of(&device), Standing::Unknown);
    }
}
