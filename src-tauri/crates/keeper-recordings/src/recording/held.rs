//! A session's folder in the hands of whoever finishes, closes or takes it back.
//!
//! Three things may stand at one path one after the other: the session somebody means, a
//! recorder that still writes it, and another session that was put there meanwhile. So
//! nothing that touches a session's partials, its manifest or its ledger takes a path:
//! it takes a [`HeldSession`], and there is one way to get that ([`HeldSession::open`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use super::*;
use crate::session_lock::{SessionLock, Taken};

/// Where the locks of the sessions are: a file for each in keeper's data directory.
#[derive(Debug, Clone)]
pub struct Locks(PathBuf);

impl Locks {
    pub fn within(folder: PathBuf) -> Self {
        Self(folder)
    }

    /// The lock file of the session `id`. An id is read from a manifest, which may come
    /// from another computer: one that is no plain name names no file.
    pub fn of(&self, id: &str) -> Option<PathBuf> {
        is_plain(id).then(|| self.0.join(format!("{id}.lock")))
    }
}

/// Whether a session's id can be a file's name as it is.
pub fn is_plain(id: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    !id.is_empty() && id.len() <= 128 && id.bytes().all(plain)
}

/// How a look at sessions that others may write finds out whether they do.
#[derive(Clone, Copy)]
pub struct Asked<'a> {
    pub locks: &'a Locks,
    /// Whether this keeper records into the folder.
    pub records: &'a dyn Fn(&Path) -> bool,
    /// Whether a recorder is a program of its own here, which may outlive its keeper.
    pub outlives: bool,
    /// This machine, as the sessions it makes are named by it (`<device>-<session>`).
    /// `None` where nobody else's session can lie.
    pub device: Option<&'a str>,
}

/// What is known of whoever writes the session.
#[derive(Clone)]
pub enum Writer<'a> {
    /// It was this keeper's own recorder, and it has done with the files. The lock is
    /// this keeper's own too, where there is one.
    IsDone(Option<Arc<SessionLock>>),
    Ask(Asked<'a>),
}

/// A recorder without a lock is taken to be gone once nothing of it has changed for so
/// long: it writes at least every few seconds.
const QUIET: Duration = Duration::from_secs(10 * 60);

/// How long whoever has done with a session's files waits for a look at them to be over.
const CLAIMED_WITHIN: Duration = Duration::from_secs(5);

/// The folders that are held in this process.
static CLAIMS: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn claims() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    CLAIMS.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
struct Claim(PathBuf);

impl Claim {
    fn on(folder: &Path) -> Option<Self> {
        let is_free = claims().insert(folder.to_path_buf());
        is_free.then(|| Self(folder.to_path_buf()))
    }

    fn within(folder: &Path, time: Duration) -> Option<Self> {
        let by = Instant::now() + time;
        loop {
            match Self::on(folder) {
                None if Instant::now() < by => std::thread::sleep(Duration::from_millis(10)),
                claim => return claim,
            }
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        claims().remove(&self.0);
    }
}

/// Which folder it is, whatever its path is by then.
fn identity(folder: &Path) -> std::io::Result<(u64, u64)> {
    let metadata = std::fs::metadata(folder)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    Ok((0, u64::from(metadata.is_dir())))
}

/// An unfinished session, held: nobody else of this process is at work in its folder,
/// nobody writes it, and its manifest, read after both were certain, says that it is the
/// one that was meant.
#[derive(Debug)]
pub struct HeldSession {
    manifest: SessionManifest,
    folder: (u64, u64),
    // Let go of in this order: the lock before the claim.
    _lock: Option<Arc<SessionLock>>,
    _claim: Claim,
}

impl HeldSession {
    /// Take the session `id` in `folder` into the hand, or say why not: nothing was
    /// touched then. `id` is `None` for a session of the time before they had one.
    pub fn open(folder: &Path, id: Option<&str>, writer: &Writer<'_>) -> Result<Self, Unfinished> {
        let records = || match writer {
            Writer::Ask(asked) => (asked.records)(folder),
            Writer::IsDone(_) => false,
        };
        // Asked before the claim as well, so that a look never stands in the way of the
        // session that records there.
        if records() {
            return Err(Unfinished::Live);
        }
        let claim = match writer {
            Writer::Ask(_) => Claim::on(folder),
            Writer::IsDone(_) => Claim::within(folder, CLAIMED_WITHIN),
        }
        .ok_or(Unfinished::Live)?;
        #[cfg(test)]
        super::tests::between_check_and_claim();
        if records() {
            return Err(Unfinished::Live);
        }
        let (lock, is_locked) = match writer {
            Writer::IsDone(lock) => (lock.clone(), true),
            Writer::Ask(asked) => match id.and_then(|id| asked.locks.of(id)) {
                None => (None, false),
                Some(at) => match SessionLock::take_there(&at) {
                    Taken::Free(lock) => (Some(Arc::new(lock)), true),
                    Taken::None => (None, false),
                    Taken::Held => return Err(Unfinished::Live),
                    Taken::Unknown(error) => {
                        tracing::warn!(%error, "whether a session is still written cannot be told; it is left for now");
                        return Err(Unfinished::Live);
                    }
                },
            },
        };
        // From here on nobody else changes it, so what is read now holds.
        if !folder.join("manifest.json").try_exists().unwrap_or(true) {
            return Err(Unfinished::Missing);
        }
        let read = identity(folder).map(|at| (at, SessionManifest::load(folder)));
        let Ok((at, Ok(manifest))) = read else {
            return Err(Unfinished::Hindered);
        };
        if manifest.session_id() != id {
            return Err(Unfinished::Missing);
        }
        // A terminal (`finalized`/`recovered`/`failed`) session is read once and left
        // untouched — this is what makes recovery idempotent.
        if manifest.status != ManifestStatus::Recording {
            return Err(Unfinished::Over);
        }
        // Never rewrite an unknown future schema.
        if manifest.version > MANIFEST_VERSION {
            tracing::warn!(
                version = manifest.version,
                "recovery: skipping newer-schema manifest"
            );
            return Err(Unfinished::Elsewhere);
        }
        // A drive brings what other machines record, and the manifest long before the
        // sound: here such a session looks like one whose recorder is gone, while it goes
        // on there. Whoever made it finishes it.
        if let (
            Writer::Ask(Asked {
                device: Some(device),
                ..
            }),
            Some(id),
        ) = (writer, manifest.session_id())
        {
            if id
                .split_once('-')
                .is_some_and(|(maker, _)| maker != *device)
            {
                tracing::debug!("recovery: skipping a session that another machine records");
                return Err(Unfinished::Elsewhere);
            }
        }
        // **A recording this machine does not hold is not this machine's to
        // salvage (DW-256).** A synced recordings folder arrives on every clone,
        // including one that stores its media as git-LFS pointers — and on that
        // clone every filesystem answer is about a 130-byte stand-in: the
        // `.partial` probe finds no `moov` in a pointer and would DELETE it, and
        // the rebuild would write the stand-in's length as the capture's size.
        // Both then commit and travel back to the machine that owns the bytes.
        //
        // So the presence of any pointer among the segment files is the answer to
        // a question this module could not otherwise ask: *was this recorded
        // here?* If it was not, leave the folder exactly as it is — the machine
        // that made it will finish it, and its `recording` status is the honest
        // description of a session whose end this clone has not seen yet. What this
        // keeper recorded itself is its own, also where its drive has sent a segment on.
        if matches!(writer, Writer::Ask(_)) && folder_holds_pointer_segments(folder) {
            tracing::debug!(
                "recovery: skipping a synced session whose media is not on this machine (LFS pointers)"
            );
            return Err(Unfinished::Elsewhere);
        }
        if let Writer::Ask(asked) = writer {
            let unlocked = manifest.meta.as_ref().is_some_and(|meta| meta.unlocked);
            let may_be_written = unlocked || (!is_locked && asked.outlives);
            if may_be_written && !is_quiet(folder, SystemTime::now()) {
                return Err(Unfinished::Live);
            }
        }
        Ok(Self {
            manifest,
            folder: at,
            _lock: lock,
            _claim: claim,
        })
    }

    pub fn manifest(&self) -> &SessionManifest {
        &self.manifest
    }

    /// The folder is still the one that was opened: somebody may move it at any time, and
    /// put another in its place.
    fn is_there(&self) -> bool {
        identity(&self.manifest.folder).is_ok_and(|at| at == self.folder)
    }

    /// Finish the session as a crash would have left it.
    ///
    /// **The one rule by which a session is closed.** Its folder was listed to the end, and
    /// every segment in it under an in-progress name was either given its own name, or read
    /// to its end and found to hold nothing that plays, or is a segment that is there
    /// already. Then, and only then, the manifest says that it is over. A listing, a read,
    /// a rename or a write that fails leaves it marked as recording, which is how the next
    /// look finds it: also after a kill at any point of this, because every step before the
    /// mark is one the next look takes up.
    pub fn finish(&mut self) -> Unfinished {
        // The crash left the segment it was writing under its `.partial` name
        // (Story 41.3). Resolve those FIRST, so the rebuild below sees either an
        // ordinary finished segment or nothing at all — never a name the ledger
        // must not carry. Each outcome is logged, because "your last segment was
        // saved" and "your last segment was empty and is gone" are different
        // answers and a recovery that does not say which is not a recovery.
        let resolved = match self.resolve_partials() {
            Ok(resolved) => resolved,
            Err(error) => {
                tracing::warn!(%error, "recovery: a session folder could not be listed; it is tried again");
                return Unfinished::Hindered;
            }
        };
        for one in &resolved {
            let (index, track) = (one.index, one.track);
            match one.outcome {
                PartialSegmentOutcome::Finalized => tracing::info!(
                    index,
                    track,
                    "recovery: finalised a crash-orphaned partial segment"
                ),
                PartialSegmentOutcome::Discarded => tracing::info!(
                    index,
                    track,
                    "recovery: discarded a partial segment with no usable media"
                ),
                // Said where it was decided.
                PartialSegmentOutcome::Kept | PartialSegmentOutcome::Open => {}
            }
        }
        let is_open = |one: &PartialSegmentRecovery| one.outcome == PartialSegmentOutcome::Open;
        if resolved.iter().any(is_open) {
            if self.manifest.reconcile_from_dir().is_ok() {
                self.write_down_unfinished();
            }
            return Unfinished::Hindered;
        }
        if self.become_over(ManifestStatus::Recovered) {
            Unfinished::Finished
        } else {
            Unfinished::Hindered
        }
    }

    /// Close the session as `status`, at its ordinary end; whether it is closed, on the
    /// disk. `heard` is what its recorder said of it: the bounds of its segments are
    /// nowhere else.
    ///
    /// It is not while a file of it has its in-progress name, or while the folder, a
    /// segment or the manifest itself does not read or write. Then the session stays as
    /// unfinished as it was, with what is known of it, for [`Self::finish`].
    pub fn close(
        &mut self,
        heard: &SessionManifest,
        status: ManifestStatus,
        ended_at: Option<String>,
    ) -> bool {
        self.manifest.segments.clone_from(&heard.segments);
        self.manifest.microphone_silent_seconds = heard.microphone_silent_seconds;
        if ended_at.is_some() {
            self.manifest.ended_at = ended_at;
        }
        let is_open = open_segments(&self.manifest.folder).map_or(true, |open| !open.is_empty());
        if is_open {
            self.write_down_unfinished();
            return false;
        }
        self.become_over(status)
    }

    /// **The one place where a session becomes over**, for its ordinary end and for every
    /// other: nothing of it is open any more, and its ledger was read whole.
    fn become_over(&mut self, status: ManifestStatus) -> bool {
        // Rebuild the ledger from disk (remux-free — only `manifest.json` is
        // written).
        let whole = self.manifest.reconcile_from_dir().unwrap_or_else(|error| {
            tracing::warn!(%error, "a session's folder could not be listed; it stays unfinished");
            false
        });
        if !whole || !self.is_there() {
            self.write_down_unfinished();
            return false;
        }
        self.manifest.status = status;
        if let Err(error) = self.manifest.write() {
            tracing::warn!(%error, "a session's manifest could not be written; it stays unfinished");
            self.manifest.status = ManifestStatus::Recording;
            return false;
        }
        true
    }

    /// Write down what is known of a session that stays unfinished, where the disk does not
    /// have it yet: its segments, with the bounds nobody can read from their files, and its
    /// end. What there is can be played meanwhile, and the next look goes on from it.
    fn write_down_unfinished(&self) {
        let ours = &self.manifest;
        let is_known = SessionManifest::load(&ours.folder).is_ok_and(|there| {
            (&there.segments, &there.ended_at) == (&ours.segments, &ours.ended_at)
        });
        if !is_known && self.is_there() {
            if let Err(error) = ours.write() {
                tracing::warn!(%error, "an unfinished session's manifest could not be rewritten");
            }
        }
    }

    /// Settle every file of the session that has its in-progress name
    /// ([`resolve_partial_segments`]).
    pub fn resolve_partials(&mut self) -> std::io::Result<Vec<PartialSegmentRecovery>> {
        if !self.is_there() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        resolve_partial_segments(&self.manifest.folder)
    }

    /// Take the session back, because nothing was recorded: its manifest, and then its
    /// folder and those `above` it, from the root down, that were made for it, as long as
    /// they are empty. Whatever else has come to lie there meanwhile stays. Whether it is
    /// gone: a session that holds a segment is not.
    pub fn take_back(mut self, above: &[PathBuf]) -> bool {
        // A file its recorder opened and wrote nothing to is no segment.
        if let Err(error) = self.resolve_partials() {
            tracing::warn!(%error, "a recording that never began could not be looked into");
        }
        let folder = &self.manifest.folder;
        let holds_segments = names_in(folder).map_or(true, |names| {
            names
                .iter()
                .filter_map(|name| name.to_str())
                .any(|name| session_segment_identity(split_partial_suffix(name).0).is_some())
        });
        if holds_segments || !self.is_there() {
            tracing::warn!("a recording that was to be taken back holds sound; it stays");
            return false;
        }
        if let Err(error) = std::fs::remove_file(folder.join("manifest.json")) {
            tracing::warn!(%error, "a recording that never began stays on the disk");
            return false;
        }
        for folder in std::iter::once(folder).chain(above.iter().rev()) {
            if std::fs::remove_dir(folder).is_err() {
                break;
            }
        }
        true
    }
}

/// Whether nothing of the session in `folder` has changed for [`QUIET`], as `now` is.
fn is_quiet(folder: &Path, now: SystemTime) -> bool {
    let Ok(names) = names_in(folder) else {
        return false;
    };
    let is_quiet = |name: &str| {
        let changed = std::fs::metadata(folder.join(name)).and_then(|file| file.modified());
        changed.is_ok_and(|at| now.duration_since(at).is_ok_and(|since| since >= QUIET))
    };
    names
        .iter()
        .filter_map(|name| name.to_str())
        .filter(|name| session_segment_identity(split_partial_suffix(name).0).is_some())
        .all(is_quiet)
}

/// Whether the manifest in `folder` says, on the disk, that the session `id` is over.
pub fn session_is_over(folder: &Path, id: &str) -> bool {
    SessionManifest::load(folder).is_ok_and(|manifest| {
        manifest.session_id() == Some(id) && manifest.status != ManifestStatus::Recording
    })
}

/// Finish the session `id` in `folder`, if that is due, as [`recover_orphaned_sessions`]
/// does for all below a root.
pub fn finish_unfinished_session(folder: &Path, id: &str, asked: Asked<'_>) -> Unfinished {
    match HeldSession::open(folder, Some(id), &Writer::Ask(asked)) {
        Ok(mut held) => held.finish(),
        Err(why) => why,
    }
}
