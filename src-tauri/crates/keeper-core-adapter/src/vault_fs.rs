//! The vault IO a note write runs on the disk (socket rung C, fix round 1):
//! where a vault-relative path lands once every link on the way is followed,
//! and the two moves that never replace an entry that is already there.
//!
//! - Containment is keeper-paths' [`landing`] (AD-65): the lexical test, then
//!   the canonical landing of what exists, which must be under the vault's
//!   canonical root; a dangling link is refused. The landed names are then
//!   checked against keeper's, Obsidian's and git's folders (APFS folding), so
//!   a link inside the vault cannot alias one either.
//! - A source (a note to rename or trash) is reached through its contained
//!   parent and moved as the entry it is; a link is never followed.
//! - [`create_new`] and [`move_no_replace`] install the entry with
//!   [`rename_no_replace`]: `renameat2(RENAME_NOREPLACE)` on Linux and
//!   Android, `renameatx_np(RENAME_EXCL)` on a Mac or iPhone (rustix's safe
//!   `renameat_with`), a hard link and then the old name dropped where the
//!   file system has neither. Each refuses a taken name atomically (APFS's
//!   own name folding included): two callers racing for one name, one wins,
//!   the other is refused, no bytes are replaced.
//!
//! The shell's notes IO and the adapter's tests run these same functions.

use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use keeper_paths::names::same_entry_folded;
use keeper_paths::{landing, BrowseRefusal};

use crate::notes::VaultError;

/// keeper's, Obsidian's and git's own folders: never written by a note op.
pub const RESERVED_FOLDERS: [&str; 3] = [".keeper", ".obsidian", ".git"];

fn refused(rel: &str, why: &str) -> VaultError {
    VaultError::Refused(format!("{rel}: {why}"))
}

fn io_error(rel: &str, error: &std::io::Error) -> VaultError {
    match error.kind() {
        ErrorKind::NotFound => VaultError::NotFound,
        ErrorKind::AlreadyExists => refused(rel, "already there; nothing was replaced"),
        _ => VaultError::Unavailable(format!("{rel}: {error}")),
    }
}

fn is_reserved(name: &str) -> bool {
    RESERVED_FOLDERS
        .iter()
        .any(|reserved| same_entry_folded(name, reserved))
}

/// The canonical vault root and the landed, root-relative names of `rel`.
fn land(root: &Path, rel: &str) -> Result<(PathBuf, Vec<String>), VaultError> {
    let canonical_root = root
        .canonicalize()
        .map_err(|error| VaultError::Unavailable(format!("the vault: {error}")))?;
    let names = landing(root, rel).map_err(|refusal| match refusal {
        BrowseRefusal::Unreadable { reason } => VaultError::Unavailable(reason),
        _ => refused(rel, "not a path inside the vault"),
    })?;
    Ok((canonical_root, names))
}

fn join(root: PathBuf, names: &[String]) -> PathBuf {
    names.iter().fold(root, |path, name| path.join(name))
}

/// Where `rel` lands inside the vault at `root`, every link on the way
/// followed: refused when it lands outside, through a dangling link, or in
/// keeper's, Obsidian's or git's folder. What is not there yet is appended
/// by name.
pub fn landed(root: &Path, rel: &str) -> Result<PathBuf, VaultError> {
    let (canonical_root, names) = land(root, rel)?;
    if names.iter().any(|name| is_reserved(name)) {
        return Err(refused(rel, "keeper does not write there"));
    }
    Ok(join(canonical_root, &names))
}

/// The entry `rel` names, reached through its contained parent. The entry
/// itself is moved as it is — a rename never follows a link it moves, so a
/// link at `rel` moves as a link and its target is untouched.
pub fn existing_entry(root: &Path, rel: &str) -> Result<PathBuf, VaultError> {
    keeper_paths::plain_segments(rel).map_err(|_| refused(rel, "not a path inside the vault"))?;
    let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    if name.is_empty() || is_reserved(name) {
        return Err(refused(rel, "keeper does not write there"));
    }
    let path = landed(root, parent)?.join(name);
    std::fs::symlink_metadata(&path).map_err(|error| io_error(rel, &error))?;
    Ok(path)
}

/// The text of the file `rel` names inside the vault (a template): read only
/// where [`landed`] says it lands.
pub fn read_inside(root: &Path, rel: &str) -> Result<String, VaultError> {
    let path = landed(root, rel)?;
    std::fs::read_to_string(path).map_err(|error| io_error(rel, &error))
}

/// A temp name in `dir`, unique to this process and call.
fn temp_in(dir: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".keeper.{}.{n}.tmp", std::process::id()))
}

/// Make the missing folders of `path`'s parent and say where the parent is.
fn make_parent(rel: &str, path: &Path) -> Result<PathBuf, VaultError> {
    let parent = path
        .parent()
        .ok_or_else(|| refused(rel, "not a path inside the vault"))?;
    std::fs::create_dir_all(parent).map_err(|error| io_error(rel, &error))?;
    Ok(parent.to_path_buf())
}

/// Write `bytes` as the new file `rel` inside the vault: whole or not at all,
/// and only if nothing is at `rel` (`Refused` otherwise, the entry there
/// untouched). Returns where it was written.
pub fn create_new(root: &Path, rel: &str, bytes: &[u8]) -> Result<PathBuf, VaultError> {
    let path = landed(root, rel)?;
    let parent = make_parent(rel, &path)?;
    let temp = temp_in(&parent);
    let installed = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| rename_no_replace(&temp, &path));
    if installed.is_err() {
        // The temp name goes when the install did not take it.
        let _ = std::fs::remove_file(&temp);
    }
    installed.map_err(|error| io_error(rel, &error))?;
    Ok(path)
}

/// Move the regular file `from` to `to`, both inside the vault, only if
/// nothing is at `to` (`Refused` otherwise, both entries untouched).
/// Returns where it landed.
pub fn move_no_replace(root: &Path, from: &str, to: &str) -> Result<PathBuf, VaultError> {
    let source = existing_entry(root, from)?;
    let target = landed(root, to)?;
    install(&source, &target, to)
}

/// Give `source` the name `target` (refused if taken).
fn install(source: &Path, target: &Path, to: &str) -> Result<PathBuf, VaultError> {
    make_parent(to, target)?;
    rename_no_replace(source, target).map_err(|error| io_error(to, &error))?;
    Ok(target.to_path_buf())
}

/// Give the file at `from` the name `to` only where nothing has it, in one
/// step the kernel makes atomic; a name taken is `AlreadyExists` and its
/// file is left as it is. The same primitive as the sessions executor's
/// `publish_new` (keeper-agent).
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        use rustix::io::Errno;
        match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
            Ok(()) => return Ok(()),
            // This file system cannot rename without replacing.
            Err(errno) if [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP].contains(&errno) => {}
            Err(errno) => return Err(errno.into()),
        }
    }
    std::fs::hard_link(from, to)?;
    std::fs::remove_file(from)
}

/// Move the note `rel` to `.keeper/trash/<grave>/<rel>` inside the vault.
/// The trash folder must be the vault's own `.keeper/trash` (no link on the
/// way), and nothing is replaced there.
pub fn trash(root: &Path, rel: &str, grave: &str) -> Result<PathBuf, VaultError> {
    let source = existing_entry(root, rel)?;
    let dest = format!(".keeper/trash/{grave}/{rel}");
    let (canonical_root, names) = land(root, &dest)?;
    let asked: Vec<&str> = dest.split('/').collect();
    if names.len() != asked.len()
        || names
            .iter()
            .zip(&asked)
            .any(|(landed, asked)| landed != asked)
    {
        return Err(refused(rel, "the vault's trash folder is not keeper's own"));
    }
    install(&source, &join(canonical_root, &names), rel)
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::unix::fs::symlink;
    use std::sync::{Arc, Barrier};

    use super::*;

    fn vault() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("vault");
        let outside = parent.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.md"), "OUTSIDE").unwrap();
        (parent, root, outside)
    }

    fn assert_refused<T: std::fmt::Debug>(result: Result<T, VaultError>, what: &str) {
        match result {
            Err(VaultError::Refused(_)) => {}
            other => panic!("{what}: expected Refused, got {other:?}"),
        }
    }

    #[test]
    fn a_folder_link_out_of_the_vault_is_refused_for_every_write() {
        let (_p, root, outside) = vault();
        symlink(&outside, root.join("linked")).unwrap();
        std::fs::create_dir_all(root.join("a")).unwrap();
        symlink(&outside, root.join("a/mid")).unwrap();
        std::fs::write(root.join("note.md"), "N").unwrap();

        assert_refused(create_new(&root, "linked/new.md", b"x"), "dest link");
        assert_refused(create_new(&root, "a/mid/deeper/new.md", b"x"), "mid link");
        assert_refused(move_no_replace(&root, "note.md", "linked/n.md"), "rename");
        assert_refused(read_inside(&root, "linked/secret.md"), "template");
        assert!(root.join("note.md").exists());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
        assert_eq!(
            std::fs::read_to_string(outside.join("secret.md")).unwrap(),
            "OUTSIDE"
        );
    }

    #[test]
    fn a_file_link_or_a_dangling_link_is_never_followed() {
        let (_p, root, outside) = vault();
        symlink(outside.join("secret.md"), root.join("tpl.md")).unwrap();
        symlink(outside.join("absent.md"), root.join("dangling.md")).unwrap();

        assert_refused(read_inside(&root, "tpl.md"), "file link");
        assert_refused(create_new(&root, "dangling.md", b"x"), "dangling create");
        // Moved as links: the targets are neither read nor moved.
        move_no_replace(&root, "tpl.md", "moved.md").unwrap();
        assert!(std::fs::symlink_metadata(root.join("moved.md"))
            .unwrap()
            .file_type()
            .is_symlink());
        trash(&root, "dangling.md", "g1").unwrap();
        assert!(!root.join("dangling.md").exists());
        assert!(!outside.join("absent.md").exists());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
        assert_eq!(
            std::fs::read_to_string(outside.join("secret.md")).unwrap(),
            "OUTSIDE"
        );
    }

    #[test]
    fn a_parent_swapped_for_a_link_is_refused() {
        let (_p, root, outside) = vault();
        std::fs::write(outside.join("n.md"), "OUT").unwrap();
        symlink(&outside, root.join("sub")).unwrap();

        assert_refused(move_no_replace(&root, "sub/n.md", "n2.md"), "rename source");
        assert_refused(trash(&root, "sub/n.md", "g1"), "trash source");
        assert_eq!(
            std::fs::read_to_string(outside.join("n.md")).unwrap(),
            "OUT"
        );
        assert!(!root.join("n2.md").exists());
    }

    #[test]
    fn links_inside_the_vault_land_inside_and_aliases_of_reserved_folders_are_refused() {
        let (_p, root, _outside) = vault();
        std::fs::create_dir_all(root.join("real")).unwrap();
        symlink(root.join("real"), root.join("alias")).unwrap();
        std::fs::create_dir_all(root.join(".keeper")).unwrap();
        symlink(root.join(".keeper"), root.join("k")).unwrap();

        let made = create_new(&root, "alias/n.md", b"in").unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("real/n.md")).unwrap(),
            "in"
        );
        assert!(made.ends_with("real/n.md"));
        assert_refused(create_new(&root, "k/n.md", b"x"), "reserved alias");
        assert_refused(create_new(&root, ".KEEPER/n.md", b"x"), "folded reserved");
        assert_eq!(std::fs::read_dir(root.join(".keeper")).unwrap().count(), 0);
    }

    #[test]
    fn the_trash_destination_must_be_the_vault_s_own() {
        let (_p, root, outside) = vault();
        std::fs::write(root.join("n.md"), "N").unwrap();
        symlink(&outside, root.join(".keeper")).unwrap();

        assert_refused(trash(&root, "n.md", "g1"), "linked .keeper");
        assert_eq!(std::fs::read_to_string(root.join("n.md")).unwrap(), "N");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);

        std::fs::remove_file(root.join(".keeper")).unwrap();
        std::fs::create_dir_all(root.join(".keeper")).unwrap();
        symlink(&outside, root.join(".keeper/trash")).unwrap();
        assert_refused(trash(&root, "n.md", "g1"), "linked trash");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);

        std::fs::remove_file(root.join(".keeper/trash")).unwrap();
        let grave = trash(&root, "n.md", "g1").unwrap();
        assert!(!root.join("n.md").exists());
        assert_eq!(std::fs::read_to_string(grave).unwrap(), "N");
    }

    #[test]
    fn create_and_move_never_replace() {
        let (_p, root, _outside) = vault();
        std::fs::write(root.join("a.md"), "A").unwrap();
        std::fs::write(root.join("b.md"), "B").unwrap();

        assert_refused(create_new(&root, "a.md", b"new"), "create over");
        assert_refused(move_no_replace(&root, "b.md", "a.md"), "move over");
        assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), "A");
        assert_eq!(std::fs::read_to_string(root.join("b.md")).unwrap(), "B");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2, "no temp left");
    }

    #[test]
    fn racing_creates_of_one_name_keep_exactly_one_writer_s_bytes() {
        for _round in 0..20 {
            let (_p, root, _outside) = vault();
            let root = Arc::new(root);
            let racers = 8;
            let gate = Arc::new(Barrier::new(racers));
            let handles: Vec<_> = (0..racers)
                .map(|i| {
                    let root = Arc::clone(&root);
                    let gate = Arc::clone(&gate);
                    std::thread::spawn(move || {
                        gate.wait();
                        create_new(&root, "same.md", format!("writer {i}").as_bytes()).map(|_| i)
                    })
                })
                .collect();
            let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
            let winners: Vec<usize> = results.iter().filter_map(|r| r.clone().ok()).collect();
            assert_eq!(winners.len(), 1, "{results:?}");
            for result in &results {
                if let Err(error) = result {
                    assert!(matches!(error, VaultError::Refused(_)), "{error:?}");
                }
            }
            assert_eq!(
                std::fs::read_to_string(root.join("same.md")).unwrap(),
                format!("writer {}", winners[0])
            );
        }
    }

    #[test]
    fn racing_moves_onto_one_name_lose_no_note() {
        for _round in 0..20 {
            let (_p, root, _outside) = vault();
            let racers = 8;
            for i in 0..racers {
                std::fs::write(root.join(format!("src{i}.md")), format!("note {i}")).unwrap();
            }
            let root = Arc::new(root);
            let gate = Arc::new(Barrier::new(racers));
            let handles: Vec<_> = (0..racers)
                .map(|i| {
                    let root = Arc::clone(&root);
                    let gate = Arc::clone(&gate);
                    std::thread::spawn(move || {
                        gate.wait();
                        move_no_replace(&root, &format!("src{i}.md"), "dest.md").map(|_| i)
                    })
                })
                .collect();
            let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
            let winners: Vec<usize> = results.iter().filter_map(|r| r.clone().ok()).collect();
            assert_eq!(winners.len(), 1, "{results:?}");
            assert_eq!(
                std::fs::read_to_string(root.join("dest.md")).unwrap(),
                format!("note {}", winners[0])
            );
            for i in (0..racers).filter(|i| *i != winners[0]) {
                assert_eq!(
                    std::fs::read_to_string(root.join(format!("src{i}.md"))).unwrap(),
                    format!("note {i}"),
                    "loser {i} kept"
                );
            }
        }
    }
}
