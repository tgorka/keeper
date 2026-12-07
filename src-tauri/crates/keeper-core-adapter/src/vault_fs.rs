//! The vault IO a note write runs on the disk (socket rung C, fix rounds 1
//! to 3): every read, create, rename and trash bound to the folders it
//! opened, never to a path resolved again afterwards.
//!
//! - The vault's root is opened once; each folder below it is opened from
//!   its parent's descriptor with `O_DIRECTORY | O_NOFOLLOW`, and a folder
//!   swapped for a link after it was opened is never reached: the create,
//!   read, rename or unlink that follows is an `*at` call on the
//!   descriptors already held. Every name is checked lexically
//!   (keeper-paths' [`plain_segments`], AD-65) and against keeper's,
//!   Obsidian's and git's folders (APFS folding).
//! - A folder link on the way is followed only when its target stays in
//!   the vault (owner's ruling, fix round 3): resolved component by
//!   component on the disk, from the descriptors already opened, never
//!   through a path (fix round 4, R6). A link's target is spliced in front
//!   of the names still to walk; its `..` returns to the folder the walk
//!   opened before (POSIX: after the link before it is resolved), never
//!   above the root. A link out, a dangling one, a loop or one into
//!   keeper's, Obsidian's or git's folder is refused, wherever it stands
//!   in the target. `Walk::enter` alone decides it.
//! - A source (a note to rename or trash) is moved as the entry it is; a
//!   link at the note itself moves as a link, its target untouched.
//! - A rename never replaces: `renameat2(RENAME_NOREPLACE)` on Linux and
//!   Android, `renameatx_np(RENAME_EXCL)` on a Mac or iPhone (rustix's safe
//!   `renameat_with`). Where the file system has neither, a move or trash is
//!   refused (`unsupported_filesystem`) rather than copied, linked or
//!   unlinked by hand (fix round 2, R3). A new note's private temp file may
//!   still take its name by a hard link there, which refuses a taken name
//!   just as atomically; no person's note is ever unlinked by it.
//! - A new note's temp file has a name nobody can guess, taken only where
//!   nothing has it (`O_EXCL`, another name tried when taken). Its name is
//!   published, and removed after a failure, only while it is still the
//!   file this call made (same device and inode as the descriptor held):
//!   a crash's leftover or another editor's file at that name is never
//!   unlinked (fix round 3, R4). This holds against ordinary editors, not
//!   against a hostile writer of the same user swapping the temp between
//!   the check and the rename or unlink: no portable call unlinks by
//!   descriptor.
//! - Listing a folder (the names a new note's name must avoid) reads the
//!   folder opened the same way, never a path (fix round 3, R5).
//! - A file link (a template) is not followed.
//! - Elsewhere (no descriptor-relative calls) every write is refused as
//!   `unsupported_filesystem`.
//!
//! keeper-agent's sessions `Folder` walks the same way but is private to it
//! and has no make, read or cross-folder rename; keeper-paths holds no
//! descriptor code.
//!
//! The shell's notes IO and the adapter's tests run these same functions.

use std::ffi::{OsStr, OsString};
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use keeper_paths::names::same_entry_folded;
use keeper_paths::plain_segments;

use crate::notes::VaultError;

use dir::Dir;

/// keeper's, Obsidian's and git's own folders: never written by a note op.
pub const RESERVED_FOLDERS: [&str; 3] = [".keeper", ".obsidian", ".git"];

/// What a refused move says where the file system cannot rename without
/// replacing.
pub const UNSUPPORTED_FILESYSTEM: &str = "unsupported_filesystem";

fn refused(rel: &str, why: &str) -> VaultError {
    VaultError::Refused(format!("{rel}: {why}"))
}

fn unsupported() -> std::io::Error {
    std::io::Error::new(ErrorKind::Unsupported, UNSUPPORTED_FILESYSTEM)
}

/// A link met where a folder or a file is opened without following one.
fn is_link_on_the_way(error: &std::io::Error) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    if rustix::io::Errno::from_io_error(error) == Some(rustix::io::Errno::LOOP) {
        return true;
    }
    error.kind() == ErrorKind::NotADirectory
}

fn io_error(rel: &str, error: &std::io::Error) -> VaultError {
    match error.kind() {
        ErrorKind::NotFound => VaultError::NotFound,
        ErrorKind::AlreadyExists => refused(rel, ALREADY_THERE),
        ErrorKind::Unsupported => refused(
            rel,
            "unsupported_filesystem: this file system cannot move a note without risking \
             another; nothing was moved",
        ),
        _ if is_link_on_the_way(error) => refused(
            rel,
            "a link or a file on the way; keeper does not follow it",
        ),
        _ => VaultError::Unavailable(format!("{rel}: {error}")),
    }
}

fn is_reserved(name: &str) -> bool {
    RESERVED_FOLDERS
        .iter()
        .any(|reserved| same_entry_folded(name, reserved))
}

/// `rel`'s names, each a plain name and none keeper's, Obsidian's or git's
/// folder.
fn names(rel: &str) -> Result<Vec<&OsStr>, VaultError> {
    let names = plain_segments(rel).map_err(|_| refused(rel, "not a path inside the vault"))?;
    if names
        .iter()
        .any(|name| is_reserved(&name.to_string_lossy()))
    {
        return Err(refused(rel, "keeper does not write there"));
    }
    Ok(names)
}

/// The vault's root folder, opened once, and the path it was opened at.
struct Root {
    dir: Dir,
    path: PathBuf,
}

fn open_root(root: &Path) -> Result<Root, VaultError> {
    let dir =
        Dir::root(root).map_err(|error| VaultError::Unavailable(format!("the vault: {error}")))?;
    Ok(Root {
        dir,
        path: root.to_owned(),
    })
}

/// How many links one walk follows before it takes them for a loop.
const MAX_LINKS: usize = 40;

/// A link on the way keeper does not follow.
fn link_refused() -> std::io::Error {
    std::io::Error::new(ErrorKind::NotADirectory, "a link keeper does not follow")
}

impl Root {
    /// The vault's root as the disk resolves it: the folder [`Dir::root`]
    /// opened, every link on the way to it followed.
    fn real(&self) -> std::io::Result<PathBuf> {
        std::fs::canonicalize(&self.path)
    }

    /// The names below the vault's root an absolute link target names, as
    /// the disk resolves it; refused when it is not inside the vault.
    ///
    /// Resolved rather than compared as spelled (owner's ruling (b): a link
    /// into the vault is followed, however its target is written): through
    /// the vault's parent, through another link to the vault, with a `..`,
    /// or in the root's canonical form, one place inside the vault gives the
    /// same names. Those names are then walked from the root's descriptor
    /// by [`Walk::follow`], so what is opened is inside the vault whatever
    /// the disk does meanwhile.
    fn below(&self, target: &Path) -> std::io::Result<PathBuf> {
        let real = self.real()?;
        // A link spelled through keeper's, Obsidian's or git's folder stays
        // refused, wherever the disk would take it.
        let spelled_reserved = [self.path.as_path(), real.as_path()]
            .into_iter()
            .filter_map(|prefix| target.strip_prefix(prefix).ok())
            .any(|rest| {
                rest.components().any(|part| {
                    matches!(part, Component::Normal(name) if is_reserved(&name.to_string_lossy()))
                })
            });
        if spelled_reserved {
            return Err(link_refused());
        }
        let resolved = std::fs::canonicalize(target).map_err(|_| link_refused())?;
        resolved
            .strip_prefix(&real)
            .map(Path::to_owned)
            .map_err(|_| link_refused())
    }
}

/// A walk down from the vault's root: the folders opened so far, each from
/// the one before it, with its name. A `..` in a link's target returns to
/// the folder the walk opened before it, never above the root.
struct Walk<'r> {
    root: &'r Root,
    opened: Vec<(Dir, OsString)>,
    links: usize,
}

impl<'r> Walk<'r> {
    fn new(root: &'r Root) -> Self {
        Walk {
            root,
            opened: Vec::new(),
            links: 0,
        }
    }

    fn here(&self) -> &Dir {
        self.opened.last().map_or(&self.root.dir, |(dir, _)| dir)
    }

    /// The folder the walk reached.
    fn into_dir(mut self) -> std::io::Result<Dir> {
        match self.opened.pop() {
            Some((dir, _)) => Ok(dir),
            None => self.root.dir.dup(),
        }
    }

    /// Into the folder `name` here, made first when missing and `make`.
    ///
    /// The one place a link on the way is decided (owner's ruling, fix round
    /// 3): a folder link is followed only when every component of its
    /// target, opened in turn from the descriptors this walk holds, stays
    /// inside the vault and names none of keeper's, Obsidian's or git's
    /// folders. A link out of the vault, a dangling one, a loop (more than
    /// [`MAX_LINKS`]), a reserved folder's name that is a link and a link
    /// inside a reserved folder are refused.
    fn enter(&mut self, name: &OsStr, make: bool) -> std::io::Result<()> {
        let error = match self.here().child(name) {
            Ok(dir) => {
                self.opened.push((dir, name.to_owned()));
                return Ok(());
            }
            Err(error) => error,
        };
        if error.kind() == ErrorKind::NotFound {
            if !make {
                return Err(error);
            }
            self.here().make(name)?;
            return self.enter(name, false);
        }
        let Some(target) = self.here().link_target(name)? else {
            return Err(error);
        };
        self.links += 1;
        if self.links > MAX_LINKS
            || is_reserved(&name.to_string_lossy())
            || self
                .opened
                .iter()
                .any(|(_, name)| is_reserved(&name.to_string_lossy()))
        {
            return Err(link_refused());
        }
        self.follow(&target)
    }

    /// The link target `target`, read in the folder the walk is in, walked
    /// component by component: from there, or from the root when absolute.
    /// A `..` above the root climbs to the folder holding the vault (POSIX),
    /// and the rest of the target is followed only when, read from there, it
    /// comes back inside the vault ([`Root::below`]).
    fn follow(&mut self, target: &Path) -> std::io::Result<()> {
        let rest = if target.is_absolute() {
            let rest = self.root.below(target)?;
            self.opened.clear();
            rest
        } else {
            target.to_owned()
        };
        let mut parts = rest.components();
        while let Some(part) = parts.next() {
            match part {
                Component::Normal(name) => {
                    if is_reserved(&name.to_string_lossy()) {
                        return Err(link_refused());
                    }
                    self.enter(name, false).map_err(|error| {
                        if error.kind() == ErrorKind::NotFound {
                            link_refused()
                        } else {
                            error
                        }
                    })?;
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    if self.opened.pop().is_none() {
                        let above = self
                            .root
                            .real()?
                            .parent()
                            .ok_or_else(link_refused)?
                            .join(parts.as_path());
                        return self.follow(&above);
                    }
                }
                Component::RootDir | Component::Prefix(_) => return Err(link_refused()),
            }
        }
        Ok(())
    }
}

/// The folder `names` below the vault's root, each opened from the one
/// before it (a link followed only by `Walk::enter`); a missing one made
/// when `make`.
fn walk(root: &Root, names: &[&OsStr], make: bool, rel: &str) -> Result<Dir, VaultError> {
    let mut at = Walk::new(root);
    for name in names {
        at.enter(name, make)
            .map_err(|error| io_error(rel, &error))?;
    }
    at.into_dir().map_err(|error| io_error(rel, &error))
}

/// The opened parent folder of `rel` below `root`, and `rel`'s last name.
fn parent<'a>(root: &Root, rel: &'a str, make: bool) -> Result<(Dir, &'a OsStr), VaultError> {
    let names = names(rel)?;
    let (last, parents) = names
        .split_last()
        .ok_or_else(|| refused(rel, "not a path inside the vault"))?;
    Ok((walk(root, parents, make, rel)?, last))
}

/// Where the folder `rel` is inside the vault at `root`: refused when a
/// link keeper does not follow or a file stands on the way, or it names
/// keeper's, Obsidian's or git's folder. What is not there yet is appended
/// by name.
pub fn landed(root: &Path, rel: &str) -> Result<PathBuf, VaultError> {
    let names = names(rel)?;
    let vault = open_root(root)?;
    let mut at = Walk::new(&vault);
    for name in &names {
        match at.enter(name, false) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => break,
            Err(error) => return Err(io_error(rel, &error)),
        }
    }
    Ok(root.join(rel))
}

/// The text of the file `rel` names inside the vault (a template): read
/// from its opened parent, never through a link.
pub fn read_inside(root: &Path, rel: &str) -> Result<String, VaultError> {
    let bytes = read_up_to(root, rel, u64::MAX)?;
    String::from_utf8(bytes).map_err(|_| VaultError::Unavailable(format!("{rel}: not UTF-8")))
}

/// At most the first `limit` bytes of the regular file `rel` inside the
/// vault (a note read for a program or for the index): read from its
/// opened parent, a folder link followed only inside the vault and a link
/// at the file itself never (socket rung C, C-M1).
pub fn read_up_to(root: &Path, rel: &str, limit: u64) -> Result<Vec<u8>, VaultError> {
    let (dir, name) = parent(&open_root(root)?, rel, false)?;
    seam::before_use();
    dir.read(name, limit).map_err(|error| io_error(rel, &error))
}

/// The folder `rel`'s names (the vault's root when `rel` is empty), read
/// from the folder opened without following a link; none when it is not
/// there yet. A read: keeper's, Obsidian's and git's folders are listed too.
pub fn siblings(root: &Path, rel: &str) -> Result<Vec<String>, VaultError> {
    let names = if rel.is_empty() {
        Vec::new()
    } else {
        plain_segments(rel).map_err(|_| refused(rel, "not a path inside the vault"))?
    };
    let dir = match walk(&open_root(root)?, &names, false, rel) {
        Ok(dir) => dir,
        Err(VaultError::NotFound) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    seam::before_use();
    dir.names().map_err(|error| io_error(rel, &error))
}

/// Whether `error` refused a write because the name was taken.
pub fn is_already_there(error: &VaultError) -> bool {
    matches!(error, VaultError::Refused(why) if why.ends_with(ALREADY_THERE))
}

const ALREADY_THERE: &str = "already there; nothing was replaced";

/// A temp name nobody can guess: 64 bits from std's hasher, whose keys the
/// process seeds from the system's randomness, over a counter.
fn temp_name() -> OsString {
    #[cfg(test)]
    if let Some(name) = seam::next_temp_name() {
        return name.into();
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::hash::RandomState::new().build_hasher();
    hasher.write_u64(NEXT.fetch_add(1, Ordering::Relaxed));
    format!(".keeper.{:016x}.tmp", hasher.finish()).into()
}

/// How many temp names a create tries before it gives up.
const TEMP_TRIES: usize = 16;

/// A new temp file in `dir`, made by this call: a taken name is left alone
/// and another one tried.
fn new_temp(dir: &Dir) -> std::io::Result<(OsString, std::fs::File)> {
    for _ in 0..TEMP_TRIES {
        let name = temp_name();
        match dir.create(&name) {
            Ok(file) => return Ok((name, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::other("no free name for a temp file"))
}

/// `Err` unless the entry `name` in `dir` is still `file`.
fn still_ours(dir: &Dir, name: &OsStr, file: &std::fs::File) -> std::io::Result<()> {
    if dir.holds(name, file)? {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "the temp file was replaced meanwhile; nothing was written",
        ))
    }
}

/// Write `bytes` as the new file `rel` inside the vault: whole or not at all,
/// and only if nothing is at `rel` (`Refused` otherwise, the entry there
/// untouched). Returns where it was written.
pub fn create_new(root: &Path, rel: &str, bytes: &[u8]) -> Result<PathBuf, VaultError> {
    create_new_from(root, rel, &mut &bytes[..])
}

/// [`create_new`] with the bytes streamed from `source` (an attachment
/// copied in), never held whole in memory.
pub fn create_new_from(
    root: &Path,
    rel: &str,
    source: &mut dyn std::io::Read,
) -> Result<PathBuf, VaultError> {
    let (dir, name) = parent(&open_root(root)?, rel, true)?;
    seam::before_use();
    let (temp, mut file) = new_temp(&dir).map_err(|error| io_error(rel, &error))?;
    // `true` when the rename took the temp's name, `false` when a link
    // gave the note its name and the temp's is still there.
    let installed = std::io::copy(source, &mut file).and_then(|_| {
        seam::after_temp();
        still_ours(&dir, &temp, &file)?;
        match dir.rename_no_replace(&temp, &dir, name) {
            Err(error) if error.kind() == ErrorKind::Unsupported => {
                dir.link_no_replace(&temp, name).map(|()| false)
            }
            other => other.map(|()| true),
        }
    });
    if !matches!(installed, Ok(true)) {
        // Only the file this call made, and only while the name is still it.
        if matches!(dir.holds(&temp, &file), Ok(true)) {
            let _ = dir.remove(&temp);
        }
    }
    installed.map_err(|error| io_error(rel, &error))?;
    Ok(root.join(rel))
}

/// Move the entry `from` to `to`, both inside the vault, only if nothing is
/// at `to` (`Refused` otherwise, both entries untouched). Returns where it
/// landed.
pub fn move_no_replace(root: &Path, from: &str, to: &str) -> Result<PathBuf, VaultError> {
    let root_dir = open_root(root)?;
    let (source, from_name) = parent(&root_dir, from, false)?;
    let (target, to_name) = parent(&root_dir, to, true)?;
    seam::before_use();
    source
        .rename_no_replace(from_name, &target, to_name)
        .map_err(|error| io_error(to, &error))?;
    Ok(root.join(to))
}

/// Move the note `rel` to `.keeper/trash/<grave>/<rel>` inside the vault.
/// Every folder of the trash is opened without following a link, and
/// nothing is replaced there.
pub fn trash(root: &Path, rel: &str, grave: &str) -> Result<PathBuf, VaultError> {
    let root_dir = open_root(root)?;
    let (source, name) = parent(&root_dir, rel, false)?;
    let grave_names =
        plain_segments(grave).map_err(|_| refused(rel, "not a name for the trash"))?;
    let rel_names = names(rel)?;
    let parents = &rel_names[..rel_names.len().saturating_sub(1)];
    let trash: Vec<&OsStr> = [OsStr::new(".keeper"), OsStr::new("trash")]
        .into_iter()
        .chain(grave_names)
        .chain(parents.iter().copied())
        .collect();
    let target = walk(&root_dir, &trash, true, rel)?;
    seam::before_use();
    source
        .rename_no_replace(name, &target, name)
        .map_err(|error| io_error(rel, &error))?;
    Ok(root.join(format!(".keeper/trash/{grave}/{rel}")))
}

/// What a test makes of this thread's vault IO: a look between opening the
/// folders and using them, and a file system without a no-replace rename.
mod seam {
    #[cfg(test)]
    use std::cell::{Cell, RefCell};
    #[cfg(test)]
    use std::collections::VecDeque;

    /// A look run between opening the folders and using them.
    #[cfg(test)]
    pub(super) type Look = Box<dyn Fn()>;

    #[cfg(test)]
    thread_local! {
        /// Runs once the folders are opened, before they are used.
        pub(super) static BEFORE_USE: RefCell<Option<Look>> = const { RefCell::new(None) };
        /// Runs once a new note's temp file is written, before it is published.
        pub(super) static AFTER_TEMP: RefCell<Option<Look>> = const { RefCell::new(None) };
        /// The temp names a create tries next, before random ones.
        pub(super) static TEMP_NAMES: RefCell<VecDeque<String>> =
            const { RefCell::new(VecDeque::new()) };
        /// No rename here can refuse a taken name.
        pub(super) static NO_NOREPLACE: Cell<bool> = const { Cell::new(false) };
    }

    #[cfg(test)]
    fn run(hook: &'static std::thread::LocalKey<RefCell<Option<Look>>>) {
        hook.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
    }

    pub(super) fn before_use() {
        #[cfg(test)]
        run(&BEFORE_USE);
    }

    pub(super) fn after_temp() {
        #[cfg(test)]
        run(&AFTER_TEMP);
    }

    #[cfg(test)]
    pub(super) fn next_temp_name() -> Option<String> {
        TEMP_NAMES.with(|names| names.borrow_mut().pop_front())
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    pub(super) fn no_noreplace() -> bool {
        #[cfg(test)]
        return NO_NOREPLACE.with(Cell::get);
        #[cfg(not(test))]
        false
    }
}

/// An open folder: every call below it is relative to its descriptor.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
mod dir {
    use std::ffi::{OsStr, OsString};
    use std::io::{self, Read as _};
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStringExt as _;
    use std::path::{Path, PathBuf};

    use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
    use rustix::io::Errno;

    pub(super) struct Dir(OwnedFd);

    const FOLDER: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC);

    impl Dir {
        /// The vault's root, links on the way followed: the place the vault
        /// is.
        pub(super) fn root(path: &Path) -> io::Result<Dir> {
            Ok(Dir(rustix::fs::open(path, FOLDER, Mode::empty())?))
        }

        pub(super) fn dup(&self) -> io::Result<Dir> {
            Ok(Dir(self.0.try_clone()?))
        }

        /// The folder `name` here, refused when it is a link or not a folder.
        pub(super) fn child(&self, name: &OsStr) -> io::Result<Dir> {
            Ok(Dir(rustix::fs::openat(
                &self.0,
                name,
                FOLDER | OFlags::NOFOLLOW,
                Mode::empty(),
            )?))
        }

        /// A new folder `name` here; one already there is no error.
        pub(super) fn make(&self, name: &OsStr) -> io::Result<()> {
            match rustix::fs::mkdirat(&self.0, name, Mode::from_bits_truncate(0o777)) {
                Ok(()) | Err(Errno::EXIST) => Ok(()),
                Err(error) => Err(error.into()),
            }
        }

        /// Where the link `name` here points, as it is written; `None` when
        /// `name` is not a link.
        pub(super) fn link_target(&self, name: &OsStr) -> io::Result<Option<PathBuf>> {
            match rustix::fs::readlinkat(&self.0, name, Vec::new()) {
                Ok(target) => Ok(Some(OsString::from_vec(target.into_bytes()).into())),
                Err(Errno::INVAL) => Ok(None),
                Err(error) => Err(error.into()),
            }
        }

        /// At most `limit` bytes of the regular file `name` here, never
        /// through a link.
        pub(super) fn read(&self, name: &OsStr, limit: u64) -> io::Result<Vec<u8>> {
            let fd = rustix::fs::openat(
                &self.0,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let file = std::fs::File::from(fd);
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
            }
            let mut bytes = Vec::new();
            file.take(limit).read_to_end(&mut bytes)?;
            Ok(bytes)
        }

        /// A new file `name` here, refused when anything has its name.
        pub(super) fn create(&self, name: &OsStr) -> io::Result<std::fs::File> {
            let fd = rustix::fs::openat(
                &self.0,
                name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o666),
            )?;
            Ok(std::fs::File::from(fd))
        }

        pub(super) fn remove(&self, name: &OsStr) -> io::Result<()> {
            Ok(rustix::fs::unlinkat(&self.0, name, AtFlags::empty())?)
        }

        /// Whether the entry `name` here is `file` (same device and inode),
        /// the entry itself and not where a link at it points; `false` when
        /// nothing has the name.
        pub(super) fn holds(&self, name: &OsStr, file: &std::fs::File) -> io::Result<bool> {
            let held = rustix::fs::fstat(file)?;
            match rustix::fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(entry) => Ok(entry.st_dev == held.st_dev && entry.st_ino == held.st_ino),
                Err(Errno::NOENT) => Ok(false),
                Err(errno) => Err(errno.into()),
            }
        }

        /// The names of the entries here, `.` and `..` left out.
        pub(super) fn names(&self) -> io::Result<Vec<String>> {
            let mut names = Vec::new();
            for entry in rustix::fs::Dir::read_from(&self.0)? {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if name != b"." && name != b".." {
                    names.push(String::from_utf8_lossy(name).into_owned());
                }
            }
            Ok(names)
        }

        /// Give the entry `from` here the name `to_name` in `to`, only where
        /// nothing has it, in one step the kernel makes atomic; a name taken
        /// is `AlreadyExists`. A file system that cannot is `Unsupported`,
        /// and nothing is moved.
        pub(super) fn rename_no_replace(
            &self,
            from: &OsStr,
            to: &Dir,
            to_name: &OsStr,
        ) -> io::Result<()> {
            if !super::seam::no_noreplace() {
                match rustix::fs::renameat_with(
                    &self.0,
                    from,
                    &to.0,
                    to_name,
                    RenameFlags::NOREPLACE,
                ) {
                    Ok(()) => return Ok(()),
                    Err(errno) if [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP].contains(&errno) => {}
                    Err(errno) => return Err(errno.into()),
                }
            }
            Err(super::unsupported())
        }

        /// A second name `to_name` here for the entry `from`, refused when
        /// taken.
        pub(super) fn link_no_replace(&self, from: &OsStr, to_name: &OsStr) -> io::Result<()> {
            Ok(rustix::fs::linkat(
                &self.0,
                from,
                &self.0,
                to_name,
                AtFlags::empty(),
            )?)
        }
    }
}

/// No descriptor-relative calls here: every write is refused.
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
mod dir {
    use std::ffi::OsStr;
    use std::io;
    use std::path::Path;

    pub(super) enum Dir {}

    impl Dir {
        pub(super) fn root(_: &Path) -> io::Result<Dir> {
            Err(super::unsupported())
        }
        pub(super) fn dup(&self) -> io::Result<Dir> {
            match *self {}
        }
        pub(super) fn child(&self, _: &OsStr) -> io::Result<Dir> {
            match *self {}
        }
        pub(super) fn make(&self, _: &OsStr) -> io::Result<()> {
            match *self {}
        }
        pub(super) fn link_target(&self, _: &OsStr) -> io::Result<Option<std::path::PathBuf>> {
            match *self {}
        }
        pub(super) fn read(&self, _: &OsStr, _: u64) -> io::Result<Vec<u8>> {
            match *self {}
        }
        pub(super) fn create(&self, _: &OsStr) -> io::Result<std::fs::File> {
            match *self {}
        }
        pub(super) fn remove(&self, _: &OsStr) -> io::Result<()> {
            match *self {}
        }
        pub(super) fn holds(&self, _: &OsStr, _: &std::fs::File) -> io::Result<bool> {
            match *self {}
        }
        pub(super) fn names(&self) -> io::Result<Vec<String>> {
            match *self {}
        }
        pub(super) fn rename_no_replace(&self, _: &OsStr, _: &Dir, _: &OsStr) -> io::Result<()> {
            match *self {}
        }
        pub(super) fn link_no_replace(&self, _: &OsStr, _: &OsStr) -> io::Result<()> {
            match *self {}
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::collections::BTreeMap;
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

    /// Every file below `dir` and its bytes, links not followed.
    fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if std::fs::symlink_metadata(&path).unwrap().is_dir() {
                out.extend(tree(&path));
            } else {
                out.insert(path.clone(), std::fs::read(&path).unwrap_or_default());
            }
        }
        out
    }

    /// Between opening and use, the folder `rel` is renamed aside and a link
    /// out of the vault put in its place.
    fn swap_after_open(root: &Path, rel: &str, outside: &Path) {
        let (root, rel, outside) = (root.to_owned(), rel.to_owned(), outside.to_owned());
        seam::BEFORE_USE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let at = root.join(&rel);
                std::fs::rename(&at, root.join(format!("{rel}-aside"))).unwrap();
                symlink(&outside, &at).unwrap();
            }));
        });
    }

    fn no_hook() {
        seam::BEFORE_USE.with(|hook| *hook.borrow_mut() = None);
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
    fn a_parent_already_a_link_is_refused() {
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
    fn a_folder_swapped_for_a_link_after_it_was_opened_is_never_reached() {
        // Create: the note lands in the folder opened, now renamed aside.
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let before = tree(&outside);
        swap_after_open(&root, "sub", &outside);
        let created = create_new(&root, "sub/new.md", b"mine");
        no_hook();
        created.unwrap();
        assert_eq!(tree(&outside), before, "create");
        assert_eq!(
            std::fs::read_to_string(root.join("sub-aside/new.md")).unwrap(),
            "mine"
        );

        // Rename, the source's folder swapped: the outside note stays put.
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/n.md"), "IN").unwrap();
        std::fs::write(outside.join("n.md"), "OUT").unwrap();
        let before = tree(&outside);
        swap_after_open(&root, "sub", &outside);
        let moved = move_no_replace(&root, "sub/n.md", "m.md");
        no_hook();
        moved.unwrap();
        assert_eq!(tree(&outside), before, "rename source");
        assert_eq!(std::fs::read_to_string(root.join("m.md")).unwrap(), "IN");

        // Rename, the target's folder swapped: nothing moves out.
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.md"), "A").unwrap();
        let before = tree(&outside);
        swap_after_open(&root, "sub", &outside);
        let moved = move_no_replace(&root, "a.md", "sub/a.md");
        no_hook();
        moved.unwrap();
        assert_eq!(tree(&outside), before, "rename target");
        assert_eq!(
            std::fs::read_to_string(root.join("sub-aside/a.md")).unwrap(),
            "A"
        );

        // Trash, the trash folder swapped: the grave stays in the vault.
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join(".keeper/trash")).unwrap();
        std::fs::write(root.join("t.md"), "T").unwrap();
        let before = tree(&outside);
        swap_after_open(&root, ".keeper/trash", &outside);
        let trashed = trash(&root, "t.md", "g1");
        no_hook();
        trashed.unwrap();
        assert_eq!(tree(&outside), before, "trash");
        assert_eq!(
            std::fs::read_to_string(root.join(".keeper/trash-aside/g1/t.md")).unwrap(),
            "T"
        );

        // Template, its folder swapped: the vault's template is what is read.
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join("tpl")).unwrap();
        std::fs::write(root.join("tpl/secret.md"), "INSIDE").unwrap();
        swap_after_open(&root, "tpl", &outside);
        let read = read_inside(&root, "tpl/secret.md");
        no_hook();
        assert_eq!(read.unwrap(), "INSIDE");
    }

    #[test]
    fn a_template_swapped_for_a_link_after_its_folder_was_opened_is_not_read() {
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join("tpl")).unwrap();
        std::fs::write(root.join("tpl/t.md"), "INSIDE").unwrap();
        let (at, secret) = (root.join("tpl/t.md"), outside.join("secret.md"));
        seam::BEFORE_USE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                std::fs::remove_file(&at).unwrap();
                symlink(&secret, &at).unwrap();
            }));
        });
        let read = read_inside(&root, "tpl/t.md");
        no_hook();
        assert_refused(read, "template leaf");
    }

    /// Owner's ruling (fix round 3): a folder link whose target stays in the
    /// vault is followed for every op, absolute, relative, through `..` and
    /// through another such link; the folder reached is held, so a swap after
    /// opening still lands nowhere else.
    #[test]
    fn a_folder_link_that_stays_in_the_vault_is_followed_for_every_op() {
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("real/tpl.md"), "TPL").unwrap();
        symlink(root.join("real"), root.join("alias")).unwrap();
        symlink("real", root.join("rel")).unwrap();
        symlink("../real", root.join("sub/up")).unwrap();
        symlink("alias", root.join("chain")).unwrap();

        create_new(&root, "alias/n.md", b"N").unwrap();
        create_new(&root, "sub/up/m.md", b"M").unwrap();
        create_new(&root, "chain/c.md", b"C").unwrap();
        create_new(&root, "rel/new/deeper/x.md", b"X").unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("real/n.md")).unwrap(),
            "N"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("real/m.md")).unwrap(),
            "M"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("real/c.md")).unwrap(),
            "C"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("real/new/deeper/x.md")).unwrap(),
            "X"
        );
        assert_eq!(read_inside(&root, "rel/tpl.md").unwrap(), "TPL");
        assert_eq!(read_inside(&root, "sub/up/tpl.md").unwrap(), "TPL");
        let mut listed = siblings(&root, "chain").unwrap();
        listed.sort();
        assert_eq!(listed, ["c.md", "m.md", "n.md", "new", "tpl.md"]);
        landed(&root, "alias/absent").unwrap();

        move_no_replace(&root, "alias/n.md", "rel/n2.md").unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("real/n2.md")).unwrap(),
            "N"
        );
        assert!(!root.join("real/n.md").exists());
        trash(&root, "alias/m.md", "g1").unwrap();
        assert!(!root.join("real/m.md").exists());
        assert_eq!(
            std::fs::read_to_string(root.join(".keeper/trash/g1/alias/m.md")).unwrap(),
            "M"
        );

        // The folder reached through the link is held: swapped for a link
        // out after it was opened, the note still lands in it.
        let before = tree(&outside);
        swap_after_open(&root, "real", &outside);
        let created = create_new(&root, "alias/s.md", b"S");
        no_hook();
        created.unwrap();
        assert_eq!(tree(&outside), before);
        assert_eq!(
            std::fs::read_to_string(root.join("real-aside/s.md")).unwrap(),
            "S"
        );
    }

    /// Owner's ruling (fix round 3): a link out of the vault (absolute,
    /// relative, or by a chain of links), a dangling one, a loop, and one
    /// into keeper's folder (or keeper's folder itself a link) stay refused
    /// for every op, and nothing is made or moved.
    #[test]
    fn links_that_leave_the_vault_dangle_loop_or_reach_reserved_folders_are_refused() {
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::create_dir_all(root.join("sub2")).unwrap();
        // A folder the vault's own `outside` would be, were a `..` past the
        // root dropped instead of refused.
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::fs::create_dir_all(root.join(".keeper")).unwrap();
        std::fs::write(root.join("note.md"), "NOTE").unwrap();
        symlink(&outside, root.join("out")).unwrap();
        symlink("../outside", root.join("out_rel")).unwrap();
        symlink("out", root.join("chain")).unwrap();
        symlink("../../outside", root.join("sub2/esc")).unwrap();
        symlink("sub2/esc", root.join("chain2")).unwrap();
        symlink("l2", root.join("l1")).unwrap();
        symlink("l1", root.join("l2")).unwrap();
        symlink("me", root.join("me")).unwrap();
        symlink("gone", root.join("dangling")).unwrap();
        symlink(".keeper", root.join("keep")).unwrap();
        symlink("real/../.keeper", root.join("keep2")).unwrap();
        symlink(root.join(".keeper"), root.join("keep3")).unwrap();
        let before = tree(&outside);

        for link in [
            "out", "out_rel", "chain", "chain2", "l1", "me", "dangling", "keep", "keep2", "keep3",
        ] {
            assert_refused(create_new(&root, &format!("{link}/n.md"), b"x"), link);
            assert_refused(create_new(&root, &format!("{link}/a/b.md"), b"x"), link);
            assert_refused(siblings(&root, link), link);
            assert_refused(read_inside(&root, &format!("{link}/secret.md")), link);
            assert_refused(
                move_no_replace(&root, "note.md", &format!("{link}/n.md")),
                link,
            );
            assert_refused(trash(&root, &format!("{link}/secret.md"), "g1"), link);
            assert_refused(landed(&root, &format!("{link}/x")), link);
        }
        assert_eq!(tree(&outside), before);
        assert_eq!(
            std::fs::read_to_string(root.join("note.md")).unwrap(),
            "NOTE"
        );
        assert!(!root.join("gone").exists());
        assert_eq!(std::fs::read_dir(root.join(".keeper")).unwrap().count(), 0);

        // keeper's folder itself a link, even into the vault: no trash there.
        std::fs::remove_dir(root.join(".keeper")).unwrap();
        symlink("real", root.join(".keeper")).unwrap();
        assert_refused(trash(&root, "note.md", "g1"), "linked .keeper");
        assert_eq!(std::fs::read_dir(root.join("real")).unwrap().count(), 0);
        assert_refused(create_new(&root, ".KEEPER/n.md", b"x"), "folded reserved");
    }

    /// Fix round 4 (R6): a `..` after a link climbs from where the link
    /// led, never from where its name stood. Read, create, list, rename and
    /// trash reach the intended note; the unrelated one a lexical collapse
    /// would pick stays untouched.
    #[test]
    fn a_dotdot_after_a_link_climbs_from_where_the_link_led() {
        let (_p, root, _outside) = vault();
        std::fs::create_dir_all(root.join("deep/child")).unwrap();
        std::fs::create_dir_all(root.join("deep/wanted")).unwrap();
        std::fs::create_dir_all(root.join("wanted")).unwrap();
        std::fs::write(root.join("deep/wanted/n.md"), "INTENDED").unwrap();
        std::fs::write(root.join("deep/wanted/t.md"), "TRASH ME").unwrap();
        std::fs::write(root.join("wanted/n.md"), "UNRELATED").unwrap();
        std::fs::write(root.join("wanted/t.md"), "UNRELATED T").unwrap();
        symlink("deep/child", root.join("jump")).unwrap();
        symlink("jump/../wanted", root.join("alias")).unwrap();
        // `..` straight after a link written in the walk's own names.
        symlink("jump/..", root.join("up")).unwrap();
        let unrelated = tree(&root.join("wanted"));

        assert_eq!(read_inside(&root, "alias/n.md").unwrap(), "INTENDED");
        assert_eq!(read_inside(&root, "up/wanted/n.md").unwrap(), "INTENDED");
        let mut listed = siblings(&root, "alias").unwrap();
        listed.sort();
        assert_eq!(listed, ["n.md", "t.md"]);
        create_new(&root, "alias/c.md", b"C").unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("deep/wanted/c.md")).unwrap(),
            "C"
        );
        move_no_replace(&root, "alias/n.md", "alias/moved.md").unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("deep/wanted/moved.md")).unwrap(),
            "INTENDED"
        );
        trash(&root, "alias/t.md", "g1").unwrap();
        assert!(!root.join("deep/wanted/t.md").exists());
        assert_eq!(
            std::fs::read_to_string(root.join(".keeper/trash/g1/alias/t.md")).unwrap(),
            "TRASH ME"
        );
        assert_eq!(tree(&root.join("wanted")), unrelated);
    }

    /// Fix round 4 (R6): a component a later `..` would cancel is still
    /// opened and judged: a link out, a dangling one, a loop or a reserved
    /// folder before the `..` refuses the walk.
    #[test]
    fn a_component_before_a_dotdot_is_judged_not_erased() {
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join("wanted")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("wanted/n.md"), "WANTED").unwrap();
        std::fs::write(root.join("note.md"), "NOTE").unwrap();
        symlink(&outside, root.join("out")).unwrap();
        symlink("me", root.join("me")).unwrap();
        for (link, target) in [
            ("via_out", "out/../wanted"),
            ("via_gone", "absent/../wanted"),
            ("via_loop", "me/../wanted"),
            ("via_git", ".git/../wanted"),
            ("via_folded", ".GIT/../wanted"),
        ] {
            symlink(target, root.join(link)).unwrap();
        }
        let before = tree(&outside);
        let wanted = tree(&root.join("wanted"));

        for link in ["via_out", "via_gone", "via_loop", "via_git", "via_folded"] {
            assert_refused(read_inside(&root, &format!("{link}/n.md")), link);
            assert_refused(create_new(&root, &format!("{link}/x.md"), b"x"), link);
            assert_refused(siblings(&root, link), link);
            assert_refused(
                move_no_replace(&root, "note.md", &format!("{link}/m.md")),
                link,
            );
            assert_refused(
                move_no_replace(&root, &format!("{link}/n.md"), "m.md"),
                link,
            );
            assert_refused(trash(&root, &format!("{link}/n.md"), "g1"), link);
            assert_refused(landed(&root, &format!("{link}/x")), link);
        }
        assert_eq!(tree(&outside), before);
        assert_eq!(tree(&root.join("wanted")), wanted);
        assert_eq!(
            std::fs::read_to_string(root.join("note.md")).unwrap(),
            "NOTE"
        );
        assert!(!root.join("absent").exists());
    }

    /// Owner's ruling (b), C-H1's walker half: a link whose target is
    /// inside the vault is followed however the target is spelled: climbing
    /// through the folder that holds the vault, through a link to the vault
    /// standing outside it, or absolute with a `..`. Every op reaches the
    /// intended folder, never the decoy a dropped climb would reach; a link
    /// spelled that way out of the vault or into keeper's folder is still
    /// refused.
    #[test]
    fn a_link_into_the_vault_is_followed_however_its_target_is_spelled() {
        let (parent, root, outside) = vault();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(root.join("top")).unwrap();
        std::fs::create_dir_all(root.join(".keeper")).unwrap();
        std::fs::write(root.join("real/tpl.md"), "TPL").unwrap();
        // Where a `..` above the root, dropped, would land instead.
        std::fs::create_dir_all(root.join("vault/real")).unwrap();
        std::fs::write(root.join("vault/real/tpl.md"), "DECOY").unwrap();
        let alias = parent.path().join("alias");
        symlink(&root, &alias).unwrap();
        symlink("..", root.join("top/up")).unwrap();
        let links = [
            ("via_parent", PathBuf::from("../vault/real")),
            ("climb", PathBuf::from("top/up/../vault/real")),
            ("abs_dotdot", root.join("sub/../real")),
            ("abs_alias", alias.join("real")),
        ];
        for (link, target) in &links {
            symlink(target, root.join(link)).unwrap();
        }
        let decoy = tree(&root.join("vault"));
        std::fs::write(root.join("note.md"), "NOTE").unwrap();

        for (link, _) in &links {
            assert_eq!(
                read_inside(&root, &format!("{link}/tpl.md")).unwrap(),
                "TPL"
            );
            assert!(siblings(&root, link)
                .unwrap()
                .contains(&"tpl.md".to_owned()));
            landed(&root, &format!("{link}/absent")).unwrap();
            create_new(&root, &format!("{link}/{link}.md"), link.as_bytes()).unwrap();
            assert_eq!(
                std::fs::read_to_string(root.join(format!("real/{link}.md"))).unwrap(),
                *link
            );
            move_no_replace(&root, &format!("{link}/{link}.md"), &format!("{link}.md")).unwrap();
            assert_eq!(
                std::fs::read_to_string(root.join(format!("{link}.md"))).unwrap(),
                *link
            );
        }

        let before = tree(&outside);
        for (link, target) in [
            ("parent_out", PathBuf::from("../outside")),
            ("parent_keeper", PathBuf::from("../vault/.keeper")),
            ("alias_keeper", alias.join(".keeper")),
            ("alias_out", alias.join("../outside")),
        ] {
            symlink(&target, root.join(link)).unwrap();
            assert_refused(create_new(&root, &format!("{link}/n.md"), b"x"), link);
            assert_refused(siblings(&root, link), link);
            assert_refused(read_inside(&root, &format!("{link}/secret.md")), link);
            assert_refused(
                move_no_replace(&root, "note.md", &format!("{link}/n.md")),
                link,
            );
        }
        assert_eq!(tree(&outside), before);
        assert_eq!(std::fs::read_dir(root.join(".keeper")).unwrap().count(), 0);
        trash(&root, "abs_alias/tpl.md", "g1").unwrap();
        assert!(!root.join("real/tpl.md").exists());
        assert_eq!(tree(&root.join("vault")), decoy);
    }

    /// C-M1: a note read for a program or for the index never follows a
    /// link at the file, and reads at most the bytes asked for.
    #[test]
    fn a_bounded_read_refuses_a_file_link_and_stops_at_its_limit() {
        let (_p, root, outside) = vault();
        std::fs::write(root.join("n.md"), "0123456789").unwrap();
        symlink(outside.join("secret.md"), root.join("x.md")).unwrap();
        assert_eq!(read_up_to(&root, "n.md", 4).unwrap(), b"0123");
        assert_eq!(read_up_to(&root, "n.md", 100).unwrap(), b"0123456789");
        assert_refused(read_up_to(&root, "x.md", 100), "file link");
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
    fn without_a_no_replace_rename_a_note_is_never_moved() {
        let (_p, root, _outside) = vault();
        std::fs::write(root.join("a.md"), "A").unwrap();
        seam::NO_NOREPLACE.with(|forced| forced.set(true));

        let moved = move_no_replace(&root, "a.md", "b.md");
        let trashed = trash(&root, "a.md", "g1");
        let created = create_new(&root, "c.md", b"C");
        let over = create_new(&root, "a.md", b"over");
        seam::NO_NOREPLACE.with(|forced| forced.set(false));

        for (result, what) in [(moved, "move"), (trashed, "trash")] {
            match result {
                Err(VaultError::Refused(why)) => {
                    assert!(why.contains(UNSUPPORTED_FILESYSTEM), "{what}: {why}");
                }
                other => panic!("{what}: expected Refused, got {other:?}"),
            }
        }
        assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), "A");
        assert!(!root.join("b.md").exists());
        assert!(!root.join(".keeper/trash/g1/a.md").exists());
        // A new note's own temp still takes its name, never replacing.
        created.unwrap();
        assert_eq!(std::fs::read_to_string(root.join("c.md")).unwrap(), "C");
        assert_refused(over, "create over");
        assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), "A");
        let names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name != ".keeper")
            .collect();
        assert_eq!(names.len(), 2, "no temp left: {names:?}");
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

    fn next_temp_names(names: &[&str]) {
        seam::TEMP_NAMES.with(|queue| {
            *queue.borrow_mut() = names.iter().map(|name| (*name).to_owned()).collect();
        });
    }

    /// R4: a file already at a temp name (a crashed writer's leftover, a
    /// reused process id, anyone's) is left as it is: another name is taken.
    #[test]
    fn a_file_already_at_a_temp_name_is_never_removed() {
        let (_p, root, _outside) = vault();
        std::fs::write(root.join(".keeper.taken.tmp"), "THEIRS").unwrap();
        next_temp_names(&[".keeper.taken.tmp"]);
        let created = create_new(&root, "n.md", b"MINE");
        next_temp_names(&[]);
        created.unwrap();
        assert_eq!(std::fs::read_to_string(root.join("n.md")).unwrap(), "MINE");
        assert_eq!(
            std::fs::read_to_string(root.join(".keeper.taken.tmp")).unwrap(),
            "THEIRS"
        );
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2, "no temp left");
    }

    /// R4: the temp's name swapped for another file after this call wrote
    /// it: that file is neither published as the note nor removed, by the
    /// rename or by the link a file system without one falls back to.
    #[test]
    fn a_temp_replaced_before_it_is_published_is_neither_published_nor_removed() {
        for no_noreplace in [false, true] {
            let (_p, root, _outside) = vault();
            let (temp, other) = (root.join(".keeper.mine.tmp"), root.join("other"));
            next_temp_names(&[".keeper.mine.tmp"]);
            seam::NO_NOREPLACE.with(|forced| forced.set(no_noreplace));
            seam::AFTER_TEMP.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    std::fs::write(&other, "REPLACED").unwrap();
                    std::fs::rename(&other, &temp).unwrap();
                }));
            });
            let created = create_new(&root, "n.md", b"MINE");
            seam::AFTER_TEMP.with(|hook| *hook.borrow_mut() = None);
            seam::NO_NOREPLACE.with(|forced| forced.set(false));
            next_temp_names(&[]);

            assert!(created.is_err(), "{no_noreplace}: {created:?}");
            assert!(!root.join("n.md").exists(), "{no_noreplace}: published");
            assert_eq!(
                std::fs::read_to_string(root.join(".keeper.mine.tmp")).unwrap(),
                "REPLACED",
                "{no_noreplace}: removed"
            );
        }
    }

    /// R5: a folder's names are read from the folder opened without
    /// following a link, never by its path: a link on the way is refused, a
    /// folder swapped for a link after it was opened is not listed.
    #[test]
    fn siblings_are_read_from_the_folder_opened_never_through_a_link() {
        let (_p, root, outside) = vault();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/in.md"), "IN").unwrap();
        std::fs::create_dir_all(root.join("real")).unwrap();
        symlink(&outside, root.join("linked")).unwrap();
        symlink(root.join("real"), root.join("alias")).unwrap();

        assert_eq!(siblings(&root, "sub").unwrap(), vec!["in.md".to_owned()]);
        assert_eq!(
            siblings(&root, "absent/deeper").unwrap(),
            Vec::<String>::new()
        );
        let mut top = siblings(&root, "").unwrap();
        top.sort();
        assert_eq!(top, ["alias", "linked", "real", "sub"]);
        assert_refused(siblings(&root, "linked"), "folder link out");
        assert_refused(siblings(&root, "linked/deeper"), "through a link");
        assert_eq!(siblings(&root, "alias").unwrap(), Vec::<String>::new());
        assert_refused(siblings(&root, "../outside"), "not a vault path");

        swap_after_open(&root, "sub", &outside);
        let listed = siblings(&root, "sub");
        no_hook();
        assert_eq!(listed.unwrap(), vec!["in.md".to_owned()]);
    }

    /// R5: a refusal says itself whether the name was taken; nothing is
    /// looked up again by path to tell.
    #[test]
    fn a_taken_name_is_told_from_the_refusal_alone() {
        let (_p, root, outside) = vault();
        std::fs::write(root.join("a.md"), "A").unwrap();
        std::fs::write(root.join("b.md"), "B").unwrap();
        std::fs::write(outside.join("b.md"), "OUT").unwrap();
        symlink(&outside, root.join("linked")).unwrap();

        let taken = move_no_replace(&root, "a.md", "b.md").unwrap_err();
        assert!(is_already_there(&taken), "{taken:?}");
        let taken = create_new(&root, "a.md", b"x").unwrap_err();
        assert!(is_already_there(&taken), "{taken:?}");
        let linked = move_no_replace(&root, "a.md", "linked/b.md").unwrap_err();
        assert!(!is_already_there(&linked), "{linked:?}");
        let linked = create_new(&root, "linked/b.md", b"x").unwrap_err();
        assert!(!is_already_there(&linked), "{linked:?}");
    }
}
