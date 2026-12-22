//! Which files are the person's: T3's home on the way to its runtime file,
//! and the command line keeper runs.
//!
//! A path is looked at first and used after, and whoever may write a folder on
//! it can put another file there between the two. So a path is resolved once,
//! every link on it followed, and is taken only when **every folder from `/`
//! down** is the person's or root's and writable by nobody else: nobody else
//! can then change what it names. What is used after is that resolved path,
//! and no link again. A folder everybody may write is refused, sticky or not.
//!
//! In a user namespace (a sandbox, a container) root's folders show the owner
//! of nobody the namespace knows, and so would another user's. There such an
//! owner is taken for root only where root alone makes folders: `/` and what
//! stands in it, and the entries of the Nix store.

use std::fs::Metadata;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::OFlags;

/// Why a file is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Untrusted {
    /// It is not there, or not what it should be.
    Missing,
    /// Another user owns it, may write it, or may have put it there.
    Others,
}

impl From<std::io::Error> for Untrusted {
    fn from(error: std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            Self::Others
        } else {
            Self::Missing
        }
    }
}

/// The owner, group and mode of a file, and whether an access list names
/// more users beside them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Owned {
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub listed: bool,
}

impl Owned {
    /// The person's, or root's, and writable by nobody else.
    pub fn safe(self, person: Option<u32>) -> bool {
        (Some(self.uid) == person || self.uid == 0) && !self.others_write(person)
    }

    /// Whether anyone but its owner may write it. The person's own private
    /// group is nobody else: where every user has one, what they make is
    /// writable by it. With an access list the group's bits are the most any
    /// user it names may do, so then they are read as others'.
    fn others_write(self, person: Option<u32>) -> bool {
        let group = self.mode & 0o020 != 0;
        self.mode & 0o002 != 0 || (group && (self.listed || !private_group(self.gid, person)))
    }
}

/// Whether `file` has an access list beside its mode. What cannot be told is
/// one.
#[cfg(target_os = "linux")]
fn access_listed(file: &Path) -> bool {
    use rustix::io::Errno;
    let list = rustix::fs::getxattr(file, "system.posix_acl_access", &mut [0u8; 0]);
    !matches!(list, Err(Errno::NODATA | Errno::OPNOTSUPP))
}

#[cfg(not(target_os = "linux"))]
fn access_listed(_file: &Path) -> bool {
    true
}

/// Whether `gid` is `person`'s private group: it has their number and their
/// name, and this device lists nobody else in it. Not told is no.
fn private_group(gid: u32, person: Option<u32>) -> bool {
    if person != Some(gid) || gid == 0 {
        return false;
    }
    let (Ok(users), Ok(groups)) = (
        std::fs::read_to_string("/etc/passwd"),
        std::fs::read_to_string("/etc/group"),
    ) else {
        return false;
    };
    only_member(&users, &groups, gid)
}

/// Whether the group `gid` of `groups` holds only the user of `users` with
/// the same number and name.
pub(crate) fn only_member(users: &str, groups: &str, gid: u32) -> bool {
    let id = gid.to_string();
    let field = |line: &'_ str, at: usize| line.split(':').nth(at).map(str::to_owned);
    let mut named = groups
        .lines()
        .filter(|line| field(line, 2).as_deref() == Some(&id));
    let (Some(group), None) = (named.next(), named.next()) else {
        return false;
    };
    let name = field(group, 0).unwrap_or_default();
    // Whose first group it is, then who else is listed in it.
    let mut first = users
        .lines()
        .filter(|line| field(line, 3).as_deref() == Some(&id));
    let alone = matches!(
        (first.next(), first.next()),
        (Some(user), None)
            if field(user, 0).as_deref() == Some(&name) && field(user, 2).as_deref() == Some(&id)
    );
    let members = field(group, 3).unwrap_or_default();
    alone
        && members
            .split(',')
            .map(str::trim)
            .all(|member| member.is_empty() || member == name)
}

/// `meta` is of `file`, a resolved path.
fn owned(file: &Path, meta: &Metadata) -> Owned {
    Owned {
        uid: meta.uid(),
        gid: meta.gid(),
        mode: meta.mode(),
        listed: access_listed(file),
    }
}

/// Where Nix keeps what it built: root's, and read-only.
const NIX_STORE: &str = "/nix/store";
/// The owner a user namespace shows for one it does not map, root among them.
pub(crate) const UNMAPPED: u32 = 65534;

/// Whether this process sees only some of the device's users, and
/// [`UNMAPPED`] for the rest.
fn hides_users() -> bool {
    std::fs::read_to_string("/proc/self/uid_map").is_ok_and(|map| !maps_all(&map))
}

/// Whether a `uid_map` is the one of a process in no user namespace.
pub(crate) fn maps_all(map: &str) -> bool {
    map.split_whitespace().eq(["0", "0", "4294967295"])
}

/// Whether the folder `at` (resolved) is one nobody else can change;
/// `hides` is [`hides_users`].
pub(crate) fn fixed(at: &Path, folder: Owned, person: Option<u32>, hides: bool) -> bool {
    let unseen = hides && folder.uid == UNMAPPED;
    if at == Path::new(NIX_STORE) {
        // Nix's builders may add an entry, and none may touch another's.
        let adds_only = folder.mode & 0o1000 != 0 && folder.mode & 0o002 == 0;
        return folder.safe(person) || ((folder.uid == 0 || unseen) && adds_only);
    }
    folder.safe(person) || (unseen && roots_place(at, folder.mode))
}

/// Whether what stands at `at`, whose owner is not seen, is root's: only
/// root makes a folder in `/`, or an entry of the Nix store, which is
/// read-only to all.
fn roots_place(at: &Path, mode: u32) -> bool {
    if at.starts_with(NIX_STORE) {
        mode & 0o222 == 0
    } else {
        at.components().count() <= 2 && mode & 0o022 == 0
    }
}

/// Whether nobody else can change what `at` names: every folder from `/`
/// down to it is [`fixed`]. `at` was resolved, and is taken as it is: a link
/// on it was put there since, and is refused rather than followed. Each folder
/// is looked at once the one above it is known to be fixed.
fn stands(at: &Path, person: Option<u32>) -> Result<(), Untrusted> {
    let hides = hides_users();
    let mut down: Vec<&Path> = at.ancestors().collect();
    down.reverse();
    for at in down {
        let meta = std::fs::symlink_metadata(at)?;
        if !meta.is_dir() || !fixed(at, owned(at, &meta), person, hides) {
            return Err(Untrusted::Others);
        }
    }
    Ok(())
}

/// The folder `path` names, resolved once: that path is what was looked at,
/// and what is to be used.
pub(crate) fn folder(path: &Path, person: Option<u32>) -> Result<PathBuf, Untrusted> {
    let path = path.canonicalize()?;
    stands(&path, person)?;
    Ok(path)
}

/// The file `path` names, resolved once, in a folder that [`stands`].
fn resolved(path: &Path, person: Option<u32>) -> Result<PathBuf, Untrusted> {
    let path = path.canonicalize()?;
    stands(path.parent().ok_or(Untrusted::Others)?, person)?;
    Ok(path)
}

/// The file `name` of `home` (a [`folder`]), opened to read without
/// blocking: a regular file of the person's nobody else may write. A link
/// that leaves the home is refused.
pub(crate) fn open_in_home(
    home: &Path,
    name: &str,
    person: Option<u32>,
) -> Result<std::fs::File, Untrusted> {
    let path = resolved(&home.join(name), person)?;
    if !path.starts_with(home) {
        return Err(Untrusted::Others);
    }
    let flags = OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::NOCTTY;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(&path)?;
    let meta = file.metadata()?;
    if meta.is_file() && Some(meta.uid()) == person && owned(&path, &meta).safe(person) {
        Ok(file)
    } else {
        Err(Untrusted::Others)
    }
}

/// The program `path` names, by the path to run it by: the person's or
/// root's, and writable by nobody else.
pub(crate) fn program(path: &Path, person: Option<u32>) -> Result<PathBuf, Untrusted> {
    let path = resolved(path, person)?;
    let meta = std::fs::symlink_metadata(&path)?;
    if !meta.is_file() || meta.mode() & 0o111 == 0 {
        return Err(Untrusted::Missing);
    }
    let in_store = path.starts_with(NIX_STORE)
        && meta.uid() == UNMAPPED
        && meta.mode() & 0o222 == 0
        && hides_users();
    if in_store || owned(&path, &meta).safe(person) {
        Ok(path)
    } else {
        Err(Untrusted::Others)
    }
}

/// [`program`], for one a home holds: the folder it is found in is a
/// [`folder`] too, for it may be a link out of the home.
pub(crate) fn program_in_home(
    home: &Path,
    name: &str,
    person: Option<u32>,
) -> Result<PathBuf, Untrusted> {
    let path = home.join(name);
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(Untrusted::Others);
    };
    let folder = self::folder(folder, person)?;
    program(&folder.join(name), person)
}
