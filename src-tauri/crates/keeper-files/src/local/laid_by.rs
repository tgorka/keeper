//! What a person wrote in a domain and had not sent when this device left it.
//!
//! A departure takes the domain's files off this device, but not that: it is on no other device. It
//! is laid by in a folder of its own beside them, where neither the search nor an agent nor a
//! reader looks, and nobody sends it. It goes back to its places, and out, when a server lists the
//! domain again ([`LaidBy::give_back`]); until then it stays, over every restart.
//!
//! What is laid by lies there under the names it had, so each step can be done again after a crash:
//! at every moment a thing is in its old place, or here, or in both, and never in neither.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use super::store::LocalStore;
use super::{remove_file, sync_dir_if_exists};
use crate::queue::{Pending, PendingBody, Queue};
use crate::{FilesError, Layout};

/// The folder beside a domain's files state in which it lies, one folder below for each domain.
const LAID_BY: &str = "laid-by";

fn failed(error: std::io::Error) -> FilesError {
    FilesError::storage("laid by", &error)
}

/// Where the unsent work of one left domain lies.
pub(crate) struct LaidBy<'l> {
    /// The domain's own places.
    from: &'l Layout,
    /// The same places under the folder it is laid by in.
    to: Layout,
    dir: PathBuf,
}

impl<'l> LaidBy<'l> {
    pub(crate) fn of(from: &'l Layout, server: &str, domain: &str) -> Self {
        let whose = Sha256::digest(format!("{server}\n{domain}").as_bytes());
        let state = from.queue_file.parent().unwrap_or(Path::new(""));
        let dir = state.join(LAID_BY).join(hex::encode(&whose[..16]));
        Self {
            from,
            to: Layout::under(&dir),
            dir,
        }
    }

    pub(crate) fn of_store(from: &'l Layout, store: &LocalStore) -> Self {
        Self::of(from, store.server(), store.domain())
    }

    /// Lay `entries` of the queue by, with the bytes they send. Their caller holds the queue's lock
    /// and takes them out of the queue only after this. A put whose bytes the server took is over.
    /// `cache_stays`: somebody else may read the bytes in the cache or wait to send the very same
    /// ones, so they are copied out of it.
    pub(crate) fn take_puts(
        &self,
        entries: &[Pending],
        cache_stays: bool,
    ) -> Result<(), FilesError> {
        let waiting: Vec<&Pending> = entries.iter().filter(|put| !put.landed).collect();
        if waiting.is_empty() {
            return Ok(());
        }
        let (queue, laid) = (
            Queue::new(self.from.queue_file.clone()),
            Queue::new(self.to.queue_file.clone()),
        );
        for put in &waiting {
            self.take(&queue.handoff(&put.request_id))?;
            let source = match &put.body {
                Some(PendingBody::Source(file)) => Some(file.clone()),
                _ => None,
            };
            for file in source.into_iter().chain(self.body_of(&put.content_id)) {
                if cache_stays && file.starts_with(&self.from.cache_dir) {
                    self.take_a_copy(&file)?;
                } else {
                    self.take(&file)?;
                }
            }
        }
        let mut all = laid.load_raw()?;
        let taken: HashSet<&str> = waiting.iter().map(|put| put.request_id.as_str()).collect();
        all.retain(|put| !taken.contains(put.request_id.as_str()));
        all.extend(waiting.into_iter().cloned());
        self.make()?;
        laid.write_atomic(all.iter(), None)?;
        self.sync()
    }

    /// Where the cache keeps `content_id`.
    fn body_of(&self, content_id: &str) -> Option<PathBuf> {
        let hex = content_id.strip_prefix("sha256:")?;
        keeper_files_api::ids::is_content_id(content_id)
            .then(|| self.from.cache_dir.join("sha256").join(hex))
    }

    /// Lay the live draft at `path` by, or the conflict copy with its words. One whose session wrote
    /// on after it was laid by takes the place of the earlier one: the name is the session's own.
    pub(crate) fn take_draft(&self, path: &Path) -> Result<(), FilesError> {
        self.take(&path.with_extension("words"))?;
        self.take(path)?;
        self.sync()
    }

    /// Move what lies at `path`, one of the domain's own places. Another's file, as one that a person
    /// chose to upload from their own folder, stays where it is.
    fn take(&self, path: &Path) -> Result<(), FilesError> {
        let Some(below) = self.below(self.from, path) else {
            return Ok(());
        };
        rename(path, &self.dir.join(below))
    }

    fn take_a_copy(&self, path: &Path) -> Result<(), FilesError> {
        let Some(below) = self.below(self.from, path) else {
            return Ok(());
        };
        let to = self.dir.join(below);
        if !path.is_file() || to.is_file() {
            return Ok(());
        }
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).map_err(failed)?;
        }
        let staging = to.with_added_extension("tmp");
        std::fs::copy(path, &staging).map_err(failed)?;
        let staged = std::fs::File::open(&staging).map_err(failed)?;
        staged.sync_all().map_err(failed)?;
        std::fs::rename(&staging, &to).map_err(failed)
    }

    /// Where `path` lies below keeper's own places inside `layout` (`cache/`, `live-drafts/`, or
    /// a queue `*.handoff` sidecar), if it does. Another file — such as one a person chose to
    /// upload, even if a test placed it beside the state folder — stays where it is.
    fn below<'p>(&self, layout: &Layout, path: &'p Path) -> Option<&'p Path> {
        let below = path.strip_prefix(layout.queue_file.parent()?).ok()?;
        let plain = below
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
        let owned = below.starts_with("cache")
            || below.starts_with("live-drafts")
            || (below.components().count() == 1 && has_ending(below, "handoff"));
        (plain && owned && !below.starts_with(LAID_BY)).then_some(below)
    }

    /// Whether anything is laid by.
    pub(crate) fn is_there(&self) -> bool {
        self.dir.is_dir()
    }

    fn make(&self) -> Result<(), FilesError> {
        std::fs::create_dir_all(&self.dir).map_err(failed)
    }

    /// Both ends of every move are on the disk before the old place is emptied for good.
    fn sync(&self) -> Result<(), FilesError> {
        for dir in [
            Some(self.dir.as_path()),
            self.dir.parent(),
            self.from.queue_file.parent(),
            Some(&self.to.live_drafts_dir()),
            Some(&self.to.cache_dir.join("sha256")),
        ]
        .into_iter()
        .flatten()
        {
            sync_dir_if_exists(dir)?;
        }
        Ok(())
    }

    /// Give what is laid by back to its places, of the membership that begins now: `departures` is its
    /// number. The caller holds the queue's lock, and the domain's mark is still on, so that nobody
    /// reads any of it before all of it is there. What cannot be read stays here.
    pub(crate) fn give_back(&self, domain: &str, departures: i64) -> Result<(), FilesError> {
        if !self.is_there() {
            return Ok(());
        }
        for file in files_in(&self.to.cache_dir.join("sha256"))? {
            self.back(&file, None)?;
        }
        let (mut words_or_tmp, mut copies, mut drafts) = (Vec::new(), Vec::new(), Vec::new());
        for file in files_in(&self.to.live_drafts_dir())? {
            if has_ending(&file, "json") {
                drafts.push(file);
            } else if has_ending(&file, "copy") {
                copies.push(file);
            } else {
                words_or_tmp.push(file);
            }
        }
        // Move `.words` back before `.copy` so a conflict copy never stands without its bytes.
        for file in words_or_tmp {
            if has_ending(&file, "tmp") {
                // Half of a draft that is still whole beside it.
                remove_file(&file)?;
            } else {
                self.back(&file, None)?;
            }
        }
        for file in copies {
            self.stamped_back(&file, None, domain, departures)?;
        }
        for file in drafts {
            // Under another name: the session that wrote it may still hold the old one, and takes
            // it away when it ends. Bounded across repeated leave/rejoin cycles and deterministic
            // for `departures`, so a crash makes no second copy.
            let name = rejoined_draft_name(&file, departures);
            self.stamped_back(&file, Some(&name), domain, departures)?;
        }
        for file in files_in(&self.dir)? {
            if has_ending(&file, "handoff") {
                self.back(&file, None)?;
            }
        }
        self.puts_back(domain, departures)?;
        // Only what is empty goes.
        for dir in [
            self.to.cache_dir.join("sha256"),
            self.to.cache_dir.clone(),
            self.to.live_drafts_dir(),
            self.dir.clone(),
        ] {
            let _ = std::fs::remove_dir(dir);
        }
        if let Some(parent) = self.dir.parent() {
            let _ = std::fs::remove_dir(parent);
        }
        Ok(())
    }

    fn puts_back(&self, domain: &str, departures: i64) -> Result<(), FilesError> {
        let laid = Queue::new(self.to.queue_file.clone());
        let mut back = laid.load_raw()?;
        if back.is_empty() {
            return remove_file(&self.to.queue_file);
        }
        let queue = Queue::new(self.from.queue_file.clone());
        let mut all = queue.load_raw()?;
        // What stands in the queue came back before a crash, or was never taken out of it.
        back.retain(|put| all.iter().all(|other| other.request_id != put.request_id));
        for put in &mut back {
            put.domain = Some(domain.to_owned());
            put.membership = Some(departures);
        }
        all.splice(0..0, back);
        queue.write_atomic(all.iter(), None)?;
        remove_file(&self.to.queue_file)
    }

    /// Move `file` back to where it was, or to `name` beside that.
    fn back(&self, file: &Path, name: Option<&str>) -> Result<(), FilesError> {
        let Some(place) = self.place(file, name) else {
            return Ok(());
        };
        rename(file, &place)?;
        place.parent().map_or(Ok(()), sync_dir_if_exists)
    }

    fn place(&self, file: &Path, name: Option<&str>) -> Option<PathBuf> {
        let below = self.below(&self.to, file)?;
        let place = self.from.queue_file.parent()?.join(below);
        Some(name.map_or_else(|| place.clone(), |name| place.with_file_name(name)))
    }

    /// Like [`Self::back`], with the draft in `file` made one of the membership that begins now.
    fn stamped_back(
        &self,
        file: &Path,
        name: Option<&str>,
        domain: &str,
        departures: i64,
    ) -> Result<(), FilesError> {
        let read = std::fs::read(file).map_err(failed)?;
        let Ok(serde_json::Value::Object(mut draft)) = serde_json::from_slice(&read) else {
            tracing::warn!("files: a live draft that was laid by does not read; it stays there");
            return Ok(());
        };
        draft.insert("domain".to_owned(), domain.into());
        draft.insert("membership".to_owned(), departures.into());
        draft.remove("membership_unverified");
        let bytes = serde_json::to_vec(&draft)
            .map_err(|_| FilesError::Storage("laid by: a draft was not written".to_owned()))?;
        write_beside(file, &bytes)?;
        self.back(file, name)
    }

    /// How many changes are laid by. What does not read counts as one: something is there.
    pub(crate) fn count(&self) -> u32 {
        let puts = Queue::new(self.to.queue_file.clone()).load_raw();
        let drafts = files_in(&self.to.live_drafts_dir());
        let sent_as_put: HashSet<Option<&OsStr>> = puts
            .iter()
            .flatten()
            .filter_map(|put| match &put.body {
                Some(PendingBody::Source(file)) => Some(file.file_stem()),
                _ => None,
            })
            .collect();
        let alone = |file: &&PathBuf| {
            has_ending(file, "json")
                || has_ending(file, "copy") && !sent_as_put.contains(&file.file_stem())
        };
        let draft_count = drafts
            .as_ref()
            .map_or(1, |files| files.iter().filter(alone).count());
        let waiting = puts.as_ref().map_or(1, Vec::len) + draft_count;
        u32::try_from(waiting).unwrap_or(u32::MAX)
    }
}

/// Every queue of puts that are laid by under the files state folder `state`, whichever domain's.
pub(crate) fn queues_under(state: &Path) -> Result<Vec<PathBuf>, FilesError> {
    let entries = match std::fs::read_dir(state.join(LAID_BY)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    entries
        .map(|entry| Ok(Layout::under(&entry.map_err(failed)?.path()).queue_file))
        .collect()
}

fn has_ending(file: &Path, ending: &str) -> bool {
    file.extension().is_some_and(|found| found == ending)
}

/// Deterministic gen-stamped draft filename that replaces any earlier `-r<digits>` rejoin suffix so
/// repeated leave/rejoin cycles stay bounded while still differing from the departed session's path.
fn rejoined_draft_name(file: &Path, departures: i64) -> String {
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let base = stem
        .rsplit_once("-r")
        .filter(|(_, suffix)| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
        .map_or(stem.as_ref(), |(base, _)| base);
    format!("{base}-r{departures}.json")
}

/// The files that lie in `dir` itself; none where there is no such folder.
fn files_in(dir: &Path) -> Result<Vec<PathBuf>, FilesError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        if entry.file_type().map_err(failed)?.is_file() {
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

/// Move a file; one that is not there was moved before, or never was.
fn rename(from: &Path, to: &Path) -> Result<(), FilesError> {
    match std::fs::symlink_metadata(from) {
        Ok(found) if found.is_file() => {}
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(failed(error)),
    }
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    std::fs::rename(from, to).map_err(failed)
}

/// Write `bytes` over `file`, whole or not at all.
fn write_beside(file: &Path, bytes: &[u8]) -> Result<(), FilesError> {
    use std::io::Write as _;
    let staging = file.with_added_extension("tmp");
    let mut only_mine = std::fs::File::options();
    only_mine.create(true).truncate(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut only_mine, 0o600);
    let write = || -> std::io::Result<()> {
        let mut staged = only_mine.open(&staging)?;
        staged.write_all(bytes)?;
        staged.sync_all()?;
        std::fs::rename(&staging, file)
    };
    write().map_err(failed)
}
