//! The copies a phone makes of the files a person picks.
//!
//! iOS hands an app a copy of every picked file and takes none back. A document's lies in
//! `tmp/<app>-Inbox/`, where the next picked file of the same name takes its place and which the
//! system may empty while keeper is closed. The dialog plugin lays a photo's in `Library/Caches/`,
//! the web view's own chooser in a folder of its own under `tmp/`. An upload that waits for the
//! network keeps only the path of its source ([`crate::queue::PendingBody::Source`]), so such a copy
//! can be the only one of what is still to be sent.
//!
//! So a copy is taken at once into keeper's own folder ([`Picked::take`]), one folder for each pick,
//! and goes only when keeper has its bytes somewhere else: by the word of whoever took them over
//! ([`Picked::let_go`], [`Picked::kept_at`], [`Files::let_go_sent`]), or, for what is left of an
//! earlier run or an earlier keeper, when a drive names a live file with the very same content, the
//! server says now that its store holds it, and no put on this device waits to send it
//! ([`Picked::settle`]). Everything else stays, and is told to the person ([`left_vm`]), who alone may
//! delete it ([`Picked::delete_asked`]). So does a document that is a folder (a package): there is no
//! one content to compare it by.
//!
//! On a computer the chooser answers the person's own file. Nothing here touches one: only what
//! lies in the folders [`Picked`] was given is ever moved or deleted.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use keeper_files_api::rows::Lifecycle;
use keeper_paths::names::name_fold;
use keeper_ports::transfer::DownloadReference;
use keeper_ports::{LinkState, ReplicaError};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use ts_rs::TS;

use crate::cache::digest_file;
use crate::organise::{
    count_text, size_text, source_path, UploadOutcomeKind, UploadOutcomeVm, UploadRunVm,
};
use crate::queue::{PendingBody, Queue};
use crate::{Files, FilesError, Layout};

/// The folders under `tmp` the web view's chooser makes, by how their names begin.
const WEB_VIEW: [&str; 3] = ["WKFileUploadPanel-", "WKWebFileUpload-", "WKVideoUpload-"];

/// The most copies named to the person; all are counted.
const NAMED: usize = 50;

/// The most reasons said of copies that stay after a delete.
const REASONS: usize = 3;

/// Where this device's picked copies lie.
#[derive(Debug, Clone)]
pub struct Picked {
    /// keeper's own folder: `<own>/<ULID>/<name>`.
    own: PathBuf,
    /// The app's `tmp` and `Library/Caches`.
    tmp: PathBuf,
    caches: PathBuf,
}

/// A copy that lay there when keeper looked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub path: PathBuf,
    pub size: u64,
    stamp: Stamp,
    /// A document that is a folder: there is no one content to compare, so only a person deletes it.
    folder: bool,
    /// A put of a domain this device has open still waits to send it, and its drive says so.
    pub waits: bool,
    /// A put of any domain, account or server it ever held one for does.
    needed: bool,
    /// Where a live file of the very same content lies, as this device last heard of it.
    second: Option<String>,
    /// The digest of its content, read once.
    content: Option<String>,
    /// The queues and the drives were looked through for it.
    looked: bool,
    /// The entries and their content a server said no to last: without an answer now, that holds.
    denied: HashSet<(String, String)>,
}

impl Left {
    /// `None` when nothing lies at `path`, or a link.
    fn at(path: PathBuf) -> Option<Self> {
        let (stamp, folder) = Stamp::of_either(&path)?;
        Some(Self {
            size: if folder {
                size_below(&path)
            } else {
                stamp.size
            },
            path,
            stamp,
            folder,
            waits: false,
            needed: false,
            second: None,
            content: None,
            looked: false,
            denied: HashSet::new(),
        })
    }

    /// What the page calls it by: this file, and no other that takes its place.
    fn id(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.path.as_os_str().as_encoded_bytes());
        hasher.update(format!("\0{:?}", self.stamp));
        hex::encode(&hasher.finalize()[..12])
    }

    /// Whether it lies there as it did.
    fn stands(&self) -> bool {
        Stamp::of_either(&self.path) == Some((self.stamp.clone(), self.folder))
    }

    /// After a delete that failed: a folder may have lost a part of what was in it, and is the same one.
    fn look_again(&mut self) {
        let Some((stamp, true)) = Stamp::of_either(&self.path) else {
            return;
        };
        if self.folder && stamp.is_of(&self.stamp, true) {
            self.size = size_below(&self.path);
            self.stamp = stamp;
        }
    }

    /// The live files in `domains` with its very content; none for a folder.
    fn same_in<'f>(&mut self, domains: &'f [Files]) -> Result<Vec<Same<'f>>, FilesError> {
        let mut of_size = Vec::new();
        if self.folder {
            return Ok(of_size);
        }
        for files in domains {
            let rows = files.live_of_size(self.size)?;
            of_size.extend(rows.into_iter().map(|(entry, content)| Same {
                files,
                entry,
                content,
            }));
        }
        // A long file is read only when there is something to hold it against.
        if !of_size.is_empty() {
            let content = match &self.content {
                Some(content) => content,
                None => self.content.insert(content_of(&self.path)?),
            };
            of_size.retain(|one| one.content == *content);
        }
        Ok(of_size)
    }

    fn name(&self) -> String {
        let name = self.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }
}

/// Which file it was: a name is given anew by the next pick.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    size: u64,
    #[cfg(unix)]
    inode: (u64, u64),
}

impl Stamp {
    /// `None` for anything but a regular file; a link is none.
    fn of(path: &Path) -> Option<Self> {
        Self::of_either(path).and_then(|(stamp, folder)| (!folder).then_some(stamp))
    }

    /// Of a regular file or a folder, and whether it is one.
    fn of_either(path: &Path) -> Option<(Self, bool)> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        let stamp = || Self {
            modified: meta.modified().ok(),
            size: meta.len(),
            #[cfg(unix)]
            inode: {
                use std::os::unix::fs::MetadataExt as _;
                (meta.dev(), meta.ino())
            },
        };
        (meta.is_file() || meta.is_dir()).then(|| (stamp(), meta.is_dir()))
    }

    /// Whether it is of the same file after a move. A folder's own time and size may change with one.
    fn is_of(&self, other: &Self, folder: bool) -> bool {
        #[cfg(unix)]
        if folder {
            return self.inode == other.inode;
        }
        let _ = folder;
        self == other
    }
}

impl Picked {
    /// `own` is keeper's own folder for them, made when it is needed; `tmp` and `caches` are the
    /// app's.
    #[must_use]
    pub fn new(own: PathBuf, tmp: PathBuf, caches: PathBuf) -> Self {
        Self { own, tmp, caches }
    }

    /// Take the copy the system made at `path` into keeper's own folder, and answer where it is now.
    /// Any other path is answered as it came, and so is a copy that could not be moved: it stays
    /// where it is, and what the person does with it goes on.
    #[must_use]
    pub fn take(&self, path: &Path) -> PathBuf {
        self.taken(path).unwrap_or_else(|error| {
            tracing::warn!(%error, "files: a picked copy stays where the system put it");
            path.to_path_buf()
        })
    }

    fn taken(&self, path: &Path) -> std::io::Result<PathBuf> {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return Ok(path.to_path_buf());
        };
        // The caches' own folders lie beside a photo's copy; a document's never do.
        let copies = (Stamp::of(path).is_some() && self.is_caches(folder))
            || ((Stamp::of(path).is_some() || is_folder(path)) && self.is_choosers(folder));
        if !copies {
            return Ok(path.to_path_buf());
        }
        self.moved(path, name)
    }

    /// Move the copy at `path` into a new folder of keeper's own, out of any chooser's reach.
    fn moved(&self, path: &Path, name: &OsStr) -> std::io::Result<PathBuf> {
        let own = self.own.join(ulid::Ulid::new().to_string());
        make_private(&own)?;
        let to = own.join(name);
        if let Err(error) = std::fs::rename(path, &to) {
            let _ = std::fs::remove_dir(&own);
            return Err(error);
        }
        Ok(to)
    }

    /// Whether `folder` is the one the dialog plugin lays a photo's copy in.
    fn is_caches(&self, folder: &Path) -> bool {
        same_place(folder, &self.caches)
    }

    /// Whether `folder` is one below `tmp` that a chooser lays its copies in.
    fn is_choosers(&self, folder: &Path) -> bool {
        is_pickers(folder.file_name())
            && folder
                .parent()
                .is_some_and(|parent| same_place(parent, &self.tmp))
    }

    /// Whether `path` is a copy in keeper's own folder.
    #[must_use]
    pub fn owns(&self, path: &Path) -> bool {
        let folder = path.parent();
        folder.and_then(Path::parent) == Some(self.own.as_path())
            && folder
                .and_then(Path::file_name)
                .and_then(OsStr::to_str)
                .is_some_and(|name| ulid::Ulid::from_string(name).is_ok())
    }

    /// Delete keeper's own copy at `path`: its bytes are kept elsewhere now, by the word of whoever
    /// calls. Any other path is left alone.
    pub fn let_go(&self, path: &Path) {
        if !self.owns(path) {
            return;
        }
        if let Err(error) = delete(path) {
            tracing::warn!(%error, "files: a picked copy that is kept elsewhere is still here");
        }
    }

    /// Let the copy at `path` go when the file at `kept` holds the very same bytes, on the disk.
    pub fn kept_at(&self, path: &Path, kept: &Path) {
        if !self.owns(path) {
            return;
        }
        let same = || -> std::io::Result<bool> {
            std::fs::File::open(kept)?.sync_all()?;
            #[cfg(unix)]
            if let Some(folder) = kept.parent() {
                std::fs::File::open(folder)?.sync_all()?;
            }
            Ok(digest_file(path)? == digest_file(kept)?)
        };
        match same() {
            Ok(true) => self.let_go(path),
            Ok(false) => tracing::warn!("files: what was kept of a picked copy is not the same"),
            Err(error) => tracing::warn!(%error, "files: a picked copy could not be compared"),
        }
    }

    /// The copies that lie here now, keeper's own and the system's. Asked as keeper starts, before
    /// anybody can pick a file, it is what earlier runs left.
    #[must_use]
    pub fn left(&self) -> Vec<Left> {
        // Beside a photo's copy lie the caches' own folders and hidden files.
        let photos = entries_in(&self.caches).filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            !name.starts_with('.') && !is_folder(path)
        });
        let own = entries_in(&self.own).filter(|folder| is_folder(folder));
        let choosers =
            entries_in(&self.tmp).filter(|at| is_pickers(at.file_name()) && is_folder(at));
        let others = own.chain(choosers).flat_map(|folder| entries_in(&folder));
        let mut left: Vec<Left> = photos.chain(others).filter_map(Left::at).collect();
        left.sort_by(|one, other| one.path.cmp(&other.path));
        left
    }

    /// Delete each copy of `left` one of `domains` is sure to have, and answer what stays: `domains`
    /// are those this device has open, and `states` the files state folder of every domain, account
    /// and server it ever held one for. One queue of theirs that cannot be read keeps every copy, as
    /// a put in it may wait for any.
    #[must_use]
    pub fn settle(&self, left: Vec<Left>, domains: &[Files], states: &[PathBuf]) -> Vec<Left> {
        if left.is_empty() {
            return left;
        }
        let wanted = match Wanted::read(domains, states) {
            Ok(wanted) => wanted,
            Err(error) => {
                tracing::warn!(%error, "files: which picked copies are still needed is not known");
                return left;
            }
        };
        let mut asked: Vec<&Files> = domains.iter().filter(|files| files.linked()).collect();
        left.into_iter()
            .filter_map(|copy| {
                let again = || Wanted::read(domains, states);
                self.settled(copy, &wanted, domains, &mut asked, &again)
            })
            .collect()
    }

    /// `again` reads anew what `wanted` was when all were asked about.
    fn settled(
        &self,
        mut copy: Left,
        wanted: &Wanted,
        domains: &[Files],
        asked: &mut Vec<&Files>,
        again: &dyn Fn() -> Result<Wanted, FilesError>,
    ) -> Option<Left> {
        // It went meanwhile, or another file has its name now, which is somebody's newer pick.
        if !copy.stands() {
            return None;
        }
        copy.waits = wanted.here.contains(&tail(&copy.path));
        copy.needed = wanted.names(&copy.path);
        copy.looked = false;
        let mut gone = || -> Result<bool, FilesError> {
            copy.second = None;
            let mut same = copy.same_in(domains)?;
            let asks = !copy.needed && !asked.is_empty() && !same.is_empty();
            let had = !copy.needed && held(asked, &mut same, &mut copy.denied)?;
            // What a server said no to is no second copy.
            copy.second = same.first().map(Same::place);
            copy.looked = true;
            // The server took its time, and a put may have begun to wait for this very copy.
            if asks {
                copy.needed = again()?.names(&copy.path);
            }
            if !had || copy.needed {
                return Ok(false);
            }
            self.remove(&copy)
                .map_err(|not| FilesError::storage("picked copy", &not.error))?;
            Ok(true)
        };
        match gone() {
            Ok(true) => None,
            Ok(false) => Some(copy),
            Err(error) => {
                tracing::warn!(%error, "files: a picked copy stays, whether or not a drive has it");
                Some(copy)
            }
        }
    }

    /// Delete of `left` what the person confirmed: the copies `ids`, asked about as such with a second
    /// copy (`known`) or as one without. What is so no more stays, and so does all a put waits for;
    /// one without a second copy goes only alone, and of several each needs its server's yes now.
    /// Answers what is left and what is to be said.
    #[must_use]
    pub fn delete_asked(
        &self,
        left: Vec<Left>,
        ids: &[String],
        known: bool,
        domains: &[Files],
        states: &[PathBuf],
    ) -> (Vec<Left>, Option<String>) {
        if !known && ids.len() > 1 {
            return (left, Some(ONE_BY_ONE.to_owned()));
        }
        let mut asked: Vec<&Files> = domains.iter().filter(|files| files.linked()).collect();
        let mut said: Vec<String> = Vec::new();
        let mut stay = Vec::new();
        let mut found = false;
        for mut copy in left {
            if !ids.contains(&copy.id()) {
                stay.push(copy);
                continue;
            }
            found = true;
            if !copy.stands() {
                said.push(if std::fs::symlink_metadata(&copy.path).is_ok() {
                    format!(
                        "“{}” is not what it was, so it was left alone.",
                        copy.name()
                    )
                } else {
                    format!("“{}” was gone already.", copy.name())
                });
                continue;
            }
            match self.deleted(
                &mut copy,
                (known, ids.len() > 1),
                domains,
                &mut asked,
                states,
            ) {
                Ok(None) => continue,
                Ok(Some(why)) => said.push(why),
                Err(error) => {
                    tracing::warn!(%error, "files: a picked copy could not be deleted");
                    said.push(format!("“{}” could not be deleted.", copy.name()));
                }
            }
            stay.push(copy);
        }
        let more = said.len().saturating_sub(REASONS);
        said.truncate(REASONS);
        if more > 0 {
            let were = if more == 1 { "was" } else { "were" };
            said.push(format!("{more} more {were} not deleted."));
        }
        // keeper may have let it go by itself since it was named.
        if !found {
            said.push("What you asked about is not in the list any more.".to_owned());
        }
        (stay, (!said.is_empty()).then(|| said.join(" ")))
    }

    /// `None` once it is off the disk, else why it stays; `many` when it was asked about with others.
    fn deleted(
        &self,
        copy: &mut Left,
        (known, many): (bool, bool),
        domains: &[Files],
        asked: &mut Vec<&Files>,
        states: &[PathBuf],
    ) -> Result<Option<String>, FilesError> {
        if known {
            let mut same = copy.same_in(domains)?;
            // A server that answers is believed. One that does not leaves what was last heard, which is
            // enough for the one copy a person read about, and for several together never.
            if !held(asked, &mut same, &mut copy.denied)? {
                copy.second = same.first().map(Same::place);
                let name = copy.name();
                if copy.second.is_none() {
                    return Ok(Some(format!(
                        "keeper finds no second copy of “{name}” now, so it stays."
                    )));
                }
                if many {
                    return Ok(Some(format!(
                        "Your drives could not be asked about “{name}”, so it stays."
                    )));
                }
            }
        }
        // Right before it goes, as a put may have begun to wait for it.
        copy.needed = Wanted::read(domains, states)?.names(&copy.path);
        if copy.needed {
            return Ok(Some(format!(
                "An upload still needs “{}”, so it stays.",
                copy.name()
            )));
        }
        match self.remove(copy) {
            Ok(()) => Ok(None),
            Err(NotDeleted { begun: true, error }) if copy.folder => {
                tracing::warn!(%error, "files: a picked folder could not be deleted whole");
                copy.look_again();
                Ok(Some(format!(
                    "“{}” could not be deleted whole, and a part of it may be gone.",
                    copy.name()
                )))
            }
            Err(NotDeleted { error, .. }) => Err(FilesError::storage("picked copy", &error)),
        }
    }

    /// Delete `copy` and nothing else that may have taken its name: one of the system's is moved out
    /// of the chooser's reach, looked at again, and only then deleted.
    fn remove(&self, copy: &Left) -> Result<(), NotDeleted> {
        let begun = |error| NotDeleted { begun: true, error };
        let (path, delete) = (&copy.path, if copy.folder { delete_folder } else { delete });
        let Some(name) = path.file_name() else {
            return Ok(());
        };
        if self.owns(path) {
            return delete(path).map_err(begun);
        }
        let at = self.moved(path, name)?;
        // Nothing is replaced: where the name is taken again, it stays here, and is among what is left
        // at the next start.
        let back = || {
            let back = crate::put::rename_no_clobber(&at, path);
            if let Some(folder) = at.parent() {
                let _ = std::fs::remove_dir(folder);
            }
            back
        };
        let moved = Stamp::of_either(&at);
        if !moved.is_some_and(|(stamp, folder)| {
            folder == copy.folder && stamp.is_of(&copy.stamp, folder)
        }) {
            return Ok(back()?);
        }
        delete(&at).map_err(|error| {
            let _ = back();
            begun(error)
        })
    }
}

/// Why a copy is still there after [`Picked::remove`].
#[derive(Debug)]
struct NotDeleted {
    /// Its deleting had begun: of a folder a part may be gone.
    begun: bool,
    error: std::io::Error,
}

impl From<std::io::Error> for NotDeleted {
    fn from(error: std::io::Error) -> Self {
        Self {
            begun: false,
            error,
        }
    }
}

/// Delete the document at `path` that is a folder, and the folder it alone was in.
fn delete_folder(path: &Path) -> std::io::Result<()> {
    std::fs::remove_dir_all(path)?;
    if let Some(folder) = path.parent() {
        let _ = std::fs::remove_dir(folder);
    }
    Ok(())
}

/// Delete keeper's own copy at `path` and the folder it alone was in.
fn delete(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    if let Some(folder) = path.parent() {
        let _ = std::fs::remove_dir(folder);
    }
    Ok(())
}

/// Whether `name` is a folder of `tmp` a chooser lays its copies in.
fn is_pickers(name: Option<&OsStr>) -> bool {
    name.and_then(OsStr::to_str).is_some_and(|name| {
        name.ends_with("-Inbox") || WEB_VIEW.iter().any(|begin| name.starts_with(begin))
    })
}

/// Whether both are one folder: `/var` is a link to `/private/var` on a phone, and either may be said.
fn same_place(one: &Path, other: &Path) -> bool {
    match (one.canonicalize(), other.canonicalize()) {
        (Ok(one), Ok(other)) => one == other,
        _ => false,
    }
}

/// Whether a folder lies at `path`; a link to one is none.
fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn entries_in(at: &Path) -> impl Iterator<Item = PathBuf> {
    let entries = std::fs::read_dir(at).into_iter().flatten();
    entries.filter_map(Result::ok).map(|entry| entry.path())
}

/// The bytes of the files below the folder `at`.
fn size_below(at: &Path) -> u64 {
    let mut folders = vec![at.to_path_buf()];
    let mut size = 0;
    while let Some(folder) = folders.pop() {
        for path in entries_in(&folder) {
            match Stamp::of(&path) {
                Some(stamp) => size += stamp.size,
                None if is_folder(&path) => folders.push(path),
                None => {}
            }
        }
    }
    size
}

fn make_private(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(folder)
}

/// A file's folder and its own name: what is left of a path when an update renames the app's
/// container. Folded, as a phone's disk takes two spellings of one name for one file.
type Tail = (String, String);

fn tail(path: &Path) -> Tail {
    let fold = |name: Option<&OsStr>| name_fold(&name.unwrap_or_default().to_string_lossy());
    (
        fold(path.parent().and_then(Path::file_name)),
        fold(path.file_name()),
    )
}

/// The files the puts of this device still read, and every folder above each: a document that is a
/// folder is sent file by file.
struct Wanted {
    /// Of the domains it has open, whose drives say what waits.
    here: HashSet<Tail>,
    /// Of every one it ever held: another server's or account's sends when the person is back there.
    anywhere: HashSet<Tail>,
}

impl Wanted {
    fn read(domains: &[Files], states: &[PathBuf]) -> Result<Self, FilesError> {
        let mut wanted = Self {
            here: HashSet::new(),
            anywhere: HashSet::new(),
        };
        for files in domains {
            read_by(&files.queue, &mut wanted.here)?;
        }
        for state in states {
            // Also what is laid by of a domain that was left: it goes out if the person is back.
            let laid_by = crate::local::laid_by::queues_under(state)?;
            for file in laid_by.into_iter().chain([Layout::under(state).queue_file]) {
                read_by(&Queue::new(file), &mut wanted.anywhere)?;
            }
        }
        Ok(wanted)
    }

    fn names(&self, path: &Path) -> bool {
        let tail = tail(path);
        self.here.contains(&tail) || self.anywhere.contains(&tail)
    }
}

/// Add what the puts in `queue` read, whosever they are.
fn read_by(queue: &Queue, wanted: &mut HashSet<Tail>) -> Result<(), FilesError> {
    for pending in queue.load_raw_nofollow()? {
        if let Some(PendingBody::Source(source)) = &pending.body {
            wanted.extend(source.ancestors().map(tail));
        }
    }
    Ok(())
}

/// A live file, as this device knows it, of the very content of a copy.
struct Same<'f> {
    files: &'f Files,
    entry: String,
    content: String,
}

impl Same<'_> {
    /// Where it lies, for the person.
    fn place(&self) -> String {
        let entry = self.files.entry(&self.entry).ok().flatten();
        match entry.and_then(|entry| self.files.path_of(&entry).ok()) {
            Some((drive, path)) => format!("“{path}” of {drive}"),
            None => "one of your drives".to_owned(),
        }
    }
}

/// Whether one of the `asked` domains is sure to have one of `same`. What its server says no to is taken
/// out of `same` and kept in `denied`, which counts until it says yes; one that does not answer is
/// asked no more.
fn held(
    asked: &mut Vec<&Files>,
    same: &mut Vec<Same<'_>>,
    denied: &mut HashSet<(String, String)>,
) -> Result<bool, FilesError> {
    let mut at = 0;
    while let Some(one) = same.get(at) {
        let place = asked
            .iter()
            .position(|files| std::ptr::eq(*files, one.files));
        let answer = match place {
            Some(_) => one.files.server_has(&one.entry, &one.content)?,
            None => None,
        };
        let named = (one.entry.clone(), one.content.clone());
        match (answer, place) {
            (Some(true), _) => {
                denied.remove(&named);
                return Ok(true);
            }
            (Some(false), _) => {
                denied.insert(named.clone());
            }
            (None, Some(place)) => {
                asked.remove(place);
            }
            (None, None) => {}
        }
        if denied.contains(&named) {
            same.remove(at);
        } else {
            at += 1;
        }
    }
    Ok(false)
}

fn content_of(path: &Path) -> Result<String, FilesError> {
    let (hex, _) = digest_file(path).map_err(|error| FilesError::storage("picked copy", &error))?;
    Ok(format!("sha256:{hex}"))
}

impl Files {
    /// Whether this domain's server can be asked now.
    fn linked(&self) -> bool {
        self.transfer.is_some() && self.source.replica.state().link == LinkState::Connected
    }

    /// The domain's live files of `size` bytes, as this device knows them: each one's entry and
    /// content.
    fn live_of_size(&self, size: u64) -> Result<Vec<(String, String)>, FilesError> {
        let rows = self.source.replica.query(
            "SELECT id, content_id FROM files_entries WHERE domain = ? AND size = ? \
             AND lifecycle = 'live'",
            &[json!(self.at().domain), json!(size)],
        )?;
        let text = |row: &serde_json::Map<String, serde_json::Value>, name: &str| {
            row.get(name)?.as_str().map(str::to_owned)
        };
        Ok(rows
            .iter()
            .filter_map(|row| Some((text(row, "id")?, text(row, "content_id")?)))
            .collect())
    }

    /// Whether the server says now that `entry` names `content` and its store holds it, as before a
    /// file kept here is let go: what this device knows may be old. `None` when it does not answer.
    fn server_has(&self, entry: &str, content: &str) -> Result<Option<bool>, FilesError> {
        let Some(transfer) = self.transfer.as_ref().filter(|_| self.linked()) else {
            return Ok(None);
        };
        match transfer.prove_held(content, DownloadReference::Entry { entry_id: entry }) {
            // An older version is granted too: the row again, which may be newer by now.
            Ok(()) => self.is_live_with(entry, content).map(Some),
            Err(
                ReplicaError::Rejected { .. }
                | ReplicaError::Remote {
                    retryable: false, ..
                },
            ) => Ok(Some(false)),
            Err(_) => Ok(None),
        }
    }

    fn is_live_with(&self, entry: &str, content: &str) -> Result<bool, FilesError> {
        Ok(self.entry(entry)?.is_some_and(|entry| {
            entry.lifecycle == Lifecycle::Live && entry.content_id.as_deref() == Some(content)
        }))
    }

    /// After an upload of `sources` that answered `run`: let each of keeper's own copies among them
    /// go whose very bytes are in an entry the upload made. Those a put took and that stay are
    /// answered, for [`Picked::settle`]: they wait, or the server's word has not come. After a
    /// refusal or a skip only those that wait are, as the person may send the others again. `states`
    /// as there.
    #[must_use]
    pub fn let_go_sent(
        &self,
        picked: &Picked,
        sources: &[String],
        run: &UploadRunVm,
        states: &[PathBuf],
    ) -> Vec<Left> {
        let wanted = match Wanted::read(std::slice::from_ref(self), states) {
            Ok(wanted) => wanted,
            Err(error) => {
                tracing::warn!(%error, "files: which picked copies are still needed is not known");
                return Vec::new();
            }
        };
        let taken = |outcome: &UploadOutcomeVm| {
            !matches!(
                outcome.kind,
                UploadOutcomeKind::Refused | UploadOutcomeKind::Skipped
            )
        };
        let all_taken = run.outcomes.iter().all(taken);
        let made: Vec<&str> = run
            .outcomes
            .iter()
            .filter_map(|outcome| outcome.entry_id.as_deref())
            .collect();
        let mut stay = Vec::new();
        for path in sources.iter().filter_map(|raw| source_path(raw)) {
            if !picked.owns(&path) || is_folder(&path) {
                continue;
            }
            let waits = wanted.here.contains(&tail(&path));
            let arrived = !wanted.names(&path)
                && self.holds_in(&path, &made).unwrap_or_else(|error| {
                    tracing::warn!(%error, "files: whether an uploaded copy arrived is not known");
                    false
                });
            if arrived {
                picked.let_go(&path);
            } else if waits || all_taken {
                let needed = wanted.names(&path);
                stay.extend(Left::at(path).map(|copy| Left {
                    waits,
                    needed,
                    ..copy
                }));
            }
        }
        stay
    }

    fn holds_in(&self, path: &Path, entries: &[&str]) -> Result<bool, FilesError> {
        if entries.is_empty() {
            return Ok(false);
        }
        let content = content_of(path)?;
        for entry in entries {
            if self.is_live_with(entry, &content)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Said when several copies without a second one are asked to go at once.
const ONE_BY_ONE: &str = "A copy keeper knows no second one of is deleted only by itself.";

/// The picked copies keeper leaves alone, for the person.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PickedLeftVm {
    /// What there is to say; `null` when there is none.
    pub sentence: Option<String>,
    /// The longest first, as many as are worth naming.
    pub files: Vec<PickedCopyVm>,
    /// How many more there are than `files` names; `null` when none.
    pub more: Option<String>,
    /// All that have a second copy, when there are several.
    pub all: Option<PickedAskVm>,
    /// Why something the person asked to delete stays.
    pub said: Option<String>,
    /// keeper looks through the drives now: what it finds is told then, and nothing can be deleted.
    pub looking: bool,
}

/// One copy that is left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PickedCopyVm {
    pub id: String,
    /// Its name and size, and why it cannot be deleted now.
    pub text: String,
    /// How it is deleted; `null` while an upload needs it, or before keeper looked.
    pub ask: Option<PickedAskVm>,
}

/// What the person confirms before copies go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PickedAskVm {
    pub label: String,
    pub question: String,
    /// Whether keeper knows a second copy, and what that means.
    pub says: String,
    pub ids: Vec<String>,
    /// It was asked with a second copy: without one now, nothing goes.
    pub known: bool,
}

fn ask_of(copy: &Left) -> PickedAskVm {
    // Two copies may have one name: the size tells them apart as well as anything on screen does.
    let (name, size) = (copy.name(), size_text(copy.size));
    PickedAskVm {
        label: format!("Delete the copy of {name}, {size}"),
        question: format!("Delete the copy of “{name}” ({size})?"),
        says: match (&copy.second, copy.folder) {
            (Some(place), _) => format!(
                "The same content is in {place}, as this device last heard; keeper could not make sure \
                 of it. If it is gone there, this can be the last one. This cannot be undone."
            ),
            (None, false) => "keeper finds no second copy of it in the drives it can read now. It may \
                              be in a chat you sent it to; if not, this can be the last one. This \
                              cannot be undone."
                .to_owned(),
            (None, true) => "It is a folder, which keeper cannot compare with your drives, so this \
                             can be the last one. This cannot be undone."
                .to_owned(),
        },
        ids: vec![copy.id()],
        known: copy.second.is_some(),
    }
}

/// What to tell the person of `left`; one a put waits to send is told by its drive. `said` is what
/// came of the last delete, `looking` whether [`Picked::settle`] is at work on them.
#[must_use]
pub fn left_vm(left: &[Left], said: Option<String>, looking: bool) -> PickedLeftVm {
    let mut kept: Vec<&Left> = left
        .iter()
        .filter(|copy| !copy.waits && copy.stands())
        .collect();
    if kept.is_empty() {
        return PickedLeftVm {
            said,
            ..PickedLeftVm::default()
        };
    }
    kept.sort_by_key(|copy| std::cmp::Reverse(copy.size));
    let size = |copies: &[&Left]| size_text(copies.iter().map(|copy| copy.size).sum());
    let copies = count_text(
        kept.len(),
        "copy of a file you picked is",
        "copies of files you picked are",
    );
    let twice: Vec<&Left> = kept
        .iter()
        .copied()
        .filter(|copy| copy.second.is_some() && copy.looked && !copy.needed)
        .collect();
    let others = kept.len() - twice.len();
    let all = (twice.len() > 1 && !looking).then(|| PickedAskVm {
        label: format!("Delete the {} with a second copy", twice.len()),
        question: format!("Delete {} copies ({})?", twice.len(), size(&twice)),
        says: format!(
            "keeper asks your drives about each once more, and only what they have goes. The rest \
             stays.{}",
            if others == 0 {
                String::new()
            } else {
                format!(" {others} without a second copy, or still needed, are not among them.")
            }
        ),
        ids: twice.iter().map(|copy| copy.id()).collect(),
        known: true,
    });
    PickedLeftVm {
        // Whatever kept it: no drive has it, one could not be asked, or a folder has no one content.
        sentence: Some(format!(
            "{copies} still on this device ({}). keeper deletes such a copy by itself only when it is \
             sure that one of your drives has the same content. What you sent in a chat is counted \
             here too.",
            size(&kept)
        )),
        files: kept
            .iter()
            .take(NAMED)
            .map(|copy| {
                let text = format!("{}, {}", copy.name(), size_text(copy.size));
                PickedCopyVm {
                    id: copy.id(),
                    text: match (copy.needed, copy.looked) {
                        (true, _) => format!("{text}. An upload still needs it."),
                        (false, false) if !looking => {
                            format!("{text}. keeper could not look for a second copy yet.")
                        }
                        (false, _) => text,
                    },
                    ask: (copy.looked && !copy.needed && !looking).then(|| ask_of(copy)),
                }
            })
            .collect(),
        more: (kept.len() > NAMED)
            .then(|| format!("And {} more, none of them longer.", kept.len() - NAMED)),
        all,
        said,
        looking,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Phone {
        dir: tempfile::TempDir,
        picked: Picked,
    }

    fn phone() -> Phone {
        let dir = tempfile::tempdir().expect("tempdir");
        for folder in [
            "tmp/dev.example-Inbox",
            "tmp/WKFileUploadPanel-a1",
            "Caches/web",
        ] {
            fs::create_dir_all(dir.path().join(folder)).expect("folder");
        }
        let at = |name: &str| dir.path().join(name);
        let picked = Picked::new(at("data/picked"), at("tmp"), at("Caches"));
        Phone { dir, picked }
    }

    impl Phone {
        fn put(&self, rel: &str, bytes: &[u8]) -> PathBuf {
            let path = self.dir.path().join(rel);
            fs::write(&path, bytes).expect("write");
            path
        }

        fn names(&self) -> Vec<String> {
            let left = self.picked.left();
            let name = |copy: &Left| {
                copy.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            };
            left.iter().filter_map(name).collect()
        }
    }

    fn texts(vm: &PickedLeftVm) -> Vec<&str> {
        vm.files.iter().map(|copy| copy.text.as_str()).collect()
    }

    #[test]
    fn two_picks_of_one_name_are_two_files() {
        let phone = phone();
        let inbox = "tmp/dev.example-Inbox/a.pdf";
        let first = phone.picked.take(&phone.put(inbox, b"one"));
        let second = phone.picked.take(&phone.put(inbox, b"two"));
        assert_ne!(first, second);
        assert_eq!(fs::read(&first).expect("first"), b"one");
        assert_eq!(fs::read(&second).expect("second"), b"two");
        assert_eq!(first.file_name(), second.file_name());
        assert!(phone.picked.owns(&first) && phone.picked.owns(&second));
        assert!(!phone.dir.path().join(inbox).exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let folder = fs::metadata(first.parent().expect("folder")).expect("metadata");
            assert_eq!(folder.permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn a_photo_and_the_web_views_copy_are_taken_and_a_persons_own_file_never_is() {
        let phone = phone();
        for rel in ["Caches/IMG_1.jpg", "tmp/WKFileUploadPanel-a1/b.png"] {
            assert!(phone.picked.owns(&phone.picked.take(&phone.put(rel, b"x"))));
        }
        fs::create_dir_all(phone.dir.path().join("Documents/x-Inbox")).expect("folder");
        for rel in [
            "mine.txt",
            "Documents/x-Inbox/mine.txt",
            "Caches/web/mine.txt",
            "tmp/mine.txt",
        ] {
            let path = phone.put(rel, b"mine");
            assert_eq!(phone.picked.take(&path), path, "{rel}");
            phone.picked.let_go(&path);
            phone.picked.kept_at(&path, &path);
            assert!(path.exists(), "{rel}");
        }
        // A copy that is not there is answered as it came: whoever reads it says so.
        let gone = phone.dir.path().join("tmp/dev.example-Inbox/gone.pdf");
        assert_eq!(phone.picked.take(&gone), gone);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_among_the_copies_is_not_followed_and_the_other_spelling_of_tmp_is_the_same_place() {
        let phone = phone();
        let mine = phone.put("mine.txt", b"mine");
        let link = phone.dir.path().join("tmp/dev.example-Inbox/link.txt");
        std::os::unix::fs::symlink(&mine, &link).expect("link");
        assert_eq!(phone.picked.take(&link), link);
        assert!(phone.names().is_empty());

        phone.put("tmp/dev.example-Inbox/a.pdf", b"a");
        let other = phone.dir.path().join("private");
        std::os::unix::fs::symlink(phone.dir.path(), &other).expect("link");
        let said = other.join("tmp/dev.example-Inbox/a.pdf");
        assert!(phone.picked.owns(&phone.picked.take(&said)));
    }

    #[test]
    fn a_copy_goes_with_its_folder_and_only_when_what_was_kept_is_the_same() {
        let phone = phone();
        let copy = phone.picked.take(&phone.put("Caches/a.jpg", b"photo"));
        let other = phone.put("other.jpg", b"cut o");
        phone.picked.kept_at(&copy, &other);
        phone
            .picked
            .kept_at(&copy, &phone.dir.path().join("nowhere.jpg"));
        assert!(copy.exists());
        let kept = phone.put("kept.jpg", b"photo");
        phone.picked.kept_at(&copy, &kept);
        assert!(!copy.exists() && !copy.parent().expect("folder").exists());
        assert!(kept.exists());
        // Again is nothing.
        phone.picked.let_go(&copy);
    }

    #[test]
    fn what_is_left_is_every_copy_and_nothing_of_the_caches_own() {
        let phone = phone();
        let taken = phone.put("tmp/dev.example-Inbox/taken.pdf", b"taken");
        let _ = phone.picked.take(&taken);
        for rel in [
            "tmp/dev.example-Inbox/old.pdf",
            "tmp/WKFileUploadPanel-a1/photo.jpg",
            "Caches/IMG_1.jpg",
            "Caches/.hidden",
            "Caches/web/cache.db",
            "tmp/other",
        ] {
            phone.put(rel, b"x");
        }
        let mut names = phone.names();
        names.sort();
        assert_eq!(names, ["IMG_1.jpg", "old.pdf", "photo.jpg", "taken.pdf"]);
    }

    #[test]
    fn a_document_that_is_a_folder_is_taken_whole_told_and_never_deleted() {
        let phone = phone();
        let inbox = phone.dir.path().join("tmp/dev.example-Inbox");
        fs::create_dir_all(inbox.join("Talk.key/Data")).expect("folder");
        phone.put("tmp/dev.example-Inbox/Talk.key/Data/a.jpg", b"abcd");
        phone.put("tmp/dev.example-Inbox/Talk.key/index", b"ef");
        let taken = phone.picked.take(&inbox.join("Talk.key"));
        assert!(phone.picked.owns(&taken) && taken.join("Data/a.jpg").exists());
        phone.picked.let_go(&taken);
        let left = phone.picked.settle(phone.picked.left(), &[], &[]);
        let vm = left_vm(&left, None, false);
        assert_eq!(texts(&vm), ["Talk.key, 6 bytes"]);
        let ask = vm.files[0].ask.clone().expect("it can be deleted");
        assert!(!ask.known && ask.says.contains("It is a folder"));
        assert!(taken.join("Data/a.jpg").exists());
        // One that cannot go whole stays in the list, and can be asked for again.
        #[cfg(unix)]
        let (left, ask) = {
            use std::os::unix::fs::PermissionsExt as _;
            let shut =
                |mode| fs::set_permissions(taken.join("Data"), fs::Permissions::from_mode(mode));
            shut(0o555).expect("read-only");
            let (left, said) = phone.picked.delete_asked(left, &ask.ids, false, &[], &[]);
            shut(0o755).expect("restore");
            assert!(said.expect("why").contains("could not be deleted whole"));
            assert!(taken.join("Data/a.jpg").exists());
            let vm = left_vm(&left, None, false);
            (left, vm.files[0].ask.clone().expect("again"))
        };
        // The person can, and the folder keeper made for it goes too.
        let (left, said) = phone.picked.delete_asked(left, &ask.ids, false, &[], &[]);
        assert_eq!((left.len(), said), (0, None));
        assert!(!taken.exists() && !taken.parent().expect("folder").exists());
        // A folder of the caches is nobody's document.
        let caches = phone.dir.path().join("Caches/web");
        assert_eq!(phone.picked.take(&caches), caches);
    }

    #[test]
    fn the_longest_fifty_are_named_and_three_reasons_said() {
        let phone = phone();
        for at in 0..53_usize {
            phone.put(&format!("Caches/{at:02}.jpg"), &vec![0; at + 1]);
        }
        let left = phone.picked.settle(phone.picked.left(), &[], &[]);
        let vm = left_vm(&left, None, false);
        assert_eq!((vm.files.len(), left.len()), (50, 53));
        assert_eq!(vm.more.as_deref(), Some("And 3 more, none of them longer."));
        // Five asked for as if they had a second copy: none goes, and not every reason is said.
        let ids: Vec<String> = left[..5].iter().map(Left::id).collect();
        let (left, said) = phone.picked.delete_asked(left, &ids, true, &[], &[]);
        let said = said.expect("why");
        assert_eq!(said.matches("finds no second copy").count(), 3);
        assert!(said.ends_with("2 more were not deleted.") && left.len() == 53);
        // What nobody ever named deletes nothing, and does not say that it did.
        let (left, said) = phone
            .picked
            .delete_asked(left, &["nobody".to_owned()], false, &[], &[]);
        assert_eq!(
            (left.len(), said.as_deref()),
            (
                53,
                Some("What you asked about is not in the list any more.")
            )
        );
    }

    #[test]
    fn a_folder_that_went_in_part_is_the_same_one_and_a_newer_file_is_not() {
        let phone = phone();
        let talk = phone.dir.path().join("tmp/dev.example-Inbox/Talk.key");
        fs::create_dir(&talk).expect("folder");
        for (name, bytes) in [("index", &b"ab"[..]), ("data", b"cdef")] {
            fs::write(talk.join(name), bytes).expect("write");
        }
        // Long ago, so that what goes now is seen in its time.
        let handle = fs::File::open(&talk).expect("open");
        handle.set_modified(SystemTime::UNIX_EPOCH).expect("time");
        let file = phone.put("Caches/a.jpg", b"old");
        let mut left = phone.picked.left();
        let at = left.iter().position(|copy| copy.folder).expect("folder");
        fs::remove_file(talk.join("index")).expect("a part");
        fs::rename(phone.put("tmp/new", b"newer"), file).expect("rename");
        assert!(left.iter().all(|copy| !copy.stands()));
        left.iter_mut().for_each(Left::look_again);
        assert!(left[at].stands() && left[at].size == 4);
        assert_eq!(left.iter().filter(|copy| copy.stands()).count(), 1);
    }

    /// One of the system's own is taken out of the chooser's reach before it goes.
    #[test]
    fn a_folder_in_the_inbox_goes_and_a_newer_one_of_its_name_does_not() {
        let phone = phone();
        let inbox = phone.dir.path().join("tmp/dev.example-Inbox");
        let pick = |bytes: &[u8]| {
            fs::create_dir_all(inbox.join("Talk.key")).expect("folder");
            phone.put("tmp/dev.example-Inbox/Talk.key/index", bytes);
        };
        pick(b"old");
        let old = phone.picked.settle(phone.picked.left(), &[], &[]);
        fs::rename(inbox.join("Talk.key"), phone.dir.path().join("away")).expect("rename");
        pick(b"new");
        phone.picked.remove(&old[0]).expect("remove");
        assert_eq!(
            fs::read(inbox.join("Talk.key/index")).expect("read"),
            b"new"
        );

        let new = phone.picked.settle(phone.picked.left(), &[], &[]);
        let ids = [new[0].id()];
        // Where it cannot even be taken out of there, nothing of it is gone, and nothing else is said.
        #[cfg(unix)]
        let new = {
            use std::os::unix::fs::PermissionsExt as _;
            let own = phone.dir.path().join("data/picked");
            let shut = |mode| fs::set_permissions(&own, fs::Permissions::from_mode(mode));
            shut(0o555).expect("read-only");
            let (left, said) = phone.picked.delete_asked(new, &ids, false, &[], &[]);
            shut(0o755).expect("restore");
            assert_eq!(said.as_deref(), Some("“Talk.key” could not be deleted."));
            assert!(inbox.join("Talk.key/index").exists());
            left
        };
        let (left, said) = phone.picked.delete_asked(new, &ids, false, &[], &[]);
        assert_eq!((left.len(), said), (0, None));
        assert!(!inbox.join("Talk.key").exists() && phone.names().is_empty());
    }

    #[test]
    fn with_no_drive_to_ask_nothing_is_deleted_and_the_person_is_told() {
        let phone = phone();
        phone.put("tmp/dev.example-Inbox/a.pdf", &[0; 1500]);
        phone.put("Caches/b.jpg", b"b");
        // Before keeper looked, it knows of no second copy and offers nothing.
        let vm = left_vm(&phone.picked.left(), None, false);
        assert!(vm.all.is_none() && vm.files.iter().all(|copy| copy.ask.is_none()));
        assert!(texts(&vm)[0].ends_with("keeper could not look for a second copy yet."));
        let left = phone.picked.settle(phone.picked.left(), &[], &[]);
        assert_eq!(left.len(), 2);
        assert_eq!(phone.names().len(), 2);
        let vm = left_vm(&left, None, false);
        assert_eq!(texts(&vm), ["a.pdf, 1.5 KB", "b.jpg, 1 byte"]);
        assert_eq!(vm.all, None);
        assert_eq!(
            vm.sentence.as_deref(),
            Some(
                "2 copies of files you picked are still on this device (1.5 KB). keeper deletes \
                 such a copy by itself only when it is sure that one of your drives has the same \
                 content. What you sent in a chat is counted here too."
            )
        );
        let one = left_vm(&left[..1], None, false)
            .sentence
            .expect("a sentence");
        assert!(one.starts_with("1 copy of a file you picked is still on this device ("));

        let waiting = Left {
            waits: true,
            ..left[0].clone()
        };
        assert_eq!(left_vm(&[waiting], None, false), PickedLeftVm::default());
    }

    #[test]
    fn a_newer_pick_under_the_old_name_is_not_what_was_left() {
        let phone = phone();
        let inbox = "tmp/dev.example-Inbox/a.pdf";
        phone.put(inbox, b"old");
        let left = phone.picked.left();
        // Written beside it and moved over it, as the system lays one there.
        fs::rename(phone.put("tmp/new", b"newer"), phone.dir.path().join(inbox)).expect("rename");
        phone.picked.remove(&left[0]).expect("remove");
        assert_eq!(
            phone.names(),
            ["a.pdf"],
            "back under its name, and nowhere else"
        );
        assert_eq!(
            fs::read(phone.dir.path().join(inbox)).expect("read"),
            b"newer"
        );
        assert!(phone.picked.settle(left, &[], &[]).is_empty());
        assert_eq!(
            fs::read(phone.dir.path().join(inbox)).expect("read"),
            b"newer"
        );
    }
}
