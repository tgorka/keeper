//! The device identity file: one id per install, written once and never
//! rewritten (121.4). keeper-settings and keeper-sync both claim it through
//! [`claim_device_id`], so the two sides of a first launch end on one id.
//!
//! The file is never seen empty and never overwritten with a different id:
//! the id is written to a temporary file in the same directory and synced,
//! then `link()`ed into place. `link()` fails when the name exists, so the
//! first claimant wins and every other one reads and adopts its id.
//!
//! An older build created the file with `O_EXCL` and wrote the id after, so a
//! crash between the two left it empty. An empty file reads as absent and is
//! recovered through a second create-once name ([`RECOVERED_SUFFIX`]): the
//! first claimant to `link()` that name decides the id, and every claimant
//! then renames a copy of that id over the empty file. The rename is checked:
//! it runs only when the file read empty just before. The check and the
//! rename are not atomic, and that race is harmless: once the file is empty
//! the only writes it can see are these renames, and all of them carry the
//! one id the recovery name holds. That name is kept, so a claimant that read
//! the file empty long ago still adopts the same id. The race this does not
//! cover is an older build writing into the empty file at the same moment.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// File name inside the app's data directory holding this install's device id.
pub const DEVICE_ID_FILE: &str = "settings-device-id";

/// Suffix of the create-once name that settles which id replaces an empty
/// [`DEVICE_ID_FILE`]. Kept after the recovery.
pub const RECOVERED_SUFFIX: &str = ".recovered";

/// Rounds of read, then claim, before giving up. Each lost claim means another
/// claimant's id is now readable, so two rounds settle any first launch; the
/// rest absorb a file removed by hand while it is being claimed.
const ROUNDS: usize = 8;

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

/// The device id `data_dir`'s identity file holds, creating the file with
/// `candidate` when it has none. Returns `candidate` only when this call's id
/// is the one in the file; otherwise the id another claimant put there.
///
/// # Errors
///
/// `candidate` is blank or has surrounding whitespace; `data_dir` or the file
/// cannot be read, written or synced; or the file kept changing for
/// [`ROUNDS`] rounds.
pub fn claim_device_id(data_dir: &Path, candidate: &str) -> io::Result<String> {
    if candidate.is_empty() || candidate.trim() != candidate {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a device id is a non-blank token",
        ));
    }
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join(DEVICE_ID_FILE);
    let recovered = data_dir.join(format!("{DEVICE_ID_FILE}{RECOVERED_SUFFIX}"));
    for _ in 0..ROUNDS {
        match found(&path)? {
            Found::Holds(id) => return Ok(id),
            Found::Absent => {
                if publish(data_dir, candidate, &path, Place::Link)? {
                    return Ok(candidate.to_owned());
                }
            }
            Found::Empty => {
                let winner = match found(&recovered)? {
                    Found::Holds(id) => id,
                    Found::Absent | Found::Empty => {
                        if !publish(data_dir, candidate, &recovered, Place::Link)? {
                            continue;
                        }
                        candidate.to_owned()
                    }
                };
                // Checked again right before the rename; see the module doc
                // for why the gap between the two cannot change the id.
                if let Found::Holds(id) = found(&path)? {
                    return Ok(id);
                }
                publish(data_dir, &winner, &path, Place::Replace)?;
                return Ok(winner);
            }
        }
    }
    Err(io::Error::other(format!(
        "{} kept changing while it was claimed",
        path.display()
    )))
}

#[derive(Clone, Copy)]
enum Place {
    /// Create the name; `Ok(false)` when it already exists.
    Link,
    /// Replace whatever the name holds.
    Replace,
}

/// A temporary file removed when dropped (a no-op once renamed away).
struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Write `id` to a synced temporary file in `dir`, then put it at `target`.
fn publish(dir: &Path, id: &str, target: &Path, place: Place) -> io::Result<bool> {
    let temporary = loop {
        let n = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".{DEVICE_ID_FILE}.{}.{n}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let temporary = Temporary(path);
                file.write_all(id.as_bytes())?;
                file.sync_all()?;
                break temporary;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let placed = match place {
        Place::Link => match fs::hard_link(&temporary.0, target) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error),
        },
        Place::Replace => {
            fs::rename(&temporary.0, target)?;
            true
        }
    };
    drop(temporary);
    sync_dir(dir)?;
    Ok(placed)
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn the_first_claim_writes_and_later_claims_adopt_it() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(read_device_id(dir.path()).expect("read"), None);
        assert_eq!(claim_device_id(dir.path(), "01A").expect("claim"), "01A");
        assert_eq!(claim_device_id(dir.path(), "01B").expect("adopt"), "01A");
        assert_eq!(
            read_device_id(dir.path()).expect("read"),
            Some("01A".into())
        );
        assert_eq!(
            entries(dir.path()),
            [DEVICE_ID_FILE],
            "no temporary is left"
        );
    }

    #[test]
    fn an_empty_file_is_replaced_once_and_the_recovery_decides_later_claims() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(DEVICE_ID_FILE);
        fs::write(&path, b"").expect("empty file");
        assert_eq!(read_device_id(dir.path()).expect("read"), None);
        assert_eq!(claim_device_id(dir.path(), "01A").expect("recover"), "01A");
        assert_eq!(fs::read_to_string(&path).expect("file"), "01A");
        // A claimant that saw the file empty before the recovery still ends
        // on the recovered id, even if it found the file empty again.
        fs::write(&path, b"").expect("empty again");
        assert_eq!(claim_device_id(dir.path(), "01B").expect("adopt"), "01A");
        assert_eq!(fs::read_to_string(&path).expect("file"), "01A");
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
