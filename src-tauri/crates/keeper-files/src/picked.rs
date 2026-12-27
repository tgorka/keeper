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
//! ([`Picked::let_go`], [`Picked::kept_at`], [`Files::let_go_sent`]), or, for what an earlier run or
//! an earlier keeper left, when a drive names a live file with the very same content and nothing
//! waits to send it ([`Picked::settle`]). Everything else stays, and is told to the person
//! ([`left_vm`]).
//!
//! On a computer the chooser answers the person's own file. Nothing here touches one: only what
//! lies in the folders [`Picked`] was given is ever moved or deleted.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use keeper_files_api::rows::Lifecycle;
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::cache::digest_file;
use crate::organise::{count_text, size_text, source_path, UploadRunVm};
use crate::queue::PendingBody;
use crate::{Files, FilesError};

/// The folders under `tmp` the web view's chooser makes, by how their names begin.
const WEB_VIEW: [&str; 3] = ["WKFileUploadPanel-", "WKWebFileUpload-", "WKVideoUpload-"];

/// How the name of a copy begins while it is deleted: out of the picker's reach first.
const GOING: &str = ".keeper-going-";

/// The most copies named to the person; all are counted.
const NAMED: usize = 50;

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
    /// A put still waits to send it.
    pub waits: bool,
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
        let meta = std::fs::symlink_metadata(path).ok()?;
        meta.is_file().then(|| Self {
            modified: meta.modified().ok(),
            size: meta.len(),
            #[cfg(unix)]
            inode: {
                use std::os::unix::fs::MetadataExt as _;
                (meta.dev(), meta.ino())
            },
        })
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
        if Stamp::of(path).is_none() || !self.is_systems(folder) {
            return Ok(path.to_path_buf());
        }
        let own = self.own.join(ulid::Ulid::new().to_string());
        make_private(&own)?;
        let to = own.join(name);
        if let Err(error) = std::fs::rename(path, &to) {
            let _ = std::fs::remove_dir(&own);
            return Err(error);
        }
        Ok(to)
    }

    /// Whether the system lays picked copies in `folder`.
    fn is_systems(&self, folder: &Path) -> bool {
        // `/var` is a link to `/private/var` on a phone, and either may be said.
        let (Ok(folder), tmp, caches) = (
            folder.canonicalize(),
            self.tmp.canonicalize().ok(),
            self.caches.canonicalize().ok(),
        ) else {
            return false;
        };
        caches.is_some_and(|caches| caches == folder)
            || (tmp.is_some()
                && folder.parent() == tmp.as_deref()
                && is_pickers(folder.file_name()))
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
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(%error, "files: a picked copy that is kept elsewhere is still here");
            }
            _ => {
                if let Some(folder) = path.parent() {
                    let _ = std::fs::remove_dir(folder);
                }
            }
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
        let mut folders = vec![self.caches.clone()];
        folders.extend(folders_in(&self.own, |_| true));
        folders.extend(folders_in(&self.tmp, |name| is_pickers(Some(name))));
        let mut left: Vec<Left> = folders
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flat_map(|entries| entries.filter_map(Result::ok))
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') || name.starts_with(GOING)
            })
            .filter_map(|entry| {
                let path = entry.path();
                Stamp::of(&path).map(|stamp| Left {
                    path,
                    size: stamp.size,
                    stamp,
                    waits: false,
                })
            })
            .collect();
        left.sort_by(|one, other| one.path.cmp(&other.path));
        left
    }

    /// Delete each copy of `left` that one of `domains` has: a live file of a drive with the very
    /// same content, which the server took. What stays is answered. `domains` are all this device
    /// holds: one that cannot answer keeps every copy, as a put of its own may wait for it.
    #[must_use]
    pub fn settle(&self, left: Vec<Left>, domains: &[Files]) -> Vec<Left> {
        left.into_iter()
            .filter_map(|copy| self.settled(copy, domains))
            .collect()
    }

    fn settled(&self, mut copy: Left, domains: &[Files]) -> Option<Left> {
        // It went meanwhile, or another file has its name now, which is somebody's newer pick.
        if Stamp::of(&copy.path).as_ref() != Some(&copy.stamp) {
            return None;
        }
        let known = || -> Result<(bool, bool), FilesError> {
            let mut same_size = HashSet::new();
            for files in domains {
                if files.waits_for_copy(&copy.path)? {
                    return Ok((true, false));
                }
                same_size.extend(files.live_contents_of_size(copy.size)?);
            }
            // A long file is read only when there is something to hold it against.
            if same_size.is_empty() {
                return Ok((false, false));
            }
            let (hex, _) = digest_file(&copy.path)
                .map_err(|error| FilesError::storage("picked copy", &error))?;
            Ok((false, same_size.contains(&format!("sha256:{hex}"))))
        };
        let (waits, had) = known().unwrap_or_else(|error| {
            tracing::warn!(%error, "files: whether a picked copy is still needed is not known");
            (copy.waits, false)
        });
        copy.waits = waits;
        if !had {
            return Some(copy);
        }
        match self.remove(&copy) {
            Ok(()) => None,
            Err(error) => {
                tracing::warn!(%error, "files: a picked copy a drive has is still here");
                Some(copy)
            }
        }
    }

    /// Delete `copy` and no other file that may have taken its name: it is moved out of the picker's
    /// reach, looked at again, and only then deleted.
    fn remove(&self, copy: &Left) -> std::io::Result<()> {
        let Some(folder) = copy.path.parent() else {
            return Ok(());
        };
        let going = folder.join(format!("{GOING}{}", ulid::Ulid::new()));
        std::fs::rename(&copy.path, &going)?;
        if Stamp::of(&going).as_ref() != Some(&copy.stamp) {
            // Nothing is replaced: where the name is taken again, it stays under this one, and is
            // among what is left.
            return crate::put::rename_no_clobber(&going, &copy.path);
        }
        std::fs::remove_file(&going)?;
        // Its own folder goes with it; one with anything in it does not.
        if folder != self.caches {
            let _ = std::fs::remove_dir(folder);
        }
        Ok(())
    }
}

/// Whether `name` is a folder of `tmp` a chooser lays its copies in.
fn is_pickers(name: Option<&OsStr>) -> bool {
    name.and_then(OsStr::to_str).is_some_and(|name| {
        name.ends_with("-Inbox") || WEB_VIEW.iter().any(|begin| name.starts_with(begin))
    })
}

fn folders_in(at: &Path, wanted: impl Fn(&OsStr) -> bool) -> Vec<PathBuf> {
    std::fs::read_dir(at)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| wanted(&entry.file_name()))
        .map(|entry| entry.path())
        .collect()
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

/// A file's own name and its folder's: what is left of a path when an update renames the app's
/// container.
fn tail(path: &Path) -> (Option<&OsStr>, Option<&OsStr>) {
    (path.parent().and_then(Path::file_name), path.file_name())
}

impl Files {
    /// Whether a put of this device still reads the copy at `path`, whosever it is.
    fn waits_for_copy(&self, path: &Path) -> Result<bool, FilesError> {
        Ok(self.queue.load_raw()?.iter().any(|pending| {
            matches!(&pending.body, Some(PendingBody::Source(source)) if tail(source) == tail(path))
        }))
    }

    /// The contents of the domain's live files of `size` bytes. A row comes from the server, and it
    /// names a content only once the store has it.
    fn live_contents_of_size(&self, size: u64) -> Result<Vec<String>, FilesError> {
        let rows = self.source.replica.query(
            "SELECT content_id FROM files_entries WHERE domain = ? AND size = ? \
             AND lifecycle = 'live'",
            &[json!(self.at().domain), json!(size)],
        )?;
        Ok(rows
            .iter()
            .filter_map(|row| row.get("content_id")?.as_str().map(str::to_owned))
            .collect())
    }

    /// After an upload of `sources` that answered `run`: let each of keeper's own copies among them
    /// go whose very bytes are in an entry the upload made. A file that waits, was refused or was
    /// not confirmed keeps its copy.
    pub fn let_go_sent(&self, picked: &Picked, sources: &[String], run: &UploadRunVm) {
        let made: Vec<&str> = run
            .outcomes
            .iter()
            .filter_map(|outcome| outcome.entry_id.as_deref())
            .collect();
        if made.is_empty() {
            return;
        }
        for path in sources.iter().filter_map(|raw| source_path(raw)) {
            if !picked.owns(&path) {
                continue;
            }
            match self.holds_in(&path, &made) {
                Ok(true) => picked.let_go(&path),
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(%error, "files: whether an uploaded copy arrived is not known");
                }
            }
        }
    }

    fn holds_in(&self, path: &Path, entries: &[&str]) -> Result<bool, FilesError> {
        if self.waits_for_copy(path)? {
            return Ok(false);
        }
        let (hex, _) =
            digest_file(path).map_err(|error| FilesError::storage("picked copy", &error))?;
        let content = format!("sha256:{hex}");
        for id in entries {
            let entry = self.entry(id)?;
            if entry.is_some_and(|entry| {
                entry.lifecycle == Lifecycle::Live
                    && entry.content_id.as_deref() == Some(content.as_str())
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The picked copies keeper leaves alone, for the person.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PickedLeftVm {
    /// What there is to say; `null` when there is none.
    pub sentence: Option<String>,
    /// Each one's name and size, the longest first, as many as are worth naming.
    pub files: Vec<String>,
}

/// What to tell the person of `left`; one a put waits to send is told by its drive. `all_asked` is
/// `false` when a drive could not be asked.
#[must_use]
pub fn left_vm(left: &[Left], all_asked: bool) -> PickedLeftVm {
    let mut kept: Vec<&Left> = left.iter().filter(|copy| !copy.waits).collect();
    if kept.is_empty() {
        return PickedLeftVm::default();
    }
    kept.sort_by_key(|copy| std::cmp::Reverse(copy.size));
    let copies = count_text(
        kept.len(),
        "copy of a file you picked is",
        "copies of files you picked are",
    );
    let size = size_text(kept.iter().map(|copy| copy.size).sum());
    let why = if all_asked {
        "keeper did not find the same content in your drives, so it deletes nothing. What you sent \
         in a chat is counted here too."
    } else {
        "keeper could not ask every drive whether it has them, so it deletes nothing."
    };
    PickedLeftVm {
        sentence: Some(format!("{copies} still on this device ({size}). {why}")),
        files: kept
            .iter()
            .take(NAMED)
            .map(|copy| {
                let name = copy.path.file_name().unwrap_or_default().to_string_lossy();
                format!("{name}, {}", size_text(copy.size))
            })
            .collect(),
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
    fn with_no_drive_to_ask_nothing_is_deleted_and_the_person_is_told() {
        let phone = phone();
        phone.put("tmp/dev.example-Inbox/a.pdf", &[0; 1500]);
        phone.put("Caches/b.jpg", b"b");
        let left = phone.picked.settle(phone.picked.left(), &[]);
        assert_eq!(left.len(), 2);
        assert_eq!(phone.names().len(), 2);
        let vm = left_vm(&left, true);
        assert_eq!(vm.files, ["a.pdf, 1.5 KB", "b.jpg, 1 byte"]);
        assert_eq!(
            vm.sentence.as_deref(),
            Some(
                "2 copies of files you picked are still on this device (1.5 KB). keeper did not \
                 find the same content in your drives, so it deletes nothing. What you sent in a \
                 chat is counted here too."
            )
        );
        let one = left_vm(&left[..1], false).sentence.expect("a sentence");
        assert!(one.starts_with("1 copy of a file you picked is still on this device ("));
        assert!(one.contains("could not ask every drive"));

        let waiting = Left {
            waits: true,
            ..left[0].clone()
        };
        assert_eq!(left_vm(&[waiting], true), PickedLeftVm::default());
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
            fs::read(phone.dir.path().join(inbox)).expect("read"),
            b"newer"
        );
        assert!(phone.picked.settle(left, &[]).is_empty());
        assert_eq!(
            fs::read(phone.dir.path().join(inbox)).expect("read"),
            b"newer"
        );
    }
}
