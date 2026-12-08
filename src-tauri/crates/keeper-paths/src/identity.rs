//! The device identity file: one id per install, written once and never
//! rewritten (121.4). keeper-settings and keeper-sync both claim it through
//! [`claim_device_id`], so the two sides of a first launch end on one id.
//!
//! A claim holds an exclusive advisory lock on a sidecar ([`LOCK_FILE`]) for
//! its whole read-then-write, so claimants in any thread or process run one at
//! a time. Under the lock it reads the file; an id there is adopted. When the
//! file is absent or empty, the id is written to a temporary file in the same
//! directory, synced, renamed into place, and the directory is synced. The
//! file is therefore never seen empty by a claimant and never rewritten once
//! it holds an id. No hard link is made: Android forbids `link()` for apps.
//!
//! An older build created the file with `O_EXCL` and wrote the id after, so a
//! crash between the two left it empty; an empty file reads as absent. The
//! build before this one recovered an empty file through a create-once
//! [`LEGACY_RECOVERED`] name: when the file is empty and that name holds an
//! id, the id is adopted, and the name is removed once the file holds it.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;

/// File name inside the app's data directory holding this install's device id.
pub const DEVICE_ID_FILE: &str = "settings-device-id";

/// Sidecar whose exclusive lock serialises claims. Never removed: removing a
/// lock file while another claimant waits on it would let two claims run.
pub const LOCK_FILE: &str = "settings-device-id.lock";

/// The create-once recovery name the previous build left beside an empty
/// [`DEVICE_ID_FILE`].
const LEGACY_RECOVERED: &str = "settings-device-id.recovered";

/// The temporary the id is written to before it is renamed into place. One
/// fixed name: only the lock holder writes it, and a crash's leftover is
/// overwritten by the next claim.
const TEMPORARY: &str = ".settings-device-id.tmp";

enum Found {
    Absent,
    Empty,
    Holds(String),
}

fn found(path: &Path) -> io::Result<Found> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let id = text.trim();
            Ok(if id.is_empty() {
                Found::Empty
            } else {
                Found::Holds(id.to_owned())
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Found::Absent),
        Err(error) => Err(error),
    }
}

/// The device id `data_dir`'s identity file holds, or `None` when the file is
/// absent or empty (an empty file is what a crashed older build left).
///
/// # Errors
///
/// The file exists and cannot be read.
pub fn read_device_id(data_dir: &Path) -> io::Result<Option<String>> {
    Ok(match found(&data_dir.join(DEVICE_ID_FILE))? {
        Found::Holds(id) => Some(id),
        Found::Absent | Found::Empty => None,
    })
}

/// What [`claim_device_id`] settled on.
#[derive(Debug)]
pub struct Claimed {
    /// The id the identity file holds.
    pub id: String,
    /// Set when this call placed the id but syncing the directory failed:
    /// the id is in the file, and a power loss could still drop it. The
    /// caller logs it and keeps `id`; it is never a reason to use another id.
    pub unsynced: Option<io::Error>,
}

/// The device id `data_dir`'s identity file holds, creating the file with
/// `candidate` when it has none. The id is `candidate` only when this call put
/// it there; otherwise the id the file already held.
///
/// # Errors
///
/// `candidate` is blank or has surrounding whitespace, or `data_dir`, the
/// lock or the file cannot be read or written before the id is placed.
pub fn claim_device_id(data_dir: &Path, candidate: &str) -> io::Result<Claimed> {
    claim(&Std, data_dir, candidate)
}

/// The file operations a claim makes, a seam for tests. It has no `link`:
/// the claim must work where `link()` is forbidden (Android apps).
trait Disk {
    /// Open `path` (creating it) and hold an exclusive lock on it until the
    /// returned file is dropped.
    fn lock(&self, path: &Path) -> io::Result<fs::File>;
    fn read(&self, path: &Path) -> io::Result<Found>;
    /// Write `id` to `path`, replacing it, and sync it.
    fn write_synced(&self, path: &Path, id: &str) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove(&self, path: &Path) -> io::Result<()>;
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;
}

struct Std;

impl Disk for Std {
    fn lock(&self, path: &Path) -> io::Result<fs::File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.lock()?;
        Ok(file)
    }

    fn read(&self, path: &Path) -> io::Result<Found> {
        found(path)
    }

    fn write_synced(&self, path: &Path, id: &str) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        file.write_all(id.as_bytes())?;
        file.sync_all()
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    #[cfg(unix)]
    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        fs::File::open(dir)?.sync_all()
    }

    #[cfg(not(unix))]
    fn sync_dir(&self, _dir: &Path) -> io::Result<()> {
        Ok(())
    }
}

fn claim(disk: &impl Disk, data_dir: &Path, candidate: &str) -> io::Result<Claimed> {
    if candidate.is_empty() || candidate.trim() != candidate {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a device id is a non-blank token",
        ));
    }
    fs::create_dir_all(data_dir)?;
    let _lock = disk.lock(&data_dir.join(LOCK_FILE))?;
    let path = data_dir.join(DEVICE_ID_FILE);
    let recovered = data_dir.join(LEGACY_RECOVERED);
    let id = match disk.read(&path)? {
        Found::Holds(id) => {
            return Ok(Claimed { id, unsynced: None });
        }
        Found::Absent => candidate.to_owned(),
        Found::Empty => match disk.read(&recovered)? {
            Found::Holds(id) => id,
            Found::Absent | Found::Empty => candidate.to_owned(),
        },
    };
    let temporary = data_dir.join(TEMPORARY);
    disk.write_synced(&temporary, &id)?;
    disk.rename(&temporary, &path)?;
    // The id is placed: from here nothing may make the caller use another.
    // A recovery name left by the previous build is inert once the file
    // holds the id, so failing to remove it (or its absence) changes nothing.
    let _ = disk.remove(&recovered);
    let unsynced = disk.sync_dir(data_dir).err();
    Ok(Claimed { id, unsynced })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    /// The real disk, recording each operation and the name it touched, and
    /// optionally failing the directory sync.
    #[derive(Default)]
    struct Recording {
        ops: RefCell<Vec<String>>,
        fail_dir_sync: bool,
    }

    impl Recording {
        fn note(&self, op: &str, path: &Path) {
            let name = path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            self.ops.borrow_mut().push(format!("{op} {name}"));
        }

        fn ops(&self) -> Vec<String> {
            self.ops.borrow().clone()
        }
    }

    impl Disk for Recording {
        fn lock(&self, path: &Path) -> io::Result<fs::File> {
            self.note("lock", path);
            Std.lock(path)
        }
        fn read(&self, path: &Path) -> io::Result<Found> {
            self.note("read", path);
            Std.read(path)
        }
        fn write_synced(&self, path: &Path, id: &str) -> io::Result<()> {
            self.note("write+sync", path);
            Std.write_synced(path, id)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.note("rename", from);
            self.note("  to", to);
            Std.rename(from, to)
        }
        fn remove(&self, path: &Path) -> io::Result<()> {
            self.note("remove", path);
            Std.remove(path)
        }
        fn sync_dir(&self, dir: &Path) -> io::Result<()> {
            self.ops.borrow_mut().push("sync dir".into());
            if self.fail_dir_sync {
                return Err(io::Error::other("injected"));
            }
            Std.sync_dir(dir)
        }
    }

    const PLACE: [&str; 5] = [
        "write+sync .settings-device-id.tmp",
        "rename .settings-device-id.tmp",
        "  to settings-device-id",
        "remove settings-device-id.recovered",
        "sync dir",
    ];

    fn expect(reads: &[&str], placed: bool) -> Vec<String> {
        let mut ops = vec!["lock settings-device-id.lock".to_owned()];
        ops.extend(reads.iter().map(|name| format!("read {name}")));
        if placed {
            ops.extend(PLACE.iter().map(|&op| op.to_owned()));
        }
        ops
    }

    #[test]
    fn the_first_claim_writes_and_later_claims_adopt_it() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(read_device_id(dir.path()).expect("read"), None);
        assert_eq!(claim_device_id(dir.path(), "01A").expect("claim").id, "01A");
        assert_eq!(claim_device_id(dir.path(), "01B").expect("adopt").id, "01A");
        assert_eq!(
            read_device_id(dir.path()).expect("read"),
            Some("01A".into())
        );
        assert_eq!(
            entries(dir.path()),
            [DEVICE_ID_FILE, LOCK_FILE],
            "no temporary is left"
        );
    }

    /// Every claim runs under the lock and places the id by a synced write and
    /// a rename, then syncs the directory: the only operations it has are the
    /// seam's, and the seam has no link (Android forbids `link()` for apps).
    #[test]
    fn a_claim_locks_then_writes_renames_and_syncs_without_a_link() {
        let dir = tempfile::tempdir().expect("dir");
        let disk = Recording::default();
        assert_eq!(claim(&disk, dir.path(), "01A").expect("claim").id, "01A");
        assert_eq!(disk.ops(), expect(&["settings-device-id"], true));

        let disk = Recording::default();
        assert_eq!(claim(&disk, dir.path(), "01B").expect("adopt").id, "01A");
        assert_eq!(disk.ops(), expect(&["settings-device-id"], false));
    }

    #[test]
    fn an_empty_file_is_replaced_with_the_candidate() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(DEVICE_ID_FILE);
        fs::write(&path, b"").expect("empty file");
        assert_eq!(read_device_id(dir.path()).expect("read"), None);
        let disk = Recording::default();
        assert_eq!(claim(&disk, dir.path(), "01A").expect("recover").id, "01A");
        assert_eq!(
            disk.ops(),
            expect(
                &["settings-device-id", "settings-device-id.recovered"],
                true
            )
        );
        assert_eq!(fs::read_to_string(&path).expect("file"), "01A");
        assert_eq!(claim_device_id(dir.path(), "01B").expect("adopt").id, "01A");
    }

    /// The previous build recovered an empty file through a create-once
    /// name; a claim that finds the file still empty adopts that name's id
    /// and removes the name once the file holds it.
    #[test]
    fn an_empty_file_beside_a_previous_recovery_adopts_its_id() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(DEVICE_ID_FILE);
        fs::write(&path, b"").expect("empty file");
        fs::write(dir.path().join(LEGACY_RECOVERED), b"01OLD").expect("recovered");
        assert_eq!(
            claim_device_id(dir.path(), "01A").expect("adopt").id,
            "01OLD"
        );
        assert_eq!(fs::read_to_string(&path).expect("file"), "01OLD");
        assert_eq!(entries(dir.path()), [DEVICE_ID_FILE, LOCK_FILE]);
    }

    /// A failed directory sync after the id is placed is reported, never an
    /// error: an error would make keeper-sync keep a different id.
    #[test]
    fn a_failed_directory_sync_after_placing_still_returns_the_placed_id() {
        let dir = tempfile::tempdir().expect("dir");
        let disk = Recording {
            fail_dir_sync: true,
            ..Recording::default()
        };
        let claimed = claim(&disk, dir.path(), "01A").expect("placed");
        assert_eq!(claimed.id, "01A");
        assert!(claimed.unsynced.is_some());
        assert_eq!(
            read_device_id(dir.path()).expect("read"),
            Some("01A".into())
        );
    }

    #[test]
    fn a_blank_candidate_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        for blank in ["", " ", "01A\n"] {
            assert!(claim_device_id(dir.path(), blank).is_err(), "{blank:?}");
        }
        assert_eq!(entries(dir.path()), Vec::<String>::new());
    }
}
