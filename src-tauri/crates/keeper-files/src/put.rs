//! Put: the bytes go to the store first (the files upload grant, one `PUT`
//! or parts), then `files.put` commits them. A put that cannot reach the
//! server waits in the queue under the request id it was given and is
//! committed by a later [`Files::flush`]. A put the server answers with
//! `conflict` (another device's change came first) keeps the person's
//! bytes as a new entry through an ordinary put (116.3's rule): nothing a
//! person put is lost. Where that entry goes is `keeper-folder`'s matrix
//! over the kinds the manifest holds (119.3): beside the path under
//! `keeper-files-api`'s conflict-copy name when the server's side holds
//! bytes, at the path itself when the server's side deleted it — the
//! folders above it brought back first when they were deleted too. Such a
//! put the server refuses stays in the queue, named on the card, and goes
//! again with every flush.
//!
//! No waiting put holds up another. One the server refuses without deciding
//! about it (a validator that failed, a code keeper does not know) gets a new
//! request, for under the old one the answer is the same for ever, and is
//! asked again after a growing pause. Of two puts of one file the earlier goes
//! first and the later follows the revision it made; one refused for good
//! gives way to a later one over the same revision.
//!
//! Before bytes that keeper's own editor did not write go into a file, the
//! mark that its text is the person's own is taken off it, and nothing of them
//! is sent until that is accepted ([`crate::editor`]). It is asked again on
//! every attempt, so a put cut short keeps the order; and once more when the
//! bytes are there, for a node another device made meanwhile.

use std::path::Path;
use std::time::UNIX_EPOCH;

use keeper_files_api::drive_file::is_an_inbox;
use keeper_files_api::rows::{Entry, Kind, Lifecycle, Outcome};
use keeper_folder::conflict::{resolve, ChangeKind, Resolution};
use keeper_folder::stability::FileSample;
use keeper_ports::transfer::Progress;
use keeper_ports::{LinkState, ReplicaError};
use serde_json::json;

use crate::command::{
    is_for_good, refusal, unreachable, word_of, Delivered, ReceiptRow, UNANSWERED,
};
use crate::editor::{Unmarked, NOBODY, NOBODY_AND_KEPT};
use crate::queue::{Again, Pending, PendingBody, PendingOp, UnseenHolder};
use crate::writeback::{
    in_temp, ChangeSent, WriteBackProblem, ALREADY_COPIED_SENTENCE, AWAITS_THE_MARK_SENTENCE,
    FAILED_SENTENCE, KEPT_BESIDE_SENTENCE, NAME_SENTENCE, NAME_TAKEN_UNSEEN_SENTENCE,
    TEMP_SENTENCE, UNHEARD_SENTENCE, WAITING_SENTENCE,
};
use crate::{Files, FilesError, Target};

/// How many conflict copies one put may need before it gives up (each is
/// a fresh name; a second conflict on one means another device raced it).
const COPY_ATTEMPTS: u32 = 8;

/// What is noted of a put that waits because nobody has said yet whether its
/// file is marked as the person's own writing.
const MARK_UNSEEN: &str = "mark_unseen";

/// What is noted of a `Create` put refused because the drive already holds a
/// folder at that name: never turned into a conflict copy of a folder.
pub(crate) const FOLDER_AT_NAME: &str = "folder_at_name";

/// What is noted of a put refused from making a second conflict copy because
/// this device already minted one for the same bytes at the same place while
/// that copy's row is hidden (e.g. a replica hole).
pub(crate) const ALREADY_COPIED: &str = "already_copied";

/// How long an unseen-holder wait without a server `entity_id` pauses before
/// re-probing whether the conflicting name has been deleted or moved.
pub(crate) const UNSEEN_NO_ID_REPROBE_MS: i64 = 60_000;

/// How an already-existing conflict copy of the same bytes from the same place
/// was found.
pub(crate) enum FoundCopy {
    /// Live entry in `files_entries`.
    Live(Box<Entry>),
    /// Already queued as a `Create` put in `files-queue.json`.
    Queued,
    /// Recorded in this device's `meta` guard while hidden (e.g. a replica hole).
    Persisted,
}

/// What planning a conflict copy (or re-creation) for a conflicting put
/// produced: either a new put to submit, or proof that a copy of these exact
/// bytes from this exact place already exists.
#[derive(Debug)]
pub(crate) enum ConflictPlan {
    Put(Box<Pending>),
    AlreadyCopied {
        of: String,
        live: Option<Box<Entry>>,
        queued: bool,
    },
}

/// Outcome of applying a [`ConflictPlan`] inside [`Files::commit_held`].
enum ConflictStep {
    Continue(Box<Pending>, PutReport),
    Return(PutReport),
}

/// Outcome of pre-send unseen-holder / refusal resolution in [`Files::commit_held`].
enum PreSend {
    Proceed(Box<Pending>, PutReport, crate::queue::RequestLock),
    Continue(Box<Pending>, PutReport),
    Return(PutReport),
}

/// RAII guard for [`crate::LayoutLocks::bg_flush`]: resets the flag on drop
/// even if the background flush errors or is cancelled before running, and
/// wakes [`Files::wait_background_flush`] when `notifies` is set.
#[cfg(feature = "module")]
pub(crate) struct BackgroundFlushGuard {
    locks: std::sync::Arc<crate::LayoutLocks>,
    notifies: bool,
}

#[cfg(feature = "module")]
impl Drop for BackgroundFlushGuard {
    fn drop(&mut self) {
        if self.notifies {
            let (lock, cvar) = &self.locks.bg_flush_wait;
            let mut active = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *active = false;
            self.locks
                .bg_flush
                .store(false, std::sync::atomic::Ordering::Release);
            cvar.notify_all();
        } else {
            self.locks
                .bg_flush
                .store(false, std::sync::atomic::Ordering::Release);
        }
    }
}

/// What became of a put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutOutcome {
    /// The server accepted it: the entry holds these bytes.
    Accepted,
    /// Another device's change came first: the bytes are a new entry
    /// `entry_id` named `name` beside `of`.
    ConflictCopy {
        of: String,
        entry_id: String,
        name: String,
    },
    /// The entry it wrote was deleted elsewhere: a change beats a delete,
    /// so the bytes are a new entry `entry_id` at the same path.
    Recreated { of: String, entry_id: String },
    /// The server was not reached; it waits in the queue.
    Queued,
    /// Sent, and its receipt has not reached the replica yet; it stays in
    /// the queue and the next flush asks again under the same request id.
    Sent,
    /// A conflict copy or a re-created file the server refused, a put into a
    /// note whose mark could not be taken away, or one the server refused
    /// without deciding about it: it stays in the queue and goes again.
    Refused { reason: String },
    /// Its source file is gone or no longer holds the bytes it was queued
    /// with, or its place is now in the drive's `temp`: it was taken out of
    /// the queue unsent, so it can never hold the puts behind it.
    Dropped(Dropped),
}

/// Why a queued put was taken out of the queue without a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dropped {
    /// The source file can no longer be found.
    SourceGone,
    /// The source file no longer hashes to the queued content id.
    SourceChanged,
    /// Its place is in the drive's `temp` now, where files stay on their
    /// device, and its bytes had not gone up; the source file is untouched.
    StaysHere,
}

impl Dropped {
    /// The word an answer names it by.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::SourceGone => "source_gone",
            Self::SourceChanged => "source_changed",
            Self::StaysHere => "stays_here",
        }
    }
}

/// One put and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutReport {
    pub request_id: String,
    /// The request it waited under until now: what becomes a copy, or is made again, goes
    /// under another.
    pub waited_as: String,
    pub entry_id: String,
    pub content_id: String,
    pub size: u64,
    pub outcome: PutOutcome,
    /// Body bytes this call put on the wire, re-sent parts included.
    pub bytes_sent: u64,
    pub parts_sent: u32,
    /// Parts the store already held (a continued upload).
    pub parts_skipped: u32,
    /// It waits for its file's mark to go ([`crate::editor`]), for its drive's
    /// files to be looked at, for its pause or for an earlier put of the same
    /// file, or nobody could say anything of it, and not for the server:
    /// whatever waits behind it need not.
    pub held: bool,
    /// The revision at which the file holds exactly these bytes, once the
    /// server accepted them.
    pub revision: Option<String>,
}

/// What a change relies on. It is refused rather than made over anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relies<'a> {
    /// Whatever is there now.
    Nothing,
    /// The caller did not say what these bytes were made from: whatever the drive
    /// has now, but what waits here is not passed in silence
    /// ([`Files::passes_nothing`]).
    Unsaid,
    /// The file is still at this revision, and nothing newer of it waits here.
    On(&'a str),
    /// The newest bytes this device has of the file have this content: those
    /// that wait to be sent, or the drive's ([`crate::unsent`]). The change
    /// follows the put it was made from and takes its place. Another device's
    /// change makes it a conflict copy like any put.
    Bytes(&'a str),
    /// The name is free.
    Free,
}

pub(crate) fn mtime_ms(file: &Path) -> Option<i64> {
    let modified = std::fs::metadata(file).ok()?.modified().ok()?;
    let since = modified.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

/// Where a create's folder stands before it is sent.
enum Parent {
    /// Live, or brought back: the create may go.
    Ready,
    /// Its folder's change did not reach the server; it waits.
    Waiting,
    /// Another flusher already settled this request while reviving its parent.
    Held,
    /// The server refused bringing it back.
    Refused(String),
    /// The bytes it would keep are no longer at their source: nothing to
    /// bring a folder back for.
    Dropped(Dropped),
}

/// What the card tells of a waiting put: its drive, its path there, and in which words.
type Told = (String, String, WriteBackProblem, &'static str);

/// How a send ended.
enum Sent {
    Answer(ReceiptRow),
    /// The server was there and decided nothing about the put.
    Undecided(ReplicaError),
    /// It did not leave: a drive's files are still looked at.
    Looking,
    Unreached,
    Unseen,
}

/// A waiting put that failed, as this process knows it.
pub(crate) struct Trouble {
    times: u32,
    since_ms: i64,
    word: String,
}

/// Whether trouble that came for the `times`th time is worth a line in the log:
/// when it is new or `another` than before, and when it begins to last.
fn is_news(times: u32, another: bool) -> bool {
    another || times == 1 || times == crate::queue::TOLD_AFTER
}

impl PendingOp {
    /// The operation on the very revision it relies on: the row may have moved
    /// between two looks at it, for the queue's lock does not hold the replica.
    fn at(self, relies: Relies<'_>) -> Self {
        match (self, relies) {
            (
                Self::Replace {
                    entry_id,
                    parent_id,
                    name,
                    ..
                },
                Relies::On(expected),
            ) => Self::Replace {
                entry_id,
                expected_revision: expected.to_owned(),
                parent_id,
                name,
            },
            (op, _) => op,
        }
    }
}

/// Whether the file whose bytes `put` waits to send is there and cannot be
/// read: its own trouble, not the device's.
fn cannot_be_read(put: &Pending) -> bool {
    match &put.body {
        Some(PendingBody::Source(file)) => std::fs::File::open(file)
            .and_then(|mut file| std::io::Read::read(&mut file, &mut [0]))
            .is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound),
        _ => false,
    }
}

/// What is told of a put that failed without a word on what became of it.
fn waits(pending: &Pending) -> PutReport {
    PutReport {
        request_id: pending.request_id.clone(),
        waited_as: pending.request_id.clone(),
        entry_id: pending.entry_id().to_owned(),
        content_id: pending.content_id.clone(),
        size: pending.size,
        outcome: PutOutcome::Queued,
        bytes_sent: 0,
        parts_sent: 0,
        parts_skipped: 0,
        held: true,
        revision: None,
    }
}

/// What an error on the way of bytes to the store says of the put they are for.
enum StoreSays {
    /// The store was not reached: the put waits.
    Nothing,
    /// The store was reached and puts this upload off, or its placement is not
    /// confirmed yet: the put waits, and what waits behind it need not.
    Later(ReplicaError),
    /// It does not take these bytes for this place, and never will.
    Refused(ReplicaError),
    /// Anything else, on this side or that: what became of them is not known, and the put is asked
    /// again as it is, under the same request.
    Uncertain(ReplicaError),
}

/// The one word of the upload grant that is about the put's own place. A refused credential is
/// about the person, and passes.
const PLACE_REFUSED: &str = "files.invalid_request";

impl StoreSays {
    fn of(error: ReplicaError) -> Self {
        let later = matches!(
            &error,
            ReplicaError::Remote { code, retryable, .. }
                if *retryable || code == keeper_ports::transfer::PLACEMENT_PENDING
        );
        let refused = matches!(
            &error,
            ReplicaError::Remote { code, retryable: false, .. } if code == PLACE_REFUSED
        );
        if later {
            Self::Later(error)
        } else if unreachable(&error) {
            Self::Nothing
        } else if refused {
            Self::Refused(error)
        } else {
            Self::Uncertain(error)
        }
    }
}

/// How [`Files::recover_staged`] ended for a queued put's handoff.
enum Recovered {
    Done,
    Unreached,
    /// The store puts it off: keep waiting without blocking later saves.
    Held,
    /// Source became a symlink or changed `(dev, inode)` before promotion: dropped as `SourceChanged`.
    Changed,
}

impl Files {
    /// Put `file` where `target` names: a new file under a drive's folder,
    /// or new bytes for an existing file. Refused before any request when
    /// `keeper-paths` refuses the path or the contract the name, or the target
    /// lies in the drive's `temp`. `progress` hears the upload's bytes.
    pub fn put(
        &self,
        file: &Path,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<PutReport, FilesError> {
        self.put_by(file, target, false, progress)
    }

    /// [`Files::put`], where `written` says that keeper's own editor wrote the
    /// bytes at the person's hand: only then does a file keep the mark that
    /// its text is theirs. Nobody but keeper's own window may say so.
    pub fn put_by(
        &self,
        file: &Path,
        target: &Target,
        written: bool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<PutReport, FilesError> {
        self.guard_left()?;
        let (drive, op) = self.plan(target)?;
        self.put_planned(file, drive, op, None, written, progress, &|| true)
    }

    /// [`Files::put_by`], or for a `program` [`Files::put_by_a_program`], of a
    /// change that `relies` on what its caller read. That is checked with the
    /// queue's lock held as the put is planned, and again in the step that
    /// writes it, and the server is asked to replace that very revision: no
    /// write between, from here or elsewhere, is written over. Refused, it is
    /// neither queued nor kept as a conflict copy.
    ///
    /// # Errors
    /// [`FilesError::Changed`], [`FilesError::Exists`], and as [`Files::put`].
    pub fn put_relying(
        &self,
        file: &Path,
        target: &Target,
        relies: Relies<'_>,
        (written, program): (bool, bool),
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Option<PutReport>, FilesError> {
        self.guard_left()?;
        let (drive, op) = {
            let _queue_guard = self.lock_queue();
            let (drive, op) = match self.plan(target) {
                Err(FilesError::NotAFile(id)) if relies == Relies::Free => {
                    return Err(FilesError::Exists(id));
                }
                planned => planned?,
            };
            self.still_relied(&op, relies)?;
            (drive, op.at(relies))
        };
        if program && self.writes_over_the_inbox(&op)? {
            return Ok(None);
        }
        let written = written && !program;
        let relies = match relies {
            Relies::Nothing => Relies::Unsaid,
            other => other,
        };
        let from = (file, None);
        self.put_planned_relying(from, drive, op, None, written, progress, &|| true, relies)
            .map(Some)
    }

    pub(crate) fn lock_queue(&self) -> std::sync::MutexGuard<'_, ()> {
        self.locks
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether what `relies` says of the place `op` writes is so now, on the
    /// drive as this device has it and in its queue. Asked with the queue's
    /// lock held.
    fn still_relied(&self, op: &PendingOp, relies: Relies<'_>) -> Result<(), FilesError> {
        let waiting = self.queue.load()?;
        self.still_relied_with(op, relies, &waiting)
    }

    fn still_relied_with(
        &self,
        op: &PendingOp,
        relies: Relies<'_>,
        waiting: &[Pending],
    ) -> Result<(), FilesError> {
        match (relies, op) {
            (Relies::Nothing | Relies::Unsaid, _) => Ok(()),
            (Relies::On(expected), PendingOp::Replace { entry_id, .. }) => {
                let revision = self.revision_of(entry_id)?;
                let has_waiting = waiting.iter().any(|earlier| earlier.entry_id() == entry_id);
                if has_waiting || revision.as_deref() != Some(expected) {
                    return Err(FilesError::Changed {
                        entry_id: entry_id.to_owned(),
                        revision,
                        waiting: has_waiting,
                    });
                }
                Ok(())
            }
            (Relies::Bytes(content_id), PendingOp::Replace { entry_id, .. }) => {
                self.made_over(entry_id, content_id, waiting).map(|_| ())
            }
            (Relies::On(_) | Relies::Bytes(_), PendingOp::Create { entry_id, .. }) => {
                Err(FilesError::Changed {
                    entry_id: entry_id.clone(),
                    revision: None,
                    waiting: false,
                })
            }
            (Relies::Free, PendingOp::Replace { entry_id, .. }) => {
                Err(FilesError::Exists(entry_id.clone()))
            }
            (
                Relies::Free,
                PendingOp::Create {
                    parent_id, name, ..
                },
            ) => {
                let fold = keeper_paths::names::name_fold(name);
                if let Some(there) = self.child_by_fold(parent_id, &fold)? {
                    return Err(FilesError::Exists(there.id));
                }
                match waiting.iter().find(|earlier| same_place(&earlier.op, op)) {
                    Some(earlier) => Err(FilesError::Exists(earlier.entry_id().to_owned())),
                    None => Ok(()),
                }
            }
        }
    }

    /// What waits here that a put of `content_id` to where `op` says, sent from
    /// `file` by somebody who did not say what it was made from, would pass although
    /// it does not have it. Words a person typed are not passed, and theirs (`typed`)
    /// pass nobody's. A new file takes no name that a waiting one has: that one would
    /// be dropped for it, and no list of the drive has shown it. What can never be
    /// sent any more stands in nobody's way.
    ///
    /// The drive's folder is asked like everybody else. It has what waits where its
    /// own file was queued with those bytes, also where a stop took them from it since.
    fn in_the_way<'w>(
        &self,
        (drive, op): (&str, &PendingOp),
        (file, content_id): (&Path, &dyn Fn() -> Result<String, FilesError>),
        typed: bool,
        waiting: &'w [Pending],
    ) -> Result<Option<&'w Pending>, FilesError> {
        let is_new = matches!(op, PendingOp::Create { .. });
        let matters = |earlier: &Pending| is_new || typed || earlier.is_typed();
        // The newest first, and where that one is lost, the one it was saved over.
        let of_the_place: Vec<&Pending> = match op {
            PendingOp::Create { .. } => {
                let earlier = waiting.iter().rev();
                earlier.filter(|put| same_place(&put.op, op)).collect()
            }
            PendingOp::Replace { entry_id, .. } => {
                crate::unsent::newest_first(waiting, entry_id).collect()
            }
        };
        if !of_the_place.iter().any(|earlier| matters(earlier)) {
            return Ok(None);
        }
        let in_folder = self
            .here_of(drive, op)
            .is_some_and(|(_, there)| is_one_file(file, &there));
        let last_copies = self.local.last_copies()?;
        for earlier in of_the_place {
            if earlier.refused.as_deref() == Some(ALREADY_COPIED) {
                continue;
            }
            let seen = self.local.seen(earlier.entry_id())?;
            // A last copy does not stand in the way of its place: it is kept beside whatever is
            // saved there, once that takes its turn ([`Files::takes_its_turn`]). Were it waited
            // for, a file would wait for good behind one that the server does not take.
            let had = in_folder
                && (last_copies.contains(&earlier.as_copy())
                    || seen.is_some_and(|seen| seen.content_id == earlier.content_id));
            if had || has_all_of(&content_id()?, file, earlier) {
                return Ok(None);
            }
            if !self.is_lost(earlier)? {
                return Ok(matters(earlier).then_some(earlier));
            }
        }
        Ok(None)
    }

    /// Whether `put` is sent from where the cache keeps its bytes: they stay there without it.
    fn is_from_the_cache(&self, put: &Pending) -> bool {
        match (&put.body, self.cache.path(&put.content_id)) {
            (Some(PendingBody::Source(file)), Ok(cached)) => is_one_file(file, &cached),
            _ => false,
        }
    }

    /// Refuse the put [`Files::in_the_way`] asks about, where something is:
    /// [`FilesError::Exists`] for a new file, else [`FilesError::Changed`].
    fn passes_nothing(
        &self,
        place: (&str, &PendingOp),
        bytes: (&Path, &dyn Fn() -> Result<String, FilesError>),
        typed: bool,
        waiting: &[Pending],
    ) -> Result<(), FilesError> {
        let Some(earlier) = self.in_the_way(place, bytes, typed, waiting)? else {
            return Ok(());
        };
        let id = earlier.entry_id();
        if matches!(place.1, PendingOp::Create { .. }) {
            return Err(FilesError::Exists(id.to_owned()));
        }
        Err(FilesError::Changed {
            entry_id: id.to_owned(),
            revision: self.revision_of(id)?,
            waiting: true,
        })
    }

    /// The revision a change of `entry_id` replaces that was made from the bytes
    /// `content_id`: the one of the waiting put that has them, for the drive has
    /// not taken it yet, or the file's own.
    fn made_over(
        &self,
        entry_id: &str,
        content_id: &str,
        waiting: &[Pending],
    ) -> Result<String, FilesError> {
        let entry = self
            .entry(entry_id)?
            .filter(|entry| entry.lifecycle == Lifecycle::Live);
        let before = self.newest_left(waiting, entry_id)?;
        let there = match (before.map(|put| (&put.content_id, &put.op)), &entry) {
            (
                Some((
                    now,
                    PendingOp::Replace {
                        expected_revision, ..
                    },
                )),
                _,
            ) => Some((now, expected_revision)),
            (_, Some(entry)) => entry.content_id.as_ref().map(|now| (now, &entry.revision)),
            _ => None,
        };
        match there.filter(|(now, _)| *now == content_id) {
            Some((_, over)) => Ok(over.clone()),
            None => Err(FilesError::Changed {
                entry_id: entry_id.to_owned(),
                revision: entry.map(|entry| entry.revision),
                waiting: before.is_some(),
            }),
        }
    }

    /// [`FilesError::Changed`] unless the live file `entry` is at `expected`
    /// here and neither a put nor a draft of it waits. Asked with the queue's
    /// lock held.
    pub(crate) fn still_at(&self, entry: &Entry, expected: &str) -> Result<(), FilesError> {
        let waiting = self.waiting()?.holds(entry);
        if waiting || entry.revision != expected {
            return Err(FilesError::Changed {
                entry_id: entry.id.clone(),
                revision: Some(entry.revision.clone()),
                waiting,
            });
        }
        Ok(())
    }

    pub(crate) fn revision_of(&self, entry_id: &str) -> Result<Option<String>, FilesError> {
        Ok(self
            .entry(entry_id)?
            .filter(|entry| entry.lifecycle == Lifecycle::Live)
            .map(|entry| entry.revision))
    }

    /// The server had another revision than the `expected` one: which, as its
    /// refusal or by now this device says it.
    pub(crate) fn changed_there(
        &self,
        entry_id: &str,
        expected: &str,
        detail: Option<&serde_json::Value>,
    ) -> FilesError {
        let told = detail
            .and_then(|detail| detail.get("current_revision"))
            .and_then(|revision| match revision {
                serde_json::Value::String(text) => Some(text.clone()),
                serde_json::Value::Number(number) => Some(number.to_string()),
                _ => None,
            });
        let here = || self.revision_of(entry_id).ok().flatten();
        FilesError::Changed {
            entry_id: entry_id.to_owned(),
            revision: told.or_else(here).filter(|revision| revision != expected),
            waiting: false,
        }
    }

    /// [`Files::put`] of what is only to be made: `None`, and nothing changed, where
    /// something stands at `target` already. What another device makes there meanwhile
    /// is [`PutOutcome::ConflictCopy`]'s, never written over.
    ///
    /// # Errors
    /// As [`Files::put`].
    pub fn put_new(
        &self,
        file: &Path,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Option<PutReport>, FilesError> {
        self.guard_left()?;
        let (drive, op) = self.plan(target)?;
        if matches!(op, PendingOp::Replace { .. }) {
            return Ok(None);
        }
        self.put_planned(file, drive, op, None, false, progress, &|| true)
            .map(Some)
    }

    /// [`Files::put`] for a program: `None`, and nothing changed, where it would write
    /// over a file that waits in its drive's inbox by now (D-80), on the drive or still
    /// on its way there from this device. It may be the person's own words, so that is
    /// theirs to approve. The gate asked before; this is asked of the plan that is sent.
    ///
    /// # Errors
    /// As [`Files::put`].
    pub fn put_by_a_program(
        &self,
        file: &Path,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Option<PutReport>, FilesError> {
        self.guard_left()?;
        let (drive, op) = self.plan(target)?;
        if self.writes_over_the_inbox(&op)? {
            return Ok(None);
        }
        self.put_planned(file, drive, op, None, false, progress, &|| true)
            .map(Some)
    }

    /// Whether `op` puts other bytes in the place of a file in its drive's inbox,
    /// one that waits in this device's queue among them.
    fn writes_over_the_inbox(&self, op: &PendingOp) -> Result<bool, FilesError> {
        let stands = match op {
            PendingOp::Replace { .. } => true,
            PendingOp::Create { .. } => {
                let waiting = self.queue.load()?;
                waiting.iter().any(|earlier| same_place(&earlier.op, op))
            }
        };
        if !stands {
            return Ok(false);
        }
        let Some(folder) = self.entry(place(op).0)? else {
            return Ok(true);
        };
        let (_, path) = self.path_of(&folder)?;
        Ok(is_an_inbox(path.split('/').next().unwrap_or_default()))
    }

    /// [`Files::put`] of an operation already planned. `still` is asked after
    /// the bytes went up (or were read to be queued) and before anything
    /// names them: `false` means the file is no longer the one that was read
    /// (tier 4, 119.2), and nothing is queued or sent — the put answers
    /// [`Dropped::SourceChanged`]. A failed upload of a file that moved is the
    /// same answer, not an error.
    #[allow(clippy::too_many_arguments)] // One put, each part of it once.
    pub(crate) fn put_planned(
        &self,
        file: &Path,
        drive: String,
        op: PendingOp,
        conflict_of: Option<String>,
        written: bool,
        progress: &mut dyn FnMut(Progress),
        still: &dyn Fn() -> bool,
    ) -> Result<PutReport, FilesError> {
        self.put_planned_relying(
            (file, None),
            drive,
            op,
            conflict_of,
            written,
            progress,
            still,
            Relies::Nothing,
        )
    }

    /// [`Files::put_planned`] for uploading the conflict copy of a `Copy`-held file
    /// in place (`after_stop::send_copy`): allows only a `Create` conflict copy naming
    /// that hold's own entry.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn put_planned_copy(
        &self,
        file: &Path,
        drive: String,
        op: PendingOp,
        conflict_of: Option<String>,
        written: bool,
        progress: &mut dyn FnMut(Progress),
        still: &dyn Fn() -> bool,
    ) -> Result<PutReport, FilesError> {
        self.put_planned_inner(
            (file, None),
            drive,
            op,
            conflict_of,
            (written, written),
            progress,
            still,
            Relies::Nothing,
            false,
            true,
        )
    }

    /// [`Files::put`] for a held file a person explicitly chose to send in
    /// passless mode: skips only the held-file refusal while still obeying the
    /// drive look gate.
    pub(crate) fn put_chosen_held(
        &self,
        file: &Path,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<PutReport, FilesError> {
        self.guard_left()?;
        let (drive, op) = self.plan(target)?;
        self.put_planned_inner(
            (file, None),
            drive,
            op,
            None,
            (false, false),
            progress,
            &|| true,
            Relies::Nothing,
            true,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)] // One put, each part of it once.
    fn put_planned_relying(
        &self,
        file: (&Path, Option<&str>),
        drive: String,
        op: PendingOp,
        conflict_of: Option<String>,
        written: bool,
        progress: &mut dyn FnMut(Progress),
        still: &dyn Fn() -> bool,
        relies: Relies<'_>,
    ) -> Result<PutReport, FilesError> {
        self.put_planned_inner(
            file,
            drive,
            op,
            conflict_of,
            (written, written),
            progress,
            still,
            relies,
            false,
            false,
        )
    }

    /// `written`: all that the file has more than the drive's version is what a person wrote in
    /// keeper; `typed`: some of it is.
    #[allow(clippy::too_many_arguments)] // One put, each part of it once.
    fn put_planned_inner(
        &self,
        (file, holds): (&Path, Option<&str>),
        drive: String,
        op: PendingOp,
        conflict_of: Option<String>,
        (written, typed): (bool, bool),
        progress: &mut dyn FnMut(Progress),
        still: &dyn Fn() -> bool,
        relies: Relies<'_>,
        allow_held: bool,
        allow_copy_of: bool,
    ) -> Result<PutReport, FilesError> {
        if self.awaits_file_list(&drive)? {
            return Err(self.no_file_list(&drive));
        }
        let copy_of = match (&op, allow_copy_of) {
            (PendingOp::Create { .. }, true) => conflict_of.as_deref(),
            _ => None,
        };
        let changed = |op: &PendingOp, content_id: String, size: u64| PutReport {
            request_id: String::new(),
            waited_as: String::new(),
            entry_id: match op {
                PendingOp::Create { entry_id, .. } | PendingOp::Replace { entry_id, .. } => {
                    entry_id.clone()
                }
            },
            content_id,
            size,
            outcome: PutOutcome::Dropped(Dropped::SourceChanged),
            bytes_sent: 0,
            parts_sent: 0,
            parts_skipped: 0,
            held: false,
            revision: None,
        };
        let (target, checked_dev, checked_sample) = match if allow_held {
            crate::after_stop::canonical_regular_file(file)
        } else {
            self.refuse_held_file_for(file, copy_of)
        } {
            Ok(checked) => checked,
            Err(_) if !still() => return Ok(changed(&op, String::new(), 0)),
            Err(error) => return Err(error),
        };
        let upload_file: &Path = target.as_path();
        if relies == Relies::Unsaid {
            // Before a mark is taken off or a byte goes up for it; and again as it is queued.
            let content = || {
                if let Some(holds) = holds {
                    return Ok(holds.to_owned());
                }
                let read = crate::cache::digest_file(upload_file);
                let (hex, _) = read.map_err(|error| FilesError::storage("put", &error))?;
                Ok(format!("sha256:{hex}"))
            };
            let waiting = self.queue.load()?;
            self.passes_nothing((&drive, &op), (upload_file, &content), typed, &waiting)?;
        }
        // While the drive's files here are looked at the put waits, and its bytes with it.
        let looked_at = self.is_looked_at(&drive)?;
        let mut sent = (0, 0, 0);
        let modified = mtime_ms(upload_file);
        // Bytes from elsewhere that never went up may be what these were made
        // from: this put takes their place in the queue, and their word.
        let written = written
            && !self
                .queue
                .load()?
                .iter()
                .any(|earlier| !earlier.written && same_place(&earlier.op, &op));
        // Until its mark is gone nothing goes up: the put waits in the queue.
        let may_go = match &op {
            _ if looked_at => false,
            PendingOp::Replace { entry_id, .. } if !written => {
                self.unmark(entry_id)? == Unmarked::Done
            }
            _ => true,
        };
        // Re-verify the canonical path right after unmark so a replacement or symlink swap
        // in that window cannot send unverified or held bytes.
        let same_target =
            |path: &Path, expected_dev: u64, expected_inode: u64| -> Result<bool, FilesError> {
                let meta = match std::fs::symlink_metadata(path) {
                    Ok(meta) => meta,
                    Err(_) => return Ok(false),
                };
                if meta.file_type().is_symlink() {
                    return Err(FilesError::PathRefused(format!(
                        "{} is a symbolic link",
                        path.display()
                    )));
                }
                if !meta.is_file() {
                    return Ok(false);
                }
                let now_dev = crate::local::held::dev_of_metadata(path, &meta);
                let now_sample = keeper_folder::stability::FileSample::from_metadata(&meta);
                Ok(now_dev == expected_dev && now_sample.inode == expected_inode)
            };
        if !same_target(&target, checked_dev, checked_sample.inode)? {
            if !allow_held {
                if let Err(error @ (FilesError::Local(_) | FilesError::PathRefused(_))) =
                    self.refuse_held_file_for(&target, copy_of)
                {
                    return Err(error);
                }
            }
            return Ok(changed(&op, String::new(), 0));
        }
        let staged = self.transfer.as_ref().filter(|_| may_go).map(|transfer| {
            let media = Some(keeper_files_api::names::media_type(place(&op).1));
            let staged = transfer.stage_put(upload_file, media, op.upload_target(), None, progress);
            self.sweep_after_upload();
            staged
        });
        let uploaded = match staged {
            Some(Ok(uploaded)) => Some(uploaded),
            Some(Err(_)) if !still() => return Ok(changed(&op, String::new(), 0)),
            Some(Err(error)) if unreachable(&error) => None,
            Some(Err(error)) => return Err(error.into()),
            None => None,
        };
        let (content_id, size, body) = match uploaded {
            Some(stage) => {
                sent = (
                    stage.upload.bytes_sent,
                    stage.upload.parts_sent,
                    stage.upload.parts_skipped,
                );
                PendingBody::after_stage(stage)
            }
            None => {
                // The file itself waits for the store: its plan file (if a
                // cut upload left one) still matches it, so the next upload
                // continues rather than starts over. A file changed before
                // then no longer hashes to the queued id and is refused.
                let (hex, size) = crate::cache::digest_file(upload_file)
                    .map_err(|error| FilesError::storage("put", &error))?;
                let body = std::path::absolute(upload_file)
                    .map_err(|error| FilesError::storage("put", &error))?;
                let content_id = format!("sha256:{hex}");
                self.note_read(&body, &content_id, checked_sample);
                (content_id, size, Some(PendingBody::Source(body)))
            }
        };
        // A caller's progress callback may remove a temporary source file once its final
        // byte has been staged (see `staging_the_last_part_never_rereads_the_source_for_a_queued_put`),
        // so `NotFound` after staging is permitted here; any other `symlink_metadata` error
        // (e.g. `PermissionDenied` or I/O) fails closed, and any symlink or inode change rejects.
        let replaced = match std::fs::symlink_metadata(&target) {
            Ok(meta) => {
                meta.file_type().is_symlink()
                    || !meta.is_file()
                    || crate::local::held::dev_of_metadata(&target, &meta) != checked_dev
                    || keeper_folder::stability::FileSample::from_metadata(&meta).inode
                        != checked_sample.inode
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(FilesError::storage("put", &error)),
        };
        if replaced {
            let mut report = changed(&op, content_id, size);
            (report.bytes_sent, report.parts_sent, report.parts_skipped) = sent;
            return Ok(report);
        }
        if !still() {
            let mut report = changed(&op, content_id, size);
            (report.bytes_sent, report.parts_sent, report.parts_skipped) = sent;
            return Ok(report);
        }
        let mut pending = Pending {
            request_id: ulid::Ulid::new().to_string(),
            drive,
            op,
            content_id,
            size,
            mtime_ms: modified,
            body,
            conflict_of,
            recreates: false,
            refused: None,
            written,
            landed: false,
            domain: None,
            membership: None,
            ambiguous_owner: false,
            again: None,
            typed,
            unseen_holder: None,
        };
        // A put to the same place that never reached the store (its upload
        // cut, or made offline) was never sent: this put replaces it rather
        // than racing it into a conflict copy of the person's own bytes. One
        // whose bytes it does not have goes first, as it would have gone with
        // the server there: nothing else has them.
        let _queue_guard = self.lock_queue();
        // Again, in the step that writes it, serialized under the queue file lock.
        let coalesced = self.queue.mutate(|waiting| {
            if self.awaits_file_list(&pending.drive)? {
                return Err(self.no_file_list(&pending.drive));
            }
            self.still_relied_with(&pending.op, relies, waiting)?;
            if let (
                Relies::Bytes(content_id),
                PendingOp::Replace {
                    entry_id,
                    expected_revision,
                    ..
                },
            ) = (relies, &mut pending.op)
            {
                *expected_revision = self.made_over(entry_id, content_id, waiting)?;
            }
            if relies == Relies::Unsaid {
                let place = (pending.drive.as_str(), &pending.op);
                let content = || Ok(pending.content_id.clone());
                self.passes_nothing(place, (upload_file, &content), typed, waiting)?;
            }
            let mut coalesced = Vec::new();
            waiting.retain(|earlier| {
                if !matches!(earlier.body, Some(PendingBody::Source(_)))
                    || !same_place(&earlier.op, &pending.op)
                    || !takes_in(
                        &pending,
                        upload_file,
                        earlier,
                        relies,
                        self.is_from_the_cache(earlier),
                    )
                {
                    return true;
                }
                // Require the non-blocking exclusive per-request lock before coalescing an
                // earlier `Source`: if another flusher actively holds `RequestLock`, keep
                // `earlier` untouched so an in-flight upload cannot be orphaned before handoff
                // publication.
                let Ok(Some(lock)) = self.queue.try_lock_request(&earlier.request_id) else {
                    return true;
                };
                // Preserve a started handoff even when offline or its directory is unreadable.
                if !matches!(
                    self.queue.handoff(&earlier.request_id).try_exists(),
                    Ok(false)
                ) {
                    drop(lock);
                    return true;
                }
                coalesced.push((earlier.clone(), lock));
                false
            });
            waiting.push(pending.clone());
            Ok((true, coalesced))
        })?;
        // Safe to unlink superseded request lock files now that the updated queue without them
        // is durably persisted on disk and we hold their verified live-inode locks.
        let coalesced: Vec<Pending> = coalesced
            .into_iter()
            .map(|(earlier, lock)| {
                lock.remove();
                earlier
            })
            .collect();
        // What was made from the last copy of a save has it too, once keeper itself keeps these
        // bytes: then that one needs no file of its own beside this.
        if let Relies::Bytes(content_id) = relies {
            let copy = (pending.entry_id().to_owned(), content_id.to_owned());
            let is_kept = !matches!(pending.body, Some(PendingBody::Source(_)))
                || self.is_from_the_cache(&pending);
            if is_kept && self.local.last_copies()?.contains(&copy) {
                self.local.forget_last_copy(&copy)?;
            }
        }
        let here = self.here_of(&pending.drive, &pending.op);
        let record =
            crate::local::pending_row(&pending.request_id, &pending.op, &pending.content_id);
        // What was made from bytes that waited has them too: whatever comes, it is kept.
        let relies = match relies {
            Relies::Bytes(_) | Relies::Unsaid => Relies::Nothing,
            other => other,
        };
        let report = self.commit(pending, may_go, relies);
        let is_kept = match &report {
            Ok(report) => !matches!(report.outcome, PutOutcome::Dropped(_)),
            Err(FilesError::NoFileList(_)) => true,
            Err(_) => false,
        };
        for earlier in &coalesced {
            if is_kept {
                self.local.delete_pending(&earlier.request_id)?;
            } else {
                self.let_go(earlier)?;
            }
        }
        let mut report = report?;
        report.bytes_sent += sent.0;
        report.parts_sent += sent.1;
        report.parts_skipped += sent.2;
        self.record_put(Some(file), here, record, &report)?;
        Ok(report)
    }

    /// Commit every waiting put, oldest first; what became of each. Stops
    /// at the first that cannot reach the server (the rest wait behind it,
    /// in order). A queued put whose source disappeared or changed, or whose
    /// place is in `temp` now, is dropped, and a refused put and one that waits
    /// for its file's mark stay queued; none stops the flush.
    ///
    /// # Errors
    /// The first put's that failed, once each had its turn; and at once this
    /// device's own trouble (its queue cannot be read or written).
    pub fn flush(&self) -> Result<Vec<PutReport>, FilesError> {
        self.guard_left()?;
        let _queue_guard = self.lock_queue();
        self.flush_locked()
    }

    /// Flush used by folder sync (`write_back`, `on_round`, `sync_now`):
    /// reconciles mark-cleanup obligations without letting a persistent
    /// cleanup error suppress walking folders, following moves, syncing pins,
    /// releasing files, or reporting uploaded puts. Runs queued byte uploads
    /// when `run_uploads` is true: what fails of one put is that put's, and
    /// only trouble of this device itself is an error here.
    pub(crate) fn flush_for_sync(&self, run_uploads: bool) -> Result<Vec<PutReport>, FilesError> {
        self.guard_left()?;
        let _queue_guard = self.lock_queue();
        if let Err(error) = self.reconcile_mark_cleanups() {
            tracing::warn!(%error, "files: mark cleanup reconciliation error; continuing folder sync");
        }
        let flushed = match run_uploads {
            true => self.flush_uploads_locked(false),
            false => Ok(Vec::new()),
        };
        let flushed = flushed.and_then(|reports| self.forget_what_is_over().map(|()| reports));
        // Told on the card of a drive that waits for it.
        let fails = &self.locks.queue_fails;
        fails.store(flushed.is_err(), std::sync::atomic::Ordering::Relaxed);
        flushed
    }

    fn flush_locked(&self) -> Result<Vec<PutReport>, FilesError> {
        // Reconcile mark-cleanup obligations in their own pass independent of
        // FIFO byte uploads so a blocked upload never starves mark cleanup, and
        // a single cleanup error never blocks unrelated uploads.
        let cleanup_err = self.reconcile_mark_cleanups().err();
        match self.flush_uploads_locked(true) {
            Ok(reports) => match cleanup_err {
                Some(err) => Err(err),
                None => Ok(reports),
            },
            Err(upload_err) => Err(cleanup_err.unwrap_or(upload_err)),
        }
    }

    /// `asked`: somebody waits to hear what went wrong with a put.
    fn flush_uploads_locked(&self, asked: bool) -> Result<Vec<PutReport>, FilesError> {
        let mut reports = Vec::new();
        // Told once everybody had their turn.
        let mut trouble = None;
        for pending in self.queue.load()? {
            let pending = self.as_it_waits(pending)?;
            if self.awaits_file_list(&pending.drive)? {
                let mut report = waits(&pending);
                report.held = true;
                reports.push(report);
                continue;
            }
            let before = pending.clone();
            let is_copy = before.conflict_of.is_some();
            let report = match self.commit(pending, false, Relies::Nothing) {
                Ok(report) => report,
                Err(FilesError::NoFileList(_)) => {
                    let mut report = waits(&before);
                    report.held = true;
                    report
                }
                Err(error) => {
                    // This device's own: its disk is full, its queue is not to be read. The next
                    // put would meet the same. Only a copy the person never asked for holds up
                    // nobody's saves even then.
                    let own = matches!(error, FilesError::Storage(_)) && !cannot_be_read(&before);
                    if own && !is_copy {
                        return Err(error);
                    }
                    let report = self.failed(&before, &error)?;
                    if own || (asked && !is_copy) {
                        trouble.get_or_insert(error);
                    }
                    report
                }
            };
            self.record_flushed(&before, &report)?;
            let unreached = report.outcome == PutOutcome::Queued && !report.held;
            reports.push(report);
            if unreached {
                break;
            }
        }
        trouble.map_or(Ok(reports), Err)
    }

    /// `put` as the queue has it by now: one that went before it may have moved
    /// it to another base, and what is noted when it is over goes by that.
    fn as_it_waits(&self, put: Pending) -> Result<Pending, FilesError> {
        Ok(self.queue.find_current(&put.request_id)?.unwrap_or(put))
    }

    /// What is told of the waiting `put` that failed with `error`: it stays as
    /// it is, under its request, and is asked again by the next flush; unless
    /// the server decided, in a word of the contract, and it is over.
    fn failed(&self, put: &Pending, error: &FilesError) -> Result<PutReport, FilesError> {
        let mut report = waits(put);
        let id = put.entry_id();
        // As it was, or as the copy it became meanwhile.
        let still = self.queue.load()?.iter().any(|other| {
            other.request_id == put.request_id
                || (other.conflict_of.as_deref() == Some(id) && other.content_id == put.content_id)
                || (other.conflict_of.is_some() && other.entry_id() == id)
        });
        if still {
            self.note_trouble(put, error);
        } else {
            tracing::warn!(code = %word_of(error), "files: a waiting put was refused, and is over");
            self.let_go(put)?;
            report.outcome = PutOutcome::Refused {
                reason: word_of(error),
            };
        }
        Ok(report)
    }

    fn trouble(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Trouble>> {
        self.locks
            .trouble
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `put` waits on, for `error`. The log hears of it once and not with every
    /// pass, and the card once it lasts ([`Files::told_places`]).
    fn note_trouble(&self, put: &Pending, error: &FilesError) {
        self.note_word(put, word_of(error));
    }

    fn note_word(&self, put: &Pending, word: String) {
        let mut trouble = self.trouble();
        let noted = trouble
            .entry(put.request_id.clone())
            .or_insert_with(|| Trouble {
                times: 0,
                since_ms: self.now(),
                word: word.clone(),
            });
        // The wait for the mark is none of its failures, and does not count as one.
        if noted.word == MARK_UNSEEN && word != MARK_UNSEEN {
            (noted.times, noted.since_ms) = (0, self.now());
        }
        noted.times = noted.times.saturating_add(1);
        if is_news(noted.times, noted.word != word) {
            tracing::warn!(code = %word, times = noted.times, "files: a waiting put did not get through; it stays, and is asked again");
        }
        noted.word = word;
    }

    /// What became of the put that waited as `put`, in this device's records.
    fn record_flushed(&self, put: &Pending, report: &PutReport) -> Result<(), FilesError> {
        match &report.outcome {
            PutOutcome::Accepted => self.record_accepted(report),
            PutOutcome::Dropped(why @ (Dropped::SourceGone | Dropped::SourceChanged)) => {
                tracing::info!(
                    why = why.word(),
                    "files: a waiting put is over: its file is gone or was written since"
                );
                self.let_go(put)
            }
            PutOutcome::ConflictCopy { .. }
            | PutOutcome::Recreated { .. }
            | PutOutcome::Dropped(Dropped::StaysHere) => self.local.delete_pending(&put.request_id),
            PutOutcome::Queued | PutOutcome::Sent | PutOutcome::Refused { .. } => Ok(()),
        }
    }

    /// `put` is over and the server has not got its bytes: this device no
    /// longer says that it has, so that the next pass looks at the file again.
    /// Of a new file nothing is left. Of new bytes for a file the revision they
    /// were made from is, or the next save would be a conflict copy of the
    /// person's own file.
    fn let_go(&self, put: &Pending) -> Result<(), FilesError> {
        self.local.delete_pending(&put.request_id)?;
        let id = put.entry_id();
        let claims = self
            .local
            .seen(id)?
            .is_some_and(|seen| seen.content_id == put.content_id);
        // Kept beside the file by now, or on its way there: then its place is the copy's.
        let is_copied = |other: &Pending| {
            other.conflict_of.as_deref() == Some(id) && other.content_id == put.content_id
        };
        if !claims || self.queue.load()?.iter().any(is_copied) {
            return Ok(());
        }
        match (&put.op, self.entry(id)?) {
            (PendingOp::Create { .. }, None) => {
                self.local.forget_seen(id)?;
                self.local.delete_row(id)?;
            }
            (
                PendingOp::Replace {
                    expected_revision, ..
                },
                Some(entry),
            ) if entry.lifecycle == Lifecycle::Live
                && entry.content_id.as_deref() != Some(put.content_id.as_str()) =>
            {
                let unsent =
                    |row: &crate::local::Row| row.local_origin && row.synced_at_ms.is_none();
                if let Some(mut row) = self.local.row(id)?.filter(unsent) {
                    row.revision.clone_from(expected_revision);
                    self.local.upsert(&row)?;
                }
                // The next save goes on from this one: whose words these were is not forgotten.
                let own = put.written.then_some(put.content_id.as_str());
                self.local.set_own_save(id, own)?;
                self.local.forget_seen(id)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Clean away what this device noted of puts that are in no queue: they
    /// were settled, and only a stop between two steps left it. Of a new file
    /// the server never heard of, what says that this device has it as one
    /// goes too: it is a new file still. Not of a drive whose files are looked at
    /// after a stop: the look goes by these rows, and the drive's list here may be
    /// from before it.
    fn forget_what_is_over(&self) -> Result<(), FilesError> {
        // Read before the queue: a put is in the queue before it has a row.
        let rows = self.local.pending_rows()?;
        let last_copies = self.local.last_copies()?;
        if rows.is_empty()
            && last_copies.is_empty()
            && self.trouble().is_empty()
            && self.proven().is_empty()
        {
            return Ok(());
        }
        // Read `laid-by/` BEFORE active `files-queue.json`: `give_back` writes active
        // `files-queue.json` before unlinking `laid-by/<hash>/files-queue.json`, so reading
        // `laid-by/` first guarantees a put moving back into the active queue is seen by at
        // least one of the two reads.
        let laid = crate::local::laid_by::LaidBy::of_store(&self.layout, &self.local);
        let laid_waiting = laid.load_laid_queue();
        let waiting = self.queue.load_raw()?;
        if let Ok(laid_waiting) = laid_waiting {
            for copy in &last_copies {
                if !waiting.iter().any(|put| put.as_copy() == *copy)
                    && !laid_waiting.iter().any(|put| put.as_copy() == *copy)
                {
                    self.local.forget_last_copy(copy)?;
                }
            }
        }
        let is_in = |id: &str| waiting.iter().any(|put| put.request_id == id);
        self.trouble().retain(|id, _| is_in(id));
        let is_of_one = |content: &str| waiting.iter().any(|put| put.content_id == content);
        self.proven().retain(|(_, content), _| is_of_one(content));
        let looked_at = self.local.unwalked()?;
        for row in rows.iter().filter(|row| !is_in(&row.request_id)) {
            if !looked_at.is_empty() && self.is_in_one_of(row, &looked_at)? {
                continue;
            }
            if let (Some(id), Some(parent), None) =
                (&row.entry_id, &row.parent_id, &row.base_revision)
            {
                let parent_entry = self.entry(parent)?;
                let awaiting = match &parent_entry {
                    Some(entry) => self.awaits_file_list_key(&entry.drive_key)?,
                    None => {
                        let drive = match self.local.seen(id)? {
                            Some(seen) => Some(seen.drive),
                            None => self.local.row(id)?.map(|row| row.drive),
                        };
                        match drive {
                            Some(drive) => self.awaits_file_list(&drive)?,
                            None => false,
                        }
                    }
                };
                if awaiting {
                    continue;
                }
                let still = waiting
                    .iter()
                    .any(|put| put.entry_id() == id || put.conflict_of.as_ref() == Some(id));
                if !still && self.entry(id)?.is_none() && parent_entry.is_some() {
                    self.local.forget_seen(id)?;
                    self.local.delete_row(id)?;
                }
            }
            self.local.delete_pending(&row.request_id)?;
        }
        Ok(())
    }

    /// Whether something here speaks of the file `row` was noted for, as one of `drives`.
    fn is_in_one_of(
        &self,
        row: &crate::local::PendingRow,
        drives: &[String],
    ) -> Result<bool, FilesError> {
        let Some(id) = &row.entry_id else {
            return Ok(false);
        };
        let drive = match self.local.seen(id)? {
            Some(seen) => Some(seen.drive),
            None => self.local.row(id)?.map(|row| row.drive),
        };
        Ok(drive.is_some_and(|drive| drives.contains(&drive)))
    }

    /// Claim the single background flush slot for this domain without blocking.
    /// Returns `None` when the replica is not connected, another background
    /// flush is already scheduled, an upload or flush already holds the queue
    /// lock, or neither a non-refused put (with a transfer attached) nor a
    /// mark-cleanup obligation waits.
    #[cfg(feature = "module")]
    pub(crate) fn claim_background_flush(&self) -> Option<BackgroundFlushGuard> {
        use std::sync::atomic::Ordering;
        use std::sync::{Arc, PoisonError, TryLockError};

        if self.source.replica.state().link != keeper_ports::LinkState::Connected {
            return None;
        }
        // Claim `bg_flush` before probing `locks.queue` so concurrent reads
        // cannot transiently acquire `locks.queue` and cause a scheduled
        // background task's `flush_if_idle()` to drop out as `WouldBlock`.
        if self.locks.bg_flush.swap(true, Ordering::AcqRel) {
            return None;
        }
        let mut bg_guard = BackgroundFlushGuard {
            locks: Arc::clone(&self.locks),
            notifies: false,
        };
        let queue_guard = match self.locks.queue.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        let now = self.now();
        let may_go = |put: &Pending| {
            put.refused.is_none()
                && !put.again.as_ref().is_some_and(|again| again.pauses(now))
                && !self.awaits_file_list(&put.drive).unwrap_or(true)
                && self.unseen_holder_ready(put, now)
        };
        let has_puts = self.transfer.is_some()
            && self
                .pending()
                .ok()
                .is_some_and(|pending| pending.iter().any(may_go));
        let has_cleanups = self.local.has_mark_cleanups().unwrap_or(false);
        if !has_puts && !has_cleanups {
            // Reset `bg_flush` before releasing `queue_guard` so any put queued
            // right after sees `bg_flush == false` on the next read.
            drop(bg_guard);
            drop(queue_guard);
            return None;
        }
        {
            let (lock, _) = &self.locks.bg_flush_wait;
            *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
            bg_guard.notifies = true;
        }
        drop(queue_guard);
        Some(bg_guard)
    }

    #[cfg(feature = "module")]
    fn unseen_holder_ready(&self, put: &Pending, now: i64) -> bool {
        if self.awaits_file_list(&put.drive).unwrap_or(true) {
            return false;
        }
        let Some(unseen) = &put.unseen_holder else {
            return true;
        };
        let PendingOp::Create {
            parent_id, name, ..
        } = &put.op
        else {
            return true;
        };
        let fold = keeper_files_api::names::fold(name);
        if self
            .child_by_fold(parent_id, &fold)
            .ok()
            .flatten()
            .is_some()
        {
            return true;
        }
        match unseen.holder_id.as_deref() {
            Some(id) => self.entry(id).ok().flatten().is_some(),
            None => self
                .unseen_no_id_ready(parent_id, &fold, unseen, now)
                .unwrap_or(false),
        }
    }

    /// Wait up to `timeout` for any in-flight read-triggered background flush
    /// on this domain's layout to finish (including `record_accepted` and flag
    /// reset). Returns `true` once idle.
    #[cfg(feature = "module")]
    #[must_use]
    pub fn wait_background_flush(&self, timeout: std::time::Duration) -> bool {
        use std::sync::PoisonError;
        use std::time::Instant;

        let (lock, cvar) = &self.locks.bg_flush_wait;
        let deadline = Instant::now() + timeout;
        let mut active = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while *active {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (guard, result) = cvar
                .wait_timeout(active, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            active = guard;
            if result.timed_out() && *active {
                return false;
            }
        }
        true
    }

    /// Flush waiting puts only if the queue lock is currently uncontended so a
    /// read-triggered background worker never queues behind an active upload.
    #[cfg(feature = "module")]
    pub(crate) fn flush_if_idle(&self) -> Result<Vec<PutReport>, FilesError> {
        use std::sync::TryLockError;

        self.guard_left()?;
        let _queue_guard = match self.locks.queue.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return Ok(Vec::new()),
        };
        self.flush_locked()
    }

    /// Without the `module` feature nothing is edited live here, so a conflict keeps its copy.
    #[cfg(not(feature = "module"))]
    #[allow(clippy::unused_self)]
    fn merged_live(&self, _: &Pending) -> bool {
        false
    }

    /// [`Files::flush`] of the waiting puts of the file `entry_id` alone: whatever large file
    /// waits before them, a page being opened does not.
    #[cfg(feature = "module")]
    pub(crate) fn flush_entry(&self, entry_id: &str) -> Result<(), FilesError> {
        self.guard_left()?;
        let _queue_guard = self.lock_queue();
        let waiting = self.queue.load()?;
        for pending in waiting.into_iter().filter(|put| put.entry_id() == entry_id) {
            let pending = self.as_it_waits(pending)?;
            if self.awaits_file_list(&pending.drive)? {
                continue;
            }
            let before = pending.clone();
            let report = match self.commit(pending, false, Relies::Nothing) {
                Ok(report) => report,
                Err(FilesError::NoFileList(_)) => continue,
                Err(error) => return Err(error),
            };
            self.record_flushed(&before, &report)?;
            if matches!(report.outcome, PutOutcome::Queued | PutOutcome::Sent) {
                break;
            }
        }
        Ok(())
    }

    /// The drive and operation a put to `target` plans, from the replica.
    /// [`FilesError::PathRefused`] for a target in the drive's `temp`, whose
    /// files stay on their device.
    pub(crate) fn plan(&self, target: &Target) -> Result<(String, PendingOp), FilesError> {
        match target {
            Target::Entry(_) => {
                let entry = self.resolve(target)?;
                if entry.kind != Kind::File {
                    return Err(FilesError::NotAFile(entry.id));
                }
                let (drive, path) = self.path_of(&entry)?;
                if self.awaits_file_list(&drive)? {
                    return Err(self.no_file_list(&drive));
                }
                if in_temp(&path, false) {
                    return Err(FilesError::PathRefused(TEMP_SENTENCE.to_owned()));
                }
                Ok((
                    drive,
                    PendingOp::Replace {
                        entry_id: entry.id,
                        expected_revision: entry.revision,
                        parent_id: entry.parent_id,
                        name: entry.name,
                    },
                ))
            }
            Target::Path { drive, path } => {
                let segments = keeper_paths::plain_segments(path)
                    .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))?;
                let Some(leaf) = segments.last().and_then(|leaf| leaf.to_str()) else {
                    return Err(FilesError::PathRefused(path.clone()));
                };
                keeper_files_api::names::admit_name(leaf)
                    .map_err(|_| FilesError::NameRefused(leaf.to_owned()))?;
                if in_temp(path, false) {
                    return Err(FilesError::PathRefused(TEMP_SENTENCE.to_owned()));
                }
                let canonical = self.drive(drive)?;
                if self.awaits_file_list(&canonical.name)? {
                    return Err(self.no_file_list(&canonical.name));
                }
                let parent_path = path.rsplit_once('/').map_or("", |(parent, _)| parent);
                let parent = self.resolve_path(drive, parent_path)?;
                if parent.kind != Kind::Dir {
                    return Err(FilesError::NotAFolder(parent.id));
                }
                let (drive, _) = self.path_of(&parent)?;
                if self.awaits_file_list(&drive)? {
                    return Err(self.no_file_list(&drive));
                }
                let fold = keeper_paths::names::name_fold(leaf);
                let op = match self.child_by_fold(&parent.id, &fold)? {
                    Some(existing) if existing.kind == Kind::Dir => {
                        return Err(FilesError::NotAFile(existing.id));
                    }
                    Some(existing) => PendingOp::Replace {
                        entry_id: existing.id,
                        expected_revision: existing.revision,
                        parent_id: parent.id,
                        name: existing.name,
                    },
                    None => PendingOp::Create {
                        entry_id: ulid::Ulid::new().to_string(),
                        parent_id: parent.id,
                        name: leaf.to_owned(),
                    },
                };
                Ok((drive, op))
            }
        }
    }

    /// Whether `pending` writes into its drive's `temp`, as the manifest
    /// holds its place now: the folder may have been renamed or moved since
    /// the put was planned. A place whose rows make no path is not known to.
    pub(crate) fn goes_into_temp(&self, pending: &Pending) -> Result<bool, FilesError> {
        if self.awaits_file_list(&pending.drive)? {
            return Err(self.no_file_list(&pending.drive));
        }
        let (parent_id, name) = pending.place();
        let written = match &pending.op {
            PendingOp::Replace { entry_id, .. } => self.entry(entry_id)?,
            PendingOp::Create { .. } => None,
        };
        let place = match written {
            Some(entry) => self.path_of(&entry).map(|(_, path)| path),
            None => match self.entry(parent_id)? {
                Some(parent) => self
                    .path_of(&parent)
                    .map(|(_, folder)| crate::writeback::join(&folder, name)),
                None => return Ok(false),
            },
        };
        match place {
            Ok(path) => Ok(in_temp(&path, false)),
            Err(FilesError::Row(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Take over what a commit cut short had already stored of `pending`'s
    /// bytes, if anything.
    fn recover_staged(&self, pending: &mut Pending) -> Result<Recovered, FilesError> {
        let Some(transfer) = &self.transfer else {
            return Ok(Recovered::Unreached);
        };
        let handoff = self.queue.handoff(&pending.request_id);
        let has_handoff = handoff
            .try_exists()
            .map_err(|error| FilesError::storage("recover staged handoff", &error))?;
        // Before promoting a surviving handoff receipt, check the source path without
        // following symlinks: `NotFound` preserves crash recovery when the source was
        // removed after staging, I/O errors fail closed, and symlinks drop as
        // `SourceChanged` instead of promoting.
        if has_handoff {
            if let Some(PendingBody::Source(body)) = pending.body.as_ref() {
                match std::fs::symlink_metadata(body) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() || !meta.is_file() {
                            match self.queue.settle(pending, None) {
                                Ok(true) => {
                                    crate::queue::Queue::release_handoff(&handoff)?;
                                    return Ok(Recovered::Changed);
                                }
                                Ok(false) => {
                                    if matches!(self.membership.is_held(), Ok(false)) {
                                        self.let_go_of_handoff(&handoff);
                                    }
                                    return Ok(Recovered::Held);
                                }
                                Err(error) => {
                                    if matches!(self.membership.is_held(), Ok(false)) {
                                        self.let_go_of_handoff(&handoff);
                                    }
                                    return Err(error);
                                }
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(FilesError::storage("put", &error)),
                }
            }
        }
        match transfer.recover_put(&handoff, &pending.content_id, pending.size) {
            Ok(Some(staged)) => {
                // Historic send counters belong to the handoff, not to this replay call.
                let before = pending.clone();
                pending.body = PendingBody::after_stage(staged).2;
                match self.queue.settle(&before, Some(pending)) {
                    Ok(true) => {}
                    Ok(false) => {
                        if matches!(self.membership.is_held(), Ok(false)) {
                            self.let_go_of_handoff(&handoff);
                        }
                        return Ok(Recovered::Held);
                    }
                    Err(error) => {
                        if matches!(self.membership.is_held(), Ok(false)) {
                            self.let_go_of_handoff(&handoff);
                        }
                        return Err(error);
                    }
                }
                // The successor state (`Placement` or `None`) is now durably persisted in the
                // queue, so retiring the original handoff is safe even if a later step waits.
                crate::queue::Queue::release_handoff(&handoff)?;
                Ok(Recovered::Done)
            }
            Ok(None) => Ok(Recovered::Done),
            Err(error) => match StoreSays::of(error) {
                StoreSays::Nothing => Ok(Recovered::Unreached),
                StoreSays::Later(error) => {
                    tracing::debug!(%error, "files: the store puts an upload off; it waits");
                    Ok(Recovered::Held)
                }
                StoreSays::Refused(error) | StoreSays::Uncertain(error) => Err(error.into()),
            },
        }
    }

    /// The domain was left: the handoff goes with the put it is of. One whose put still waits in the
    /// queue is that put's, and is laid by with it or was given back with it; one whose put was
    /// already laid by goes beside it there; nobody needs another.
    fn let_go_of_handoff(&self, handoff: &Path) {
        let Ok(_lock) = crate::queue::lock_queue_file(&self.layout.queue_file) else {
            return;
        };
        let queue = crate::queue::Queue::new(self.layout.queue_file.clone());
        let Ok(waiting) = queue.load_raw() else {
            return;
        };
        let handoff_abs = crate::local::laid_by::abs_or_self(handoff);
        let is_its = |put: &Pending| {
            crate::local::laid_by::abs_or_self(&queue.handoff(&put.request_id)) == handoff_abs
        };
        if waiting.iter().any(is_its) {
            return;
        }
        let laid_by =
            crate::local::laid_by::LaidBy::of_store(&self.layout, self.membership.local());
        match laid_by.has_put_for_handoff(handoff) {
            Ok(true) => {
                let _ = self.membership.local().clear_ended_whole();
                let _ = laid_by.take_handoff(handoff);
            }
            Ok(false) => {
                let _ = crate::queue::Queue::release_handoff(handoff);
            }
            Err(_) => {}
        }
    }

    /// Verify `self.membership` is still held at its original generation. If the domain departed
    /// (`Ok(false)`), clean up both `handoff` and `req_lock` and fail closed; if the membership
    /// check itself fails transiently (`Err`), fail closed without deleting `handoff`.
    fn ensure_still_held(
        &self,
        handoff: &Path,
        req_lock: crate::queue::RequestLock,
    ) -> Result<crate::queue::RequestLock, FilesError> {
        match self.membership.is_held() {
            Ok(true) => Ok(req_lock),
            Ok(false) => {
                self.let_go_of_handoff(handoff);
                req_lock.remove();
                Err(FilesError::Storage("the domain was left".into()))
            }
            Err(error) => Err(error),
        }
    }

    /// Clean up both `handoff` and `req_lock` when the domain has confirmed departure.
    fn cleanup_if_departed(&self, handoff: &Path, req_lock: crate::queue::RequestLock) {
        if matches!(self.membership.is_held(), Ok(false)) {
            self.let_go_of_handoff(handoff);
            req_lock.remove();
        }
    }

    /// Upload what `pending` still owes the store, send its command and
    /// read its receipt; settle the queue by the answer. `unmarked`: its
    /// file's mark was seen to be off just now. A conflict with what it `relies`
    /// on is the caller's to hear, who waits for the answer; a put that waited
    /// relies on nothing any more, and its bytes are kept.
    fn commit(
        &self,
        pending: Pending,
        unmarked: bool,
        relies: Relies<'_>,
    ) -> Result<PutReport, FilesError> {
        let report = self.commit_held(pending, unmarked, relies);
        self.sweep_after_upload();
        report
    }

    /// An upload in parts keeps its plan in a directory that it makes where there is none: of a
    /// domain that was left meanwhile that goes, too.
    pub(crate) fn sweep_after_upload(&self) {
        if let Err(error) = self.sweep_if_left() {
            tracing::warn!(%error, "files: what an upload left behind was not looked at");
        }
    }

    fn commit_held(
        &self,
        mut pending: Pending,
        unmarked: bool,
        relies: Relies<'_>,
    ) -> Result<PutReport, FilesError> {
        let mut report = PutReport {
            request_id: pending.request_id.clone(),
            waited_as: pending.request_id.clone(),
            entry_id: pending.entry_id().to_owned(),
            content_id: pending.content_id.clone(),
            size: pending.size,
            outcome: PutOutcome::Queued,
            bytes_sent: 0,
            parts_sent: 0,
            parts_skipped: 0,
            held: false,
            revision: None,
        };
        self.membership.still()?;
        // Its bytes wait with it. They are what was put, by their hash, whatever became of
        // the file since. Gate landed puts too before touching marks.
        if self.is_looked_at(&pending.drive)? {
            // What waits behind it for another drive need not.
            report.held = true;
            return Ok(report);
        }
        let mut unmarked = unmarked;
        for _ in 0..COPY_ATTEMPTS {
            // Serialize staging, handoff recovery, and destructive settlement per request across
            // processes, and revalidate the live queue entry before touching its handoff or state.
            let mut req_lock = self.queue.lock_request(&pending.request_id)?;
            let handoff = self.queue.handoff(&pending.request_id);
            match self.queue.find_current(&pending.request_id) {
                Ok(None) => {
                    req_lock.remove();
                    report.held = true;
                    return Ok(report);
                }
                Ok(Some(live)) => {
                    if !live.same_state(&pending) {
                        pending = live;
                    }
                }
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            }
            if pending.landed {
                // Atomically claim & persist legacy unstamped ownership under
                // `files-queue.json.lock` BEFORE `settle_landed` can call `unmark_for`, so a
                // quarantined landed replacement never removes writing marks.
                if pending.domain.is_none() {
                    match self.queue.claim_legacy_put(&pending.request_id) {
                        Ok(Some(claimed)) => pending = claimed,
                        Ok(None) => {
                            req_lock.remove();
                            report.held = true;
                            return Ok(report);
                        }
                        Err(error) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            return Err(error);
                        }
                    }
                } else {
                    req_lock = self.ensure_still_held(&handoff, req_lock)?;
                }
                return self.settle_landed(&pending, report, req_lock);
            }
            // Refused without a decision not long ago: the server would say the same.
            if pending
                .again
                .as_ref()
                .is_some_and(|again| again.pauses(self.now()))
            {
                let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                report.held = true;
                return Ok(report);
            }

            // Recover any completed staged handoff FIRST — before replacement conversion, temp
            // drop, parent revival, or local source checks — so staged bytes are never discarded
            // when the local source file disappeared or the parent/entry was deleted remotely.
            if matches!(pending.body, Some(PendingBody::Source(_))) {
                if self.transfer.is_some() {
                    match self.recover_staged(&mut pending) {
                        Ok(Recovered::Done) => {
                            req_lock = self.ensure_still_held(&handoff, req_lock)?;
                        }
                        Ok(Recovered::Unreached) => {
                            let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                            return Ok(report);
                        }
                        Ok(Recovered::Held) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            report.held = true;
                            return Ok(report);
                        }
                        Ok(Recovered::Changed) => {
                            req_lock.remove();
                            report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                            return Ok(report);
                        }
                        Err(error) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            return Err(error);
                        }
                    }
                } else if !matches!(handoff.try_exists(), Ok(false)) {
                    // Offline while a handoff file exists (or cannot be confirmed absent): wait
                    // for online recovery rather than converting or dropping staged bytes.
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    return Ok(report);
                }
            }

            // Atomically claim & persist legacy unstamped ownership under `files-queue.json.lock`
            // before any external mutation (`revive_parent`, `unmark_for`, `stage_put`,
            // `confirm_put`, `send`). Once stamped `domain = Some(domain)` on disk, no sibling
            // departure can subsequently quarantine this entry.
            if pending.domain.is_none() {
                match self.queue.claim_legacy_put(&pending.request_id) {
                    Ok(Some(claimed)) => pending = claimed,
                    Ok(None) => {
                        req_lock.remove();
                        report.held = true;
                        return Ok(report);
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
            }

            // Do not judge or upload a queued put while its drive's list is missing or partial.
            match self.awaits_file_list(&pending.drive) {
                Ok(true) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(self.no_file_list(&pending.drive));
                }
                Ok(false) => {}
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            }

            match self.resolve_pre_send(pending, report, req_lock)? {
                PreSend::Proceed(next_pending, next_report, next_lock) => {
                    pending = *next_pending;
                    report = next_report;
                    req_lock = next_lock;
                }
                PreSend::Continue(copy, next_report) => {
                    pending = *copy;
                    report = next_report;
                    continue;
                }
                PreSend::Return(done) => return Ok(done),
            }
            // A replace whose entry was deleted elsewhere before its bytes went up (or while
            // confirming placement) has nothing live to upload against: the matrix decides it now
            // from what the manifest holds, carrying forward either Source or recovered Placement.
            let replace_not_live = if relies == Relies::Nothing
                && matches!(pending.op, PendingOp::Replace { .. })
                && matches!(
                    pending.body,
                    Some(PendingBody::Source(_) | PendingBody::Placement { .. })
                ) {
                match self.entry(pending.entry_id()) {
                    Ok(entry) => entry.is_some_and(|entry| entry.lifecycle != Lifecycle::Live),
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
            } else {
                false
            };
            if replace_not_live {
                let carry = pending.body.clone();
                match self.apply_conflict_plan(&pending, None, carry, false, report, req_lock)? {
                    ConflictStep::Continue(copy, next_report) => {
                        pending = *copy;
                        report = next_report;
                        continue;
                    }
                    ConflictStep::Return(done) => return Ok(done),
                }
            }
            // Asked before a folder is brought back for it: nothing is made
            // in `temp` for bytes that stay here. Bytes already stored were
            // recovered above and are finished even if their source is gone.
            let stays_in_temp = if matches!(pending.body, Some(PendingBody::Source(_))) {
                match self.goes_into_temp(&pending) {
                    Ok(stays) => stays,
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
            } else {
                false
            };
            if stays_in_temp {
                if self.transfer.is_none() {
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    return Ok(report);
                }
                match self.queue.settle(&pending, None) {
                    Ok(true) => {
                        crate::queue::Queue::release_handoff(&handoff)?;
                        req_lock.remove();
                        report.outcome = PutOutcome::Dropped(Dropped::StaysHere);
                    }
                    Ok(false) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        report.held = true;
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
                return Ok(report);
            }
            match self.revive_parent(&mut pending) {
                Ok(Parent::Ready) => {}
                Ok(Parent::Waiting) => {
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    return Ok(report);
                }
                Ok(Parent::Held) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    report.held = true;
                    return Ok(report);
                }
                Ok(Parent::Refused(reason)) => {
                    return self.keep_refused(pending, report, reason, false, req_lock);
                }
                Ok(Parent::Dropped(why)) => {
                    match self.queue.settle(&pending, None) {
                        Ok(true) => {
                            crate::queue::Queue::release_handoff(&handoff)?;
                            req_lock.remove();
                            report.outcome = PutOutcome::Dropped(why);
                        }
                        Ok(false) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            report.held = true;
                        }
                        Err(error) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            return Err(error);
                        }
                    }
                    return Ok(report);
                }
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            }
            // Validate queued source files BEFORE taking away write marks so a changed,
            // missing, or unreadable source never clears marks first.
            let mut read_as = None;
            if let Some(body) = match pending.body.as_ref() {
                Some(PendingBody::Source(body)) => Some(body.clone()),
                _ => None,
            } {
                // Nothing goes up: then only whether it is there still, as it was read.
                if self.transfer.is_none() && matches!(self.is_lost(&pending), Ok(false)) {
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    return Ok(report);
                }
                read_as = FileSample::of(&body).ok().flatten();
                match verify_queued_source(&body, &pending.content_id) {
                    Ok(QueuedSource::Ready) => {}
                    Ok(QueuedSource::Changed) => {
                        match self.queue.settle(&pending, None) {
                            Ok(true) => {
                                crate::queue::Queue::release_handoff(&handoff)?;
                                req_lock.remove();
                                report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                            }
                            Ok(false) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                report.held = true;
                            }
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        return Ok(report);
                    }
                    Ok(QueuedSource::Gone) => {
                        match self.queue.settle(&pending, None) {
                            Ok(true) => {
                                crate::queue::Queue::release_handoff(&handoff)?;
                                req_lock.remove();
                                report.outcome = PutOutcome::Dropped(Dropped::SourceGone);
                            }
                            Ok(false) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                report.held = true;
                            }
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        return Ok(report);
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
            }
            if !std::mem::take(&mut unmarked) {
                match self.unmark_for(&pending) {
                    Ok(Unmarked::Done) => {}
                    Ok(Unmarked::Waiting) => {
                        let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                        self.note_word(&pending, MARK_UNSEEN.to_owned());
                        report.held = true;
                        return Ok(report);
                    }
                    // The file keeps what it has, and the person their bytes.
                    Err(FilesError::Marked(why)) => {
                        return self.keep_refused(pending, report, why, false, req_lock);
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
            }
            if let Some(body) = match pending.body.as_ref() {
                Some(PendingBody::Source(body)) => Some(body.clone()),
                _ => None,
            } {
                let Some(transfer) = &self.transfer else {
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    return Ok(report);
                };
                // Re-verify after unmark_for so a swap during unmark_for never reaches stage_put;
                // a file nobody touched since it was read is not read again.
                let is_as_read =
                    read_as.is_some() && FileSample::of(&body).ok().flatten() == read_as;
                let verified = match is_as_read {
                    true => Ok(QueuedSource::Ready),
                    false => verify_queued_source(&body, &pending.content_id),
                };
                match verified {
                    Ok(QueuedSource::Ready) => {}
                    Ok(QueuedSource::Changed) => {
                        match self.queue.settle(&pending, None) {
                            Ok(true) => {
                                crate::queue::Queue::release_handoff(&handoff)?;
                                req_lock.remove();
                                report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                            }
                            Ok(false) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                report.held = true;
                            }
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        return Ok(report);
                    }
                    Ok(QueuedSource::Gone) => {
                        match self.queue.settle(&pending, None) {
                            Ok(true) => {
                                crate::queue::Queue::release_handoff(&handoff)?;
                                req_lock.remove();
                                report.outcome = PutOutcome::Dropped(Dropped::SourceGone);
                            }
                            Ok(false) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                report.held = true;
                            }
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        return Ok(report);
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
                req_lock = self.ensure_still_held(&handoff, req_lock)?;
                if pending.domain.is_none() {
                    match self.queue.claim_legacy_put(&pending.request_id) {
                        Ok(Some(claimed)) => pending = claimed,
                        Ok(None) => {
                            req_lock.remove();
                            report.held = true;
                            return Ok(report);
                        }
                        Err(error) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            return Err(error);
                        }
                    }
                }
                match transfer.stage_put(
                    &body,
                    Some(keeper_files_api::names::media_type(pending.place().1)),
                    pending.op.upload_target(),
                    Some(&handoff),
                    &mut |_| {},
                ) {
                    Ok(stage) => {
                        let post_meta = std::fs::symlink_metadata(&body);
                        let swapped = match &post_meta {
                            Ok(meta) => meta.file_type().is_symlink() || !meta.is_file(),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                            Err(_) => false,
                        };
                        if stage.upload.content_id != pending.content_id || swapped {
                            match self.queue.settle(&pending, None) {
                                Ok(true) => {
                                    crate::queue::Queue::release_handoff(&handoff)?;
                                    req_lock.remove();
                                    report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                                }
                                Ok(false) => {
                                    self.cleanup_if_departed(&handoff, req_lock);
                                    report.held = true;
                                }
                                Err(error) => {
                                    self.cleanup_if_departed(&handoff, req_lock);
                                    return Err(error);
                                }
                            }
                            return Ok(report);
                        }
                        if let Err(error) = post_meta {
                            // Post-stage source verification failed with an I/O error (e.g.
                            // PermissionDenied): drop the unverified handoff receipt so the next
                            // flush must re-verify the source rather than promoting it blindly.
                            crate::queue::Queue::release_handoff(&handoff)?;
                            self.cleanup_if_departed(&handoff, req_lock);
                            return Err(FilesError::storage("put", &error));
                        }
                        report.bytes_sent += stage.upload.bytes_sent;
                        report.parts_sent += stage.upload.parts_sent;
                        report.parts_skipped += stage.upload.parts_skipped;
                        let before = pending.clone();
                        pending.body = PendingBody::after_stage(stage).2;
                        match self.queue.settle(&before, Some(&pending)) {
                            Ok(true) => {}
                            Ok(false) => {
                                // If the domain departed while `stage_put` was in flight, clean up
                                // the newly written handoff and lock instead of leaving orphans.
                                self.cleanup_if_departed(&handoff, req_lock);
                                report.held = true;
                                return Ok(report);
                            }
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                    }
                    Err(error) => {
                        let req_lock = self.ensure_still_held(&handoff, req_lock)?;
                        match StoreSays::of(error) {
                            StoreSays::Nothing => return Ok(report),
                            StoreSays::Later(error) => {
                                tracing::debug!(%error, "files: the store puts an upload off; it waits");
                                report.held = true;
                                return Ok(report);
                            }
                            StoreSays::Refused(why) if pending.conflict_of.is_some() => {
                                return self.keep_refused(
                                    pending,
                                    report,
                                    why.to_string(),
                                    false,
                                    req_lock,
                                );
                            }
                            StoreSays::Refused(error) | StoreSays::Uncertain(error) => {
                                return Err(error.into());
                            }
                        }
                    }
                }
            }
            // Source is no longer authoritative on disk. A crash before this unlink
            // leaves a harmless receipt; replay of Placement/ready retires it too.
            crate::queue::Queue::release_handoff(&handoff)?;
            if matches!(pending.body, Some(PendingBody::Placement { .. })) {
                let before = pending.clone();
                let Some(transfer) = &self.transfer else {
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    return Ok(report);
                };
                req_lock = self.ensure_still_held(&handoff, req_lock)?;
                if pending.domain.is_none() {
                    match self.queue.claim_legacy_put(&pending.request_id) {
                        Ok(Some(claimed)) => pending = claimed,
                        Ok(None) => {
                            req_lock.remove();
                            report.held = true;
                            return Ok(report);
                        }
                        Err(error) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            return Err(error);
                        }
                    }
                }
                let target = pending.op.upload_target();
                let content_id = pending.content_id.clone();
                let size = pending.size;
                let media = keeper_files_api::names::media_type(place(&pending.op).1);
                let (result, probe_changed) = match pending.body.as_mut() {
                    Some(PendingBody::Placement { plan, .. }) => {
                        let was_unconfirmed = plan.presence_unconfirmed;
                        let res =
                            transfer.confirm_put(plan, &content_id, size, Some(media), target);
                        (res, was_unconfirmed != plan.presence_unconfirmed)
                    }
                    _ => return Ok(report),
                };
                match result {
                    Ok(()) => {
                        pending.body = None;
                        match self.queue.settle(&before, Some(&pending)) {
                            Ok(true) => {}
                            Ok(false) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                report.held = true;
                                return Ok(report);
                            }
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                    }
                    Err(error) => {
                        let settle_err = if probe_changed {
                            self.queue.settle(&before, Some(&pending)).err()
                        } else {
                            None
                        };
                        let req_lock = self.ensure_still_held(&handoff, req_lock)?;
                        if let Some(settle_err) = settle_err {
                            return Err(settle_err);
                        }
                        return match StoreSays::of(error) {
                            StoreSays::Nothing => Ok(report),
                            StoreSays::Later(error) => {
                                tracing::debug!(%error, "files: the store puts an upload off; it waits");
                                report.held = true;
                                Ok(report)
                            }
                            StoreSays::Refused(why) if pending.conflict_of.is_some() => {
                                self.keep_refused(pending, report, why.to_string(), false, req_lock)
                            }
                            StoreSays::Refused(error) | StoreSays::Uncertain(error) => {
                                Err(error.into())
                            }
                        };
                    }
                }
            }
            // The upload took its time.
            req_lock = self.ensure_still_held(&handoff, req_lock)?;
            if pending.domain.is_none() {
                match self.queue.claim_legacy_put(&pending.request_id) {
                    Ok(Some(claimed)) => pending = claimed,
                    Ok(None) => {
                        req_lock.remove();
                        report.held = true;
                        return Ok(report);
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
            }
            match self.takes_its_turn(&mut pending) {
                Ok(true) => {}
                Ok(false) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    report.held = true;
                    return Ok(report);
                }
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            }
            match self.awaits_file_list(&pending.drive) {
                Ok(true) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(self.no_file_list(&pending.drive));
                }
                Ok(false) => {}
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            }
            let sent = match self.send(&pending) {
                Ok(Sent::Answer(receipt)) => Sent::Answer(self.as_it_is(&pending, receipt)),
                Ok(sent) => sent,
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            };
            match sent {
                Sent::Looking => {
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    report.held = true;
                    return Ok(report);
                }
                Sent::Unreached => {
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    return Ok(report);
                }
                Sent::Unseen => {
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    self.note_trouble(&pending, &FilesError::Unanswered(String::new()));
                    report.outcome = PutOutcome::Sent;
                    return Ok(report);
                }
                Sent::Undecided(answer) => {
                    return self.undecided(pending, report, answer, req_lock);
                }
                Sent::Answer(receipt) => match receipt.outcome {
                    Outcome::Accepted => {
                        // What was made over it goes on from here, before it is let go of.
                        match self.followers_go_on(&pending) {
                            Ok(true) => {}
                            Ok(false) => {
                                let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                                report.outcome = PutOutcome::Sent;
                                return Ok(report);
                            }
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        // Another device may have made a marked node of it
                        // since it was asked. Until that is seen to, the put
                        // stays, and is sent no more.
                        if !matches!(self.unmark_for(&pending), Ok(Unmarked::Done)) {
                            let before = pending.clone();
                            pending.landed = true;
                            match self.queue.settle(&before, Some(&pending)) {
                                Ok(_) => {
                                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                                    report.outcome = PutOutcome::Sent;
                                    return Ok(report);
                                }
                                Err(error) => {
                                    self.cleanup_if_departed(&handoff, req_lock);
                                    return Err(error);
                                }
                            }
                        }
                        if let Some(of) = pending
                            .conflict_of
                            .as_deref()
                            .filter(|_| !pending.recreates)
                        {
                            if let Err(error) = self.record_conflict_copy_guard(of, &pending) {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        match self.queue.settle(&pending, None) {
                            Ok(true) => req_lock.remove(),
                            Ok(false) => self.cleanup_if_departed(&handoff, req_lock),
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        report.request_id.clone_from(&pending.request_id);
                        report.entry_id = pending.entry_id().to_owned();
                        report.revision = self
                            .entry(pending.entry_id())?
                            .filter(|entry| {
                                entry.content_id.as_deref() == Some(report.content_id.as_str())
                            })
                            .map(|entry| entry.revision);
                        report.outcome = match &pending.conflict_of {
                            Some(of) if pending.recreates => PutOutcome::Recreated {
                                of: of.clone(),
                                entry_id: pending.entry_id().to_owned(),
                            },
                            Some(of) => PutOutcome::ConflictCopy {
                                of: of.clone(),
                                entry_id: pending.entry_id().to_owned(),
                                name: pending.place().1.to_owned(),
                            },
                            None => PutOutcome::Accepted,
                        };
                        if let Some(of) = &pending.conflict_of {
                            self.place_after_conflict(of, &pending)?;
                        }
                        return Ok(report);
                    }
                    // A conflict copy or a re-created file holds bytes the
                    // path no longer offers write-back: it is never settled
                    // away, only named and sent again.
                    Outcome::Rejected if pending.conflict_of.is_some() => {
                        let reason = receipt.reason.unwrap_or_else(|| "rejected".to_owned());
                        return self.keep_refused(pending, report, reason, true, req_lock);
                    }
                    Outcome::Rejected => {
                        match self.queue.settle(&pending, None) {
                            Ok(true) => req_lock.remove(),
                            Ok(false) => self.cleanup_if_departed(&handoff, req_lock),
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        return Err(refusal(receipt.reason.as_deref(), receipt.detail));
                    }
                    Outcome::Conflict if relies != Relies::Nothing => {
                        match self.queue.settle(&pending, None) {
                            Ok(true) => req_lock.remove(),
                            Ok(false) => self.cleanup_if_departed(&handoff, req_lock),
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        return Err(match relies {
                            Relies::On(expected) => self.changed_there(
                                pending.entry_id(),
                                expected,
                                receipt.detail.as_ref(),
                            ),
                            _ => FilesError::Exists(pending.place().1.to_owned()),
                        });
                    }
                    // Somebody edits the file live: the bytes go into what
                    // they edit, and the file they conflict with is no more.
                    Outcome::Conflict if self.merged_live(&pending) => {
                        match self.queue.settle(&pending, None) {
                            Ok(true) => req_lock.remove(),
                            Ok(false) => self.cleanup_if_departed(&handoff, req_lock),
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        }
                        report.outcome = PutOutcome::Accepted;
                        return Ok(report);
                    }
                    Outcome::Conflict => {
                        let precondition = receipt
                            .detail
                            .as_ref()
                            .and_then(|detail| detail.get("precondition"))
                            .and_then(serde_json::Value::as_str);
                        let create_place = if pending.conflict_of.is_none()
                            && precondition.is_none_or(|p| p == "name")
                        {
                            match &pending.op {
                                PendingOp::Create {
                                    parent_id, name, ..
                                } => Some((parent_id.clone(), name.clone())),
                                PendingOp::Replace { .. } => None,
                            }
                        } else {
                            None
                        };
                        if let Some((parent_id, name)) = create_place {
                            match self.awaits_file_list(&pending.drive) {
                                Ok(true) => {
                                    self.cleanup_if_departed(&handoff, req_lock);
                                    return Err(self.no_file_list(&pending.drive));
                                }
                                Ok(false) => {}
                                Err(error) => {
                                    self.cleanup_if_departed(&handoff, req_lock);
                                    return Err(error);
                                }
                            }
                            let fold = keeper_files_api::names::fold(&name);
                            let existing = match self.child_by_fold(&parent_id, &fold) {
                                Ok(existing) => existing,
                                Err(error) => {
                                    self.cleanup_if_departed(&handoff, req_lock);
                                    return Err(error);
                                }
                            };
                            match existing {
                                None => {
                                    let holder_id = receipt
                                        .detail
                                        .as_ref()
                                        .and_then(|detail| detail.get("entity_id"))
                                        .and_then(serde_json::Value::as_str)
                                        .map(str::to_owned);
                                    let non_live_mark = if holder_id.is_none() {
                                        match self.non_live_fold_mark(&parent_id, &fold) {
                                            Ok(mark) => mark,
                                            Err(error) => {
                                                self.cleanup_if_departed(&handoff, req_lock);
                                                return Err(error);
                                            }
                                        }
                                    } else {
                                        None
                                    };
                                    let before = pending.clone();
                                    if before.unseen_holder.is_none() {
                                        tracing::warn!(
                                            drive = %pending.drive,
                                            holder = holder_id.as_deref().unwrap_or("unknown"),
                                            "files: create conflicted with an unseen live entry; waiting instead of making a conflict copy"
                                        );
                                    }
                                    pending.request_id = ulid::Ulid::new().to_string();
                                    pending.again = None;
                                    pending.unseen_holder = Some(UnseenHolder {
                                        holder_id,
                                        since_ms: self.now(),
                                        non_live_mark,
                                    });
                                    self.requeue(&before, &pending, &mut report, req_lock)?;
                                    if !report.held {
                                        self.source.replica.sync_now();
                                        report.outcome = PutOutcome::Queued;
                                        report.held = true;
                                    }
                                    return Ok(report);
                                }
                                Some(existing) if existing.kind == Kind::Dir => {
                                    let mut next = pending.clone();
                                    next.unseen_holder = None;
                                    let report = self.keep_refused_quiet(
                                        &pending,
                                        next,
                                        report,
                                        FOLDER_AT_NAME.to_owned(),
                                        true,
                                        req_lock,
                                    )?;
                                    self.cleanup_aborted_create(&pending)?;
                                    return Ok(report);
                                }
                                Some(existing)
                                    if existing.content_id.as_deref()
                                        == Some(pending.content_id.as_str()) =>
                                {
                                    return self.settle_identical_create(
                                        &pending, &existing, report, req_lock,
                                    );
                                }
                                Some(existing) => {
                                    match self.apply_conflict_plan(
                                        &pending,
                                        Some(&existing.id),
                                        None,
                                        true,
                                        report,
                                        req_lock,
                                    )? {
                                        ConflictStep::Continue(copy, next_report) => {
                                            pending = *copy;
                                            report = next_report;
                                            continue;
                                        }
                                        ConflictStep::Return(done) => return Ok(done),
                                    }
                                }
                            }
                        }
                        match self
                            .apply_conflict_plan(&pending, None, None, true, report, req_lock)?
                        {
                            ConflictStep::Continue(copy, next_report) => {
                                pending = *copy;
                                report = next_report;
                            }
                            ConflictStep::Return(done) => return Ok(done),
                        }
                    }
                    Outcome::Proposed => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(FilesError::Row(format!(
                            "receipt outcome {:?}",
                            receipt.outcome
                        )));
                    }
                },
            }
        }
        Err(FilesError::Storage(format!(
            "{COPY_ATTEMPTS} conflict copies of {} were refused",
            report.entry_id
        )))
    }

    /// A put whose bytes the server took while a mark may have stood over
    /// them: let go of once it is off.
    fn settle_landed(
        &self,
        pending: &Pending,
        mut report: PutReport,
        req_lock: crate::queue::RequestLock,
    ) -> Result<PutReport, FilesError> {
        let handoff = self.queue.handoff(&pending.request_id);
        report.outcome = match self.unmark_for(pending) {
            Ok(Unmarked::Done) => {
                match self.queue.settle(pending, None) {
                    Ok(true) => req_lock.remove(),
                    Ok(false) => self.cleanup_if_departed(&handoff, req_lock),
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
                PutOutcome::Accepted
            }
            Ok(Unmarked::Waiting) | Err(_) => {
                self.cleanup_if_departed(&handoff, req_lock);
                PutOutcome::Sent
            }
        };
        Ok(report)
    }

    /// [`Files::unmark`] for a put of new bytes into a file, unless keeper's
    /// own editor wrote them.
    fn unmark_for(&self, pending: &Pending) -> Result<Unmarked, FilesError> {
        match &pending.op {
            PendingOp::Replace { entry_id, .. } if !pending.written => self.unmark(entry_id),
            _ => Ok(Unmarked::Done),
        }
    }

    /// The put that keeps `pending`'s bytes after a conflict, decided by
    /// `keeper-folder`'s matrix (AD-43) over the kinds the manifest holds
    /// (119.3): this side's is the put itself (a replace modified, a create
    /// added); the server's is the entry it meant to write, live (modified:
    /// its revision moved past the base) or deleted, or the entry that took
    /// the name first (added). Both holding bytes: a new entry beside the
    /// original (where it lives now, if it is still live), named by 116.3's
    /// one conflict-copy rule (`keeper_files_api::names::conflict_copy_name`)
    /// against the folder's live children, `None` from it being this put's
    /// refusal — unless a conflict copy with the same bytes from the same
    /// place already exists (in `files_entries`, in the queue, or in this
    /// device's persisted `meta` guard). Deleted on the server: a change beats
    /// a delete, so a new entry at the original's own name and folder.
    fn plan_conflict_copy(
        &self,
        pending: &Pending,
        original_override: Option<&str>,
    ) -> Result<ConflictPlan, FilesError> {
        let queued = self.queue.load()?;
        self.plan_conflict_copy_among(pending, original_override, &queued)
    }

    /// Check all three defense-in-depth layers for an existing conflict copy of
    /// `content_id` for `(drive, parent_id, base_name)`:
    /// 1. Live children of `parent_id` in `files_entries`,
    /// 2. Queued `Create` puts in `queued`,
    /// 3. Device-local persisted guard in `files.sqlite`'s `meta` table.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn existing_conflict_copy(
        &self,
        drive: &str,
        parent_id: &str,
        base_name: &str,
        content_id: &str,
        queued: &[Pending],
        exclude_request: Option<&str>,
        exclude_entry: Option<&str>,
    ) -> Result<Option<FoundCopy>, FilesError> {
        if self.awaits_file_list(drive)? {
            return Err(self.no_file_list(drive));
        }
        let base_fold = keeper_files_api::names::fold(base_name);
        let short = keeper_files_api::names::with_room_for_a_copy(base_name, &self.source.client);
        let short_fold = keeper_files_api::names::fold(&short);
        let matches_base = |candidate_name: &str| {
            keeper_paths::conflict::originals_of(candidate_name)
                .iter()
                .any(|orig| {
                    let folded = keeper_files_api::names::fold(orig);
                    folded == base_fold || folded == short_fold
                })
        };
        for child in self.children(parent_id)? {
            if child.kind == Kind::File
                && child.content_id.as_deref() == Some(content_id)
                && exclude_entry != Some(child.id.as_str())
                && matches_base(&child.name)
            {
                return Ok(Some(FoundCopy::Live(Box::new(child))));
            }
        }
        for other in queued {
            if exclude_request == Some(other.request_id.as_str())
                || exclude_entry == Some(other.entry_id())
            {
                continue;
            }
            if other.drive != drive
                || other.content_id != content_id
                || other.refused.as_deref() == Some(ALREADY_COPIED)
            {
                continue;
            }
            if let PendingOp::Create {
                parent_id: at,
                name,
                ..
            } = &other.op
            {
                if at == parent_id && matches_base(name) && !self.is_lost(other)? {
                    return Ok(Some(FoundCopy::Queued));
                }
            }
        }
        let recorded = self
            .local
            .conflict_copy_recorded(drive, parent_id, &base_fold, content_id)?;
        let recorded = match recorded {
            Some(id) => Some(id),
            None if short_fold != base_fold => {
                self.local
                    .conflict_copy_recorded(drive, parent_id, &short_fold, content_id)?
            }
            None => None,
        };
        if let Some(recorded_id) = recorded {
            if exclude_entry != Some(recorded_id.as_str()) {
                match self.entry(&recorded_id)? {
                    Some(entry)
                        if entry.lifecycle == Lifecycle::Live
                            && entry.kind == Kind::File
                            && entry.parent_id == parent_id
                            && entry.content_id.as_deref() == Some(content_id)
                            && matches_base(&entry.name) =>
                    {
                        return Ok(Some(FoundCopy::Live(Box::new(entry))));
                    }
                    Some(_) => {
                        // Replica explicitly observed the recorded copy deleted, edited,
                        // moved, or renamed: it no longer holds these bytes as a conflict
                        // copy of this place.
                    }
                    None => {
                        // Hidden by a replica hole (or not received yet): refuse a second copy.
                        return Ok(Some(FoundCopy::Persisted));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Persist `(drive, parent_id, base_fold, content_id) -> copy_entry_id` in
    /// `files.sqlite`'s `meta` table before settling an accepted conflict copy so
    /// even a replica hole hiding that copy's row cannot trigger a second copy.
    pub(crate) fn record_conflict_copy_guard(
        &self,
        of: &str,
        pending: &Pending,
    ) -> Result<(), FilesError> {
        let (parent_id, copy_name) = pending.place();
        let copy_id = pending.entry_id();
        let known_base = match self.entry(of)? {
            Some(entry) => Some(entry.name),
            None => self
                .local
                .seen(of)?
                .map(|seen| crate::writeback::leaf_of(&seen.path).to_owned()),
        };
        if let Some(base) = known_base {
            let base_fold = keeper_files_api::names::fold(&base);
            self.local.record_conflict_copy(
                &pending.drive,
                parent_id,
                &base_fold,
                &pending.content_id,
                copy_id,
            )?;
        } else {
            for base in keeper_paths::conflict::originals_of(copy_name) {
                let base_fold = keeper_files_api::names::fold(&base);
                self.local.record_conflict_copy(
                    &pending.drive,
                    parent_id,
                    &base_fold,
                    &pending.content_id,
                    copy_id,
                )?;
            }
        }
        Ok(())
    }

    /// [`Files::plan_conflict_copy`], whose name none of `queued` has either.
    pub(crate) fn plan_conflict_copy_among(
        &self,
        pending: &Pending,
        original_override: Option<&str>,
        queued: &[Pending],
    ) -> Result<ConflictPlan, FilesError> {
        if self.awaits_file_list(&pending.drive)? {
            return Err(self.no_file_list(&pending.drive));
        }
        let (planned_parent, planned_name) = pending.place();
        let original_id = original_override
            .map(str::to_owned)
            .or_else(|| pending.conflict_of.clone())
            .unwrap_or_else(|| pending.entry_id().to_owned());
        let original = self.entry(&original_id)?;
        let live = original
            .as_ref()
            .filter(|entry| entry.lifecycle == Lifecycle::Live && !entry.is_root());
        let parent_id = live.map_or_else(
            || planned_parent.to_owned(),
            |entry| entry.parent_id.clone(),
        );
        // A copy of a copy, or a Create conflict targeting a known existing file,
        // is still named after the original.
        let base = match (
            pending.conflict_of.is_some() || original_override.is_some(),
            &original,
        ) {
            (true, Some(entry)) => entry.name.clone(),
            _ => planned_name.to_owned(),
        };
        let (local, remote) = match &pending.op {
            PendingOp::Replace { .. } if live.is_some() => {
                (ChangeKind::Modified, ChangeKind::Modified)
            }
            PendingOp::Replace { .. } => (ChangeKind::Modified, ChangeKind::Deleted),
            PendingOp::Create { .. } => (ChangeKind::Added, ChangeKind::Added),
        };
        let stamp = keeper_paths::conflict_stamp(self.now());
        let device = &self.source.client;
        let (name, recreates) = match resolve(local, remote, Path::new(&base), &stamp, device) {
            Resolution::KeepLocal => (base, true),
            // Both sides hold bytes (the only other answer a put can get,
            // since this side always does): the copy beside the original.
            Resolution::ConflictCopy { .. } | Resolution::TakeRemote | Resolution::Nothing => {
                let exclude_entry = pending.conflict_of.is_some().then(|| pending.entry_id());
                if let Some(found) = self.existing_conflict_copy(
                    &pending.drive,
                    &parent_id,
                    &base,
                    &pending.content_id,
                    queued,
                    Some(&pending.request_id),
                    exclude_entry,
                )? {
                    return Ok(match found {
                        FoundCopy::Live(entry) => ConflictPlan::AlreadyCopied {
                            of: original_id,
                            live: Some(entry),
                            queued: false,
                        },
                        FoundCopy::Queued => ConflictPlan::AlreadyCopied {
                            of: original_id,
                            live: None,
                            queued: true,
                        },
                        FoundCopy::Persisted => ConflictPlan::AlreadyCopied {
                            of: original_id,
                            live: None,
                            queued: false,
                        },
                    });
                }
                let taken: Vec<String> = self
                    .children(&parent_id)?
                    .into_iter()
                    .map(|child| child.name_fold)
                    .chain(queued.iter().filter_map(|other| match &other.op {
                        PendingOp::Create {
                            parent_id: at,
                            name,
                            ..
                        } if *at == parent_id => Some(keeper_files_api::names::fold(name)),
                        _ => None,
                    }))
                    .collect();
                let short = keeper_files_api::names::with_room_for_a_copy(&base, device);
                let name =
                    keeper_files_api::names::conflict_copy_name(&short, &stamp, device, &taken)
                        .ok_or_else(|| {
                            FilesError::Storage(format!("no free conflict name for {base}"))
                        })?;
                (name, false)
            }
        };
        Ok(ConflictPlan::Put(Box::new(Pending {
            request_id: ulid::Ulid::new().to_string(),
            drive: pending.drive.clone(),
            op: PendingOp::Create {
                // A copy that was refused its name is the same copy under another.
                entry_id: match (&pending.conflict_of, &pending.op) {
                    (Some(_), PendingOp::Create { entry_id, .. }) => entry_id.clone(),
                    _ => ulid::Ulid::new().to_string(),
                },
                parent_id,
                name,
            },
            content_id: pending.content_id.clone(),
            size: pending.size,
            mtime_ms: pending.mtime_ms,
            body: None,
            conflict_of: Some(original_id),
            recreates,
            refused: None,
            written: pending.written,
            landed: false,
            domain: None,
            membership: None,
            ambiguous_owner: false,
            again: None,
            typed: pending.typed,
            unseen_holder: None,
        })))
    }

    /// Deterministic snapshot of non-live rows currently at `(parent_id, fold)`,
    /// used when `unseen_holder.holder_id` is `None` so only newly arrived
    /// non-live rows trigger an immediate re-probe.
    fn non_live_fold_mark(
        &self,
        parent_id: &str,
        fold: &str,
    ) -> Result<Option<String>, FilesError> {
        let mark = self
            .children_by_fold_ever(parent_id, fold)?
            .into_iter()
            .filter(|row| row.lifecycle != Lifecycle::Live)
            .map(|row| format!("{}:{}", row.id, row.updated_seq))
            .collect::<Vec<_>>()
            .join(",");
        Ok((!mark.is_empty()).then_some(mark))
    }

    /// Whether an unseen-holder wait without a `holder_id` should re-probe now:
    /// either a new non-live row arrived at `(parent_id, fold)`, or the bounded
    /// backoff window from `unseen.since_ms` has elapsed (a clock put back never
    /// stretches the wait).
    fn unseen_no_id_ready(
        &self,
        parent_id: &str,
        fold: &str,
        unseen: &UnseenHolder,
        now: i64,
    ) -> Result<bool, FilesError> {
        let current_mark = self.non_live_fold_mark(parent_id, fold)?;
        let non_live_changed = current_mark.is_some() && current_mark != unseen.non_live_mark;
        let reprobe_due =
            !(0..UNSEEN_NO_ID_REPROBE_MS).contains(&now.saturating_sub(unseen.since_ms));
        Ok(non_live_changed || reprobe_due)
    }

    /// Resolve a waiting `unseen_holder` or `FOLDER_AT_NAME` / `ALREADY_COPIED`
    /// refusal before sending anything to the server.
    fn resolve_pre_send(
        &self,
        mut pending: Pending,
        mut report: PutReport,
        req_lock: crate::queue::RequestLock,
    ) -> Result<PreSend, FilesError> {
        let is_folder_refused = pending.refused.as_deref() == Some(FOLDER_AT_NAME);
        let is_already_copied = pending.refused.as_deref() == Some(ALREADY_COPIED);
        if pending.unseen_holder.is_none() && !is_folder_refused && !is_already_copied {
            return Ok(PreSend::Proceed(Box::new(pending), report, req_lock));
        }
        let handoff = self.queue.handoff(&pending.request_id);
        match self.awaits_file_list(&pending.drive) {
            Ok(true) => {
                self.cleanup_if_departed(&handoff, req_lock);
                return Err(self.no_file_list(&pending.drive));
            }
            Ok(false) => {}
            Err(error) => {
                self.cleanup_if_departed(&handoff, req_lock);
                return Err(error);
            }
        }
        if let Some(PendingBody::Source(body)) = pending.body.as_ref() {
            match verify_queued_source(body, &pending.content_id) {
                Ok(QueuedSource::Ready) => {}
                Ok(QueuedSource::Changed) => {
                    return self
                        .drop_queued(&pending, report, Dropped::SourceChanged, req_lock)
                        .map(PreSend::Return);
                }
                Ok(QueuedSource::Gone) => {
                    return self
                        .drop_queued(&pending, report, Dropped::SourceGone, req_lock)
                        .map(PreSend::Return);
                }
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            }
        }
        if let Some(unseen) = pending.unseen_holder.clone() {
            let PendingOp::Create {
                parent_id, name, ..
            } = pending.op.clone()
            else {
                let before = pending.clone();
                pending.unseen_holder = None;
                return match self.queue.settle(&before, Some(&pending)) {
                    Ok(true) => Ok(PreSend::Proceed(Box::new(pending), report, req_lock)),
                    Ok(false) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        report.held = true;
                        Ok(PreSend::Return(report))
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        Err(error)
                    }
                };
            };
            let fold = keeper_files_api::names::fold(&name);
            let existing = match self.child_by_fold(&parent_id, &fold) {
                Ok(existing) => existing,
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            };
            return match existing {
                None => match unseen.holder_id.as_deref() {
                    Some(holder_id) => {
                        let holder_resolved = match self.entry(holder_id) {
                            Ok(Some(holder)) => {
                                holder.lifecycle != Lifecycle::Live
                                    || holder.parent_id != parent_id
                                    || holder.name_fold != fold
                            }
                            Ok(None) => false,
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                return Err(error);
                            }
                        };
                        if !holder_resolved {
                            let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                            report.outcome = PutOutcome::Queued;
                            report.held = true;
                            return Ok(PreSend::Return(report));
                        }
                        let before = pending.clone();
                        pending.unseen_holder = None;
                        match self.queue.settle(&before, Some(&pending)) {
                            Ok(true) => Ok(PreSend::Proceed(Box::new(pending), report, req_lock)),
                            Ok(false) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                report.outcome = PutOutcome::Queued;
                                report.held = true;
                                Ok(PreSend::Return(report))
                            }
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                Err(error)
                            }
                        }
                    }
                    None => {
                        let ready =
                            match self.unseen_no_id_ready(&parent_id, &fold, &unseen, self.now()) {
                                Ok(ready) => ready,
                                Err(error) => {
                                    self.cleanup_if_departed(&handoff, req_lock);
                                    return Err(error);
                                }
                            };
                        if !ready {
                            let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                            report.outcome = PutOutcome::Queued;
                            report.held = true;
                            return Ok(PreSend::Return(report));
                        }
                        // Keep `unseen_holder` intact across the bounded re-probe so a
                        // repeated conflict refreshes `since_ms` without re-logging the
                        // warning, and a network drop preserves the unseen-holder state.
                        Ok(PreSend::Proceed(Box::new(pending), report, req_lock))
                    }
                },
                Some(existing) if existing.kind == Kind::Dir => {
                    let mut next = pending.clone();
                    next.unseen_holder = None;
                    let report = self.keep_refused_quiet(
                        &pending,
                        next,
                        report,
                        FOLDER_AT_NAME.to_owned(),
                        false,
                        req_lock,
                    )?;
                    self.cleanup_aborted_create(&pending)?;
                    Ok(PreSend::Return(report))
                }
                Some(existing)
                    if existing.content_id.as_deref() == Some(pending.content_id.as_str()) =>
                {
                    self.settle_identical_create(&pending, &existing, report, req_lock)
                        .map(PreSend::Return)
                }
                Some(existing) => {
                    let carry = pending.body.clone();
                    match self.apply_conflict_plan(
                        &pending,
                        Some(&existing.id),
                        carry,
                        false,
                        report,
                        req_lock,
                    )? {
                        ConflictStep::Continue(copy, next_report) => {
                            Ok(PreSend::Continue(copy, next_report))
                        }
                        ConflictStep::Return(done) => Ok(PreSend::Return(done)),
                    }
                }
            };
        }
        if is_folder_refused {
            let folder_place = match &pending.op {
                PendingOp::Create {
                    parent_id, name, ..
                } => Some((parent_id.clone(), name.clone())),
                PendingOp::Replace { .. } => None,
            };
            if let Some((parent_id, name)) = folder_place {
                let fold = keeper_files_api::names::fold(&name);
                match self.child_by_fold(&parent_id, &fold) {
                    Ok(Some(existing)) if existing.kind == Kind::Dir => {
                        let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                        report.outcome = PutOutcome::Refused {
                            reason: FOLDER_AT_NAME.to_owned(),
                        };
                        report.held = true;
                        return Ok(PreSend::Return(report));
                    }
                    Ok(_) => {
                        let before = pending.clone();
                        pending.refused = None;
                        return match self.queue.settle(&before, Some(&pending)) {
                            Ok(true) => Ok(PreSend::Proceed(Box::new(pending), report, req_lock)),
                            Ok(false) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                report.held = true;
                                Ok(PreSend::Return(report))
                            }
                            Err(error) => {
                                self.cleanup_if_departed(&handoff, req_lock);
                                Err(error)
                            }
                        };
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
            }
        }
        if is_already_copied {
            let (original_id, parent_id, base_name) = match &pending.op {
                PendingOp::Create {
                    parent_id, name, ..
                } if pending.conflict_of.is_none() => {
                    let fold = keeper_files_api::names::fold(name);
                    match self.child_by_fold(parent_id, &fold) {
                        Ok(Some(existing)) if existing.kind == Kind::File => {
                            (existing.id, existing.parent_id, existing.name)
                        }
                        Ok(_) => (
                            pending.entry_id().to_owned(),
                            parent_id.clone(),
                            name.clone(),
                        ),
                        Err(error) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            return Err(error);
                        }
                    }
                }
                _ => {
                    let (planned_parent, planned_name) = pending.place();
                    let original_id = pending
                        .conflict_of
                        .clone()
                        .unwrap_or_else(|| pending.entry_id().to_owned());
                    match self.entry(&original_id) {
                        Ok(Some(orig)) if orig.lifecycle == Lifecycle::Live && !orig.is_root() => {
                            (original_id, orig.parent_id, orig.name)
                        }
                        Ok(_) => (
                            original_id,
                            planned_parent.to_owned(),
                            planned_name.to_owned(),
                        ),
                        Err(error) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            return Err(error);
                        }
                    }
                }
            };
            let queued = match self.queue.load() {
                Ok(queued) => queued,
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            };
            let exclude_entry = pending.conflict_of.is_some().then(|| pending.entry_id());
            let found = match self.existing_conflict_copy(
                &pending.drive,
                &parent_id,
                &base_name,
                &pending.content_id,
                &queued,
                Some(&pending.request_id),
                exclude_entry,
            ) {
                Ok(found) => found,
                Err(error) => {
                    self.cleanup_if_departed(&handoff, req_lock);
                    return Err(error);
                }
            };
            return match found {
                Some(FoundCopy::Live(copy_entry)) => self
                    .settle_existing_live_copy(&pending, original_id, *copy_entry, report, req_lock)
                    .map(PreSend::Return),
                Some(FoundCopy::Queued | FoundCopy::Persisted) => {
                    let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
                    report.outcome = PutOutcome::Refused {
                        reason: ALREADY_COPIED.to_owned(),
                    };
                    report.held = true;
                    Ok(PreSend::Return(report))
                }
                None => {
                    let before = pending.clone();
                    pending.refused = None;
                    match self.queue.settle(&before, Some(&pending)) {
                        Ok(true) => Ok(PreSend::Proceed(Box::new(pending), report, req_lock)),
                        Ok(false) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            report.held = true;
                            Ok(PreSend::Return(report))
                        }
                        Err(error) => {
                            self.cleanup_if_departed(&handoff, req_lock);
                            Err(error)
                        }
                    }
                }
            };
        }
        Ok(PreSend::Proceed(Box::new(pending), report, req_lock))
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_conflict_plan(
        &self,
        pending: &Pending,
        original_override: Option<&str>,
        carry_body: Option<PendingBody>,
        rotate_on_refuse: bool,
        mut report: PutReport,
        req_lock: crate::queue::RequestLock,
    ) -> Result<ConflictStep, FilesError> {
        let handoff = self.queue.handoff(&pending.request_id);
        let plan = match self.plan_conflict_copy(pending, original_override) {
            Ok(plan) => plan,
            Err(error) => {
                self.cleanup_if_departed(&handoff, req_lock);
                return Err(error);
            }
        };
        match plan {
            ConflictPlan::Put(mut copy) => {
                if let Some(body) = carry_body {
                    copy.body = Some(body);
                }
                match self.queue.settle(pending, Some(copy.as_ref())) {
                    Ok(true) => {
                        crate::queue::Queue::release_handoff(&handoff)?;
                        req_lock.remove();
                        self.cleanup_aborted_create(pending)?;
                        Ok(ConflictStep::Continue(copy, report))
                    }
                    Ok(false) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        report.outcome = PutOutcome::Queued;
                        report.held = true;
                        Ok(ConflictStep::Return(report))
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        Err(error)
                    }
                }
            }
            ConflictPlan::AlreadyCopied {
                of,
                live: Some(copy_entry),
                ..
            } => self
                .settle_existing_live_copy(pending, of, *copy_entry, report, req_lock)
                .map(ConflictStep::Return),
            ConflictPlan::AlreadyCopied { queued: true, .. } => {
                match self.queue.settle(pending, None) {
                    Ok(true) => {
                        crate::queue::Queue::release_handoff(&handoff)?;
                        req_lock.remove();
                        self.cleanup_aborted_create(pending)?;
                    }
                    Ok(false) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                    }
                    Err(error) => {
                        self.cleanup_if_departed(&handoff, req_lock);
                        return Err(error);
                    }
                }
                report.outcome = PutOutcome::Queued;
                report.held = true;
                Ok(ConflictStep::Return(report))
            }
            ConflictPlan::AlreadyCopied {
                live: None,
                queued: false,
                ..
            } => {
                let mut next = pending.clone();
                next.unseen_holder = None;
                let report = self.keep_refused_quiet(
                    pending,
                    next,
                    report,
                    ALREADY_COPIED.to_owned(),
                    rotate_on_refuse,
                    req_lock,
                )?;
                Ok(ConflictStep::Return(report))
            }
        }
    }

    fn settle_existing_live_copy(
        &self,
        pending: &Pending,
        of: String,
        copy_entry: Entry,
        mut report: PutReport,
        req_lock: crate::queue::RequestLock,
    ) -> Result<PutReport, FilesError> {
        let handoff = self.queue.handoff(&pending.request_id);
        match self.queue.settle(pending, None) {
            Ok(true) => {
                crate::queue::Queue::release_handoff(&handoff)?;
                req_lock.remove();
            }
            Ok(false) => {
                self.cleanup_if_departed(&handoff, req_lock);
                report.outcome = PutOutcome::Queued;
                report.held = true;
                return Ok(report);
            }
            Err(error) => {
                self.cleanup_if_departed(&handoff, req_lock);
                return Err(error);
            }
        }
        self.cleanup_aborted_create(pending)?;
        let existing_copy = Pending {
            request_id: pending.request_id.clone(),
            drive: pending.drive.clone(),
            op: PendingOp::Create {
                entry_id: copy_entry.id.clone(),
                parent_id: copy_entry.parent_id.clone(),
                name: copy_entry.name.clone(),
            },
            content_id: pending.content_id.clone(),
            size: pending.size,
            mtime_ms: pending.mtime_ms,
            body: None,
            conflict_of: Some(of.clone()),
            recreates: false,
            refused: None,
            written: pending.written,
            landed: false,
            domain: pending.domain.clone(),
            membership: pending.membership,
            ambiguous_owner: false,
            again: None,
            typed: pending.typed,
            unseen_holder: None,
        };
        self.record_conflict_copy_guard(&of, &existing_copy)?;
        self.place_after_conflict(&of, &existing_copy)?;
        report.entry_id.clone_from(&copy_entry.id);
        report.revision = Some(copy_entry.revision);
        report.outcome = PutOutcome::ConflictCopy {
            of,
            entry_id: copy_entry.id,
            name: copy_entry.name,
        };
        Ok(report)
    }

    fn drop_queued(
        &self,
        pending: &Pending,
        mut report: PutReport,
        why: Dropped,
        req_lock: crate::queue::RequestLock,
    ) -> Result<PutReport, FilesError> {
        let handoff = self.queue.handoff(&pending.request_id);
        match self.queue.settle(pending, None) {
            Ok(true) => {
                crate::queue::Queue::release_handoff(&handoff)?;
                req_lock.remove();
                report.outcome = PutOutcome::Dropped(why);
            }
            Ok(false) => {
                self.cleanup_if_departed(&handoff, req_lock);
                report.held = true;
            }
            Err(error) => {
                self.cleanup_if_departed(&handoff, req_lock);
                return Err(error);
            }
        }
        Ok(report)
    }

    fn settle_identical_create(
        &self,
        pending: &Pending,
        existing: &Entry,
        mut report: PutReport,
        req_lock: crate::queue::RequestLock,
    ) -> Result<PutReport, FilesError> {
        let handoff = self.queue.handoff(&pending.request_id);
        match self.queue.settle(pending, None) {
            Ok(true) => {
                crate::queue::Queue::release_handoff(&handoff)?;
                req_lock.remove();
            }
            Ok(false) => {
                self.cleanup_if_departed(&handoff, req_lock);
                report.outcome = PutOutcome::Queued;
                report.held = true;
                return Ok(report);
            }
            Err(error) => {
                self.cleanup_if_departed(&handoff, req_lock);
                return Err(error);
            }
        }
        self.cleanup_aborted_create(pending)?;
        self.adopt_existing_file(existing, pending)?;
        report.request_id.clone_from(&pending.request_id);
        report.entry_id.clone_from(&existing.id);
        report.revision = Some(existing.revision.clone());
        report.outcome = PutOutcome::Accepted;
        Ok(report)
    }

    fn cleanup_aborted_create(&self, pending: &Pending) -> Result<(), FilesError> {
        self.local.delete_pending(&pending.request_id)?;
        if let PendingOp::Create { entry_id, .. } = &pending.op {
            if pending.conflict_of.is_none() && self.entry(entry_id)?.is_none() {
                self.local.forget_seen(entry_id)?;
                self.local.delete_row(entry_id)?;
            }
        }
        Ok(())
    }

    fn adopt_existing_file(&self, existing: &Entry, pending: &Pending) -> Result<(), FilesError> {
        let Ok((drive, rel)) = self.path_of(existing) else {
            return Ok(());
        };
        let Some(folder) = self.local.drive(&drive)?.and_then(|row| row.folder) else {
            return Ok(());
        };
        let Some(generation) = self.generation_of(&drive, &folder)? else {
            return Ok(());
        };
        let Ok(here) = keeper_paths::lexical_join(&folder, &rel) else {
            return Ok(());
        };
        let Some(before) = identity(&here) else {
            return Ok(());
        };
        match crate::cache::digest_file(&here) {
            Ok((hex, _)) if format!("sha256:{hex}") == pending.content_id => {}
            _ => return Ok(()),
        }
        if identity(&here) != Some(before) {
            return Ok(());
        }
        if !self.record_seen(
            &existing.id,
            &drive,
            &rel,
            &pending.content_id,
            &here,
            &generation,
        )? {
            return Ok(());
        }
        let now = self.now();
        let previous = self.local.row(&existing.id)?;
        let _ = self.local.upsert_in(
            &crate::local::Row {
                entry_id: existing.id.clone(),
                drive,
                content_id: pending.content_id.clone(),
                revision: existing.revision.clone(),
                at_ms: now,
                last_used_ms: Some(now),
                synced_at_ms: Some(now),
                local_origin: true,
                pinned: previous.is_some_and(|row| row.pinned),
                release_at_ms: None,
                size_bytes: Some(pending.size),
                fetch_tmp: None,
                fetch_done: None,
            },
            &generation,
        )?;
        if identity(&here) != Some(before) {
            self.local.forget_seen(&existing.id)?;
        }
        Ok(())
    }

    /// Like [`Self::keep_refused`], logging once on entering `reason` instead of
    /// repeating on every pass.
    fn keep_refused_quiet(
        &self,
        before: &Pending,
        mut next: Pending,
        mut report: PutReport,
        reason: String,
        rotate_request: bool,
        req_lock: crate::queue::RequestLock,
    ) -> Result<PutReport, FilesError> {
        if before.refused.as_deref() != Some(reason.as_str()) {
            tracing::warn!(%reason, "files: a put that keeps a person's bytes was refused; it waits");
        }
        if rotate_request {
            next.request_id = ulid::Ulid::new().to_string();
        }
        next.again = None;
        next.refused = Some(reason.clone());
        self.requeue(before, &next, &mut report, req_lock)?;
        if !report.held {
            report.outcome = PutOutcome::Refused { reason };
            report.held = true;
        }
        Ok(report)
    }

    /// A put from the drive's folder: [`Files::put_planned`] of what never passes a
    /// save that waits here and that this folder never had ([`Files::in_the_way`]).
    /// It is refused then, before anything of it is sent, and the file stays on the
    /// disk, where later writes join it. Once that save is over, whatever became of
    /// it, the file is compared with the drive once, as after any other change.
    ///
    /// # Errors
    /// [`FilesError::Changed`] and [`FilesError::Exists`]: something is in the way.
    #[allow(clippy::too_many_arguments)] // One put, each part of it once.
    pub(crate) fn put_from_folder(
        &self,
        file: (&Path, Option<&str>),
        drive: String,
        op: PendingOp,
        conflict_of: Option<String>,
        words: (bool, bool),
        progress: &mut dyn FnMut(Progress),
        still: &dyn Fn() -> bool,
    ) -> Result<PutReport, FilesError> {
        let relies = Relies::Unsaid;
        self.put_planned_inner(
            file,
            drive,
            op,
            conflict_of,
            words,
            progress,
            still,
            relies,
            false,
            false,
        )
    }

    /// Let the drive's folder go on over a save that is [`Files::in_the_way`] of
    /// its file and that the server refused for good: the one end of a waiting save
    /// that is known and is no end. It becomes a conflict copy beside the file, once,
    /// and the revision it was to replace is answered, for the folder's file goes
    /// there now. `None`: nothing is in the way, or nobody knows yet what becomes of
    /// it, and then it is waited for.
    pub(crate) fn set_refused_aside(
        &self,
        place: (&str, &PendingOp),
        (file, content_id): (&Path, &str),
        typed: bool,
    ) -> Result<Option<String>, FilesError> {
        let waiting = self.queue.load()?;
        let content = || Ok(content_id.to_owned());
        let put = self.in_the_way(place, (file, &content), typed, &waiting)?;
        let Some((put, base)) = put.and_then(|put| match &put.op {
            PendingOp::Replace {
                expected_revision, ..
            } if put.is_refused_for_good() => Some((put, expected_revision.clone())),
            _ => None,
        }) else {
            return Ok(None);
        };
        // Whoever has it is asking the server again: what comes of that is waited for.
        let Some(lock) = self.queue.try_lock_request(&put.request_id)? else {
            return Ok(None);
        };
        match self.plan_conflict_copy_among(put, None, &waiting)? {
            ConflictPlan::Put(mut copy) => {
                copy.body.clone_from(&put.body);
                if !self.queue.settle(put, Some(copy.as_ref()))? {
                    return Ok(None);
                }
                crate::queue::Queue::release_handoff(&self.queue.handoff(&put.request_id))?;
                lock.remove();
                self.local.delete_pending(&put.request_id)?;
                let mut row =
                    crate::local::pending_row(&copy.request_id, &copy.op, &copy.content_id);
                row.outcome = Some("queued".to_owned());
                self.local.upsert_pending(&row)?;
                tracing::info!("files: a refused save becomes a copy beside what its folder has");
                Ok(Some(base))
            }
            ConflictPlan::AlreadyCopied { live, queued, .. } if live.is_some() || queued => {
                if !self.queue.settle(put, None)? {
                    return Ok(None);
                }
                crate::queue::Queue::release_handoff(&self.queue.handoff(&put.request_id))?;
                lock.remove();
                self.local.delete_pending(&put.request_id)?;
                Ok(Some(base))
            }
            ConflictPlan::AlreadyCopied { .. } => Ok(None),
        }
    }

    /// A create whose folder was deleted elsewhere (119.3): a change beats a
    /// delete, so the deleted folders between it and the nearest live one
    /// come back under the names the manifest held, in one `files.change`,
    /// before the create goes. A live folder that already holds a name
    /// (another device brought it back, or a change of ours whose receipt
    /// did not arrive) is used as it is; anything else holding it is the
    /// server's to refuse.
    fn revive_parent(&self, pending: &mut Pending) -> Result<Parent, FilesError> {
        let PendingOp::Create { parent_id, .. } = &pending.op else {
            return Ok(Parent::Ready);
        };
        let mut deleted: Vec<keeper_files_api::rows::Entry> = Vec::new();
        let mut current = parent_id.clone();
        let anchor = loop {
            // An entry the manifest does not hold is the server's to judge.
            let Some(folder) = self.entry(&current)? else {
                return Ok(Parent::Ready);
            };
            if folder.lifecycle == Lifecycle::Live {
                break folder.id;
            }
            if folder.is_root() || deleted.len() > keeper_files_api::MAX_DEPTH {
                return Ok(Parent::Ready);
            }
            current.clone_from(&folder.parent_id);
            deleted.push(folder);
        };
        if deleted.is_empty() {
            return Ok(Parent::Ready);
        }
        let mut parent = anchor;
        let mut creates = Vec::new();
        for folder in deleted.iter().rev() {
            let holder = if creates.is_empty() {
                self.child_by_fold(&parent, &folder.name_fold)?
                    .filter(|live| live.kind == Kind::Dir)
            } else {
                None
            };
            if let Some(live) = holder {
                parent = live.id;
            } else {
                let id = ulid::Ulid::new().to_string();
                creates.push(crate::writeback::dir_create(&id, &parent, &folder.name));
                parent = id;
            }
        }
        if !creates.is_empty() {
            // A folder comes back only for bytes that are still there: an
            // edit the person then threw away (with its folder) revives
            // nothing (as the upload below would drop it, but after).
            if let Some(PendingBody::Source(body)) = pending.body.as_ref() {
                match verify_queued_source(body, &pending.content_id)? {
                    QueuedSource::Ready => {}
                    QueuedSource::Changed => return Ok(Parent::Dropped(Dropped::SourceChanged)),
                    QueuedSource::Gone => return Ok(Parent::Dropped(Dropped::SourceGone)),
                }
            }
            match self.send_change(creates)? {
                ChangeSent::Accepted => {}
                ChangeSent::Looking(_) | ChangeSent::Waiting => return Ok(Parent::Waiting),
                ChangeSent::Failed(reason) => return Ok(Parent::Refused(reason)),
            }
        }
        let before = pending.clone();
        if let PendingOp::Create { parent_id, .. } = &mut pending.op {
            *parent_id = parent;
        }
        if !self.queue.settle(&before, Some(pending))? {
            return Ok(Parent::Held);
        }
        Ok(Parent::Ready)
    }

    /// `pending` stays in the queue under `reason`, to be sent again by the
    /// next flush; the card names its path meanwhile. `rotate_request`: set
    /// only when the server returned a final `Rejected` receipt for
    /// `pending.request_id` itself (asked again, it answers the same receipt);
    /// refusals of parent revival, mark removal, or upload grants never
    /// resolved `pending.request_id` and keep both it and its handoff intact.
    fn keep_refused(
        &self,
        mut pending: Pending,
        mut report: PutReport,
        reason: String,
        rotate_request: bool,
        req_lock: crate::queue::RequestLock,
    ) -> Result<PutReport, FilesError> {
        tracing::warn!(%reason, "files: a put that keeps a person's bytes was refused; it waits");
        let before = pending.clone();
        if rotate_request {
            pending.request_id = ulid::Ulid::new().to_string();
        }
        pending.refused = Some(reason.clone());
        self.requeue(&before, &pending, &mut report, req_lock)?;
        if !report.held {
            report.outcome = PutOutcome::Refused { reason };
        }
        Ok(report)
    }

    /// `next` takes the place of `before` in the queue, and with another
    /// request leaves nothing of the old one. Somebody else settled `before`
    /// meanwhile: `report` says it is held.
    fn requeue(
        &self,
        before: &Pending,
        next: &Pending,
        report: &mut PutReport,
        req_lock: crate::queue::RequestLock,
    ) -> Result<(), FilesError> {
        let handoff = self.queue.handoff(&before.request_id);
        let settled = match self.queue.settle(before, Some(next)) {
            Ok(settled) => settled,
            Err(error) => {
                self.cleanup_if_departed(&handoff, req_lock);
                return Err(error);
            }
        };
        if !settled {
            self.cleanup_if_departed(&handoff, req_lock);
            report.outcome = PutOutcome::Queued;
            report.held = true;
        } else if next.request_id != before.request_id {
            crate::queue::Queue::release_handoff(&handoff)?;
            req_lock.remove();
        }
        Ok(())
    }

    /// The server gave `pending` an `answer` that decides nothing about it. Its
    /// bytes stay, and nothing that waits behind it waits for that. Where the
    /// answer is the request's for good the put gets a new one, and is asked
    /// again after a pause. Any other (a refused credential, a server that is
    /// not ready or asks to come back) was given before the request was looked
    /// at: an earlier sending may have been accepted, and only the same request
    /// tells. It is asked again as it is.
    fn undecided(
        &self,
        mut pending: Pending,
        mut report: PutReport,
        answer: ReplicaError,
        req_lock: crate::queue::RequestLock,
    ) -> Result<PutReport, FilesError> {
        let for_good = is_for_good(&answer);
        let error = FilesError::from(answer);
        if !for_good {
            let handoff = self.queue.handoff(&pending.request_id);
            let _req_lock = self.ensure_still_held(&handoff, req_lock)?;
            self.note_trouble(&pending, &error);
            report.held = true;
            return Ok(report);
        }
        let before = pending.clone();
        let code = word_of(&error);
        let earlier = before.again.as_ref();
        let again = Again::after(earlier, code.clone(), self.now());
        if is_news(again.times, earlier.is_some_and(|again| again.code != code)) {
            tracing::warn!(%code, times = again.times, "files: the server refused a put without deciding about it; it waits, and is asked again");
        }
        pending.again = Some(again);
        pending.request_id = ulid::Ulid::new().to_string();
        self.requeue(&before, &pending, &mut report, req_lock)?;
        if !report.held {
            report.outcome = PutOutcome::Refused { reason: code };
        }
        Ok(report)
    }

    /// Whether `pending`, whose bytes are all stored, is sent now. Of the puts
    /// of one file the earlier goes first: what was made over it waits until
    /// it is known what became of it. One refused for good is asked no more
    /// once a later one over the same revision waits: that one takes its place
    /// here, in the step before it goes itself, and never earlier, for until
    /// its bytes are stored it may still be dropped. Where a stop took the
    /// refused one's bytes from their file, the later one was not made over
    /// them: then that one is kept beside the file, as after a conflict.
    fn takes_its_turn(&self, pending: &mut Pending) -> Result<bool, FilesError> {
        let last_copies = self.local.last_copies()?;
        let is_last_copy = |put: &Pending| last_copies.contains(&put.as_copy());
        let is_already_copied = |put: &Pending| put.refused.as_deref() == Some(ALREADY_COPIED);
        let gives_way = |earlier: &Pending, later: &Pending| {
            earlier.conflict_of.is_none()
                && later.conflict_of.is_none()
                && ((earlier.is_refused_for_good()
                    && earlier.body.is_none()
                    && over_the_same(&earlier.op, &later.op))
                    || (is_already_copied(earlier)
                        && (same_place(&earlier.op, &later.op)
                            || matches!(
                                (&earlier.op, &later.op),
                                (
                                    PendingOp::Create {
                                        parent_id: p1,
                                        name: n1,
                                        ..
                                    },
                                    PendingOp::Replace {
                                        parent_id: p2,
                                        name: n2,
                                        ..
                                    }
                                ) if p1 == p2
                                    && keeper_paths::names::name_fold(n1)
                                        == keeper_paths::names::name_fold(n2)
                            ))))
        };
        let Some((over, again)) = self.queue.mutate(|waiting| {
            let Some(at) = waiting.iter().position(|put| put.same_state(pending)) else {
                return Ok((false, None));
            };
            if !is_last_copy(pending)
                && waiting[at + 1..]
                    .iter()
                    .any(|later| gives_way(pending, later))
            {
                return Ok((false, None));
            }
            let mut over = Vec::new();
            // From now on it may have been accepted, whatever is heard of it.
            let mut again = pending.again.clone().map(|again| Again {
                unsent: false,
                ..again
            });
            for earlier in waiting[..at].iter().filter(|put| !put.landed) {
                if gives_way(earlier, pending) {
                    let Ok(Some(lock)) = self.queue.try_lock_request(&earlier.request_id) else {
                        return Ok((false, None));
                    };
                    over.push((earlier.clone(), lock));
                    // A file that is saved again and again is refused no less often for it.
                    again = again.or_else(|| {
                        earlier.again.clone().map(|earlier| Again {
                            at_ms: earlier.since_ms,
                            unsent: false,
                            ..earlier
                        })
                    });
                } else if earlier.entry_id() == pending.entry_id()
                    && !earlier.is_refused_for_good()
                    && !is_already_copied(earlier)
                {
                    return Ok((false, None));
                }
            }
            let changed = again != waiting[at].again || !over.is_empty();
            waiting[at].again.clone_from(&again);
            for (gone, _) in over
                .iter()
                .filter(|(gone, _)| is_last_copy(gone) && !is_already_copied(gone))
            {
                if let ConflictPlan::Put(copy) =
                    self.plan_conflict_copy_among(gone, None, waiting)?
                {
                    waiting.push(*copy);
                }
            }
            waiting.retain(|put| {
                over.iter()
                    .all(|(gone, _)| gone.request_id != put.request_id)
            });
            Ok((changed, Some((over, again))))
        })?
        else {
            return Ok(false);
        };
        pending.again = again;
        for (gone, lock) in over {
            crate::queue::Queue::release_handoff(&self.queue.handoff(&gone.request_id))?;
            lock.remove();
            // What took its place may come from elsewhere, and its own bytes lie in the folder still.
            self.let_go(&gone)?;
            let kept = is_last_copy(&gone) && !is_already_copied(&gone);
            if kept && matches!(gone.op, PendingOp::Create { .. }) {
                // The file at its place is the later one's.
                self.local.forget_seen(gone.entry_id())?;
                self.local.delete_row(gone.entry_id())?;
            }
            tracing::info!(kept, "files: newer bytes take the place of a refused put");
        }
        Ok(true)
    }

    /// `receipt`, unless it is the conflict of a put with a new request whose
    /// very bytes the file has: they are there, however they came.
    fn as_it_is(&self, pending: &Pending, mut receipt: ReceiptRow) -> ReceiptRow {
        let is_there = || {
            self.entry(pending.entry_id())
                .ok()
                .flatten()
                .is_some_and(|entry| {
                    entry.lifecycle == Lifecycle::Live
                        && entry.content_id.as_deref() == Some(pending.content_id.as_str())
                })
        };
        if receipt.outcome == Outcome::Conflict && pending.again.is_some() && is_there() {
            receipt.outcome = Outcome::Accepted;
        }
        receipt
    }

    /// The server took `pending`: what waits here over the same revision was
    /// made over these bytes, and goes on from the revision they made. It is no
    /// conflict of the person with themselves. Another device's change between
    /// is one, and then its base stays. `false` while the row that tells is not
    /// here yet.
    ///
    /// The server takes one put over a revision, so what waits was not taken:
    /// where it may have been sent, its request is spent, and it gets another.
    fn followers_go_on(&self, pending: &Pending) -> Result<bool, FilesError> {
        let PendingOp::Replace {
            entry_id,
            expected_revision: base,
            ..
        } = &pending.op
        else {
            return Ok(true);
        };
        let follows = |put: &Pending| {
            put.request_id != pending.request_id
                && put.conflict_of.is_none()
                && !put.landed
                && over_the_same(&pending.op, &put.op)
        };
        if !self.queue.load()?.iter().any(follows) {
            return Ok(true);
        }
        let Some(entry) = self
            .entry(entry_id)?
            .filter(|entry| entry.revision != *base)
        else {
            return Ok(false);
        };
        if entry.content_id.as_deref() != Some(pending.content_id.as_str()) {
            return Ok(true);
        }
        self.queue.mutate(|waiting| {
            for put in waiting.iter_mut().filter(|put| follows(put)) {
                if let PendingOp::Replace {
                    expected_revision, ..
                } = &mut put.op
                {
                    expected_revision.clone_from(&entry.revision);
                }
                if put.body.is_none() {
                    put.request_id = ulid::Ulid::new().to_string();
                }
            }
            Ok((true, ()))
        })?;
        Ok(true)
    }

    /// The drive and drive-relative path of each waiting put, and in which words
    /// the person hears of it: a refused copy, any that keeps failing or
    /// whose end nobody tells, what they saved while it is on its way as a
    /// copy, and any other with what it waits for. Where it writes, through its
    /// folder as the manifest last held it, live or not.
    pub(crate) fn told_places(&self) -> Result<Vec<Told>, FilesError> {
        let mut places = Vec::new();
        let now = self.now();
        let is_linked = || self.source.replica.state().link == LinkState::Connected;
        let looked_at = self.local.unwalked()?;
        for pending in self.queue.load()? {
            if self.awaits_file_list(&pending.drive)? {
                continue;
            }
            let refused = pending.refused.is_some()
                || pending.again.as_ref().is_some_and(|again| again.lasts(now));
            let (noted, lasts) = match self.trouble().get(&pending.request_id) {
                Some(noted) => (
                    Some(noted.word.clone()),
                    crate::queue::lasts(noted.times, noted.since_ms, now),
                ),
                None => (None, false),
            };
            let awaits_the_mark = noted.as_deref() == Some(MARK_UNSEEN);
            // It failed, and may get through at the next asking: not the network, and no news yet.
            let is_passing = noted.is_some() && !awaits_the_mark && !lasts;
            let noted = noted.filter(|_| lasts && !awaits_the_mark);
            let is_kept_beside = pending.conflict_of.is_some() && pending.is_typed();
            let (problem, sentence) = match noted {
                Some(word) if !refused && word == UNANSWERED => {
                    (WriteBackProblem::Failed, UNHEARD_SENTENCE)
                }
                None if !refused && is_kept_beside => {
                    (WriteBackProblem::WaitingForNetwork, KEPT_BESIDE_SENTENCE)
                }
                // Its bytes are with the server, or it is asked again before anybody need know.
                None if !refused && (pending.landed || pending.again.is_some() || is_passing) => {
                    continue
                }
                // Its drive is looked at after a stop, and the card says so itself.
                None if !refused && looked_at.contains(&pending.drive) => continue,
                None if !refused && pending.unseen_holder.is_some() => (
                    WriteBackProblem::WaitingForNetwork,
                    NAME_TAKEN_UNSEEN_SENTENCE,
                ),
                None if !refused && awaits_the_mark && is_linked() => (
                    WriteBackProblem::WaitingForNetwork,
                    AWAITS_THE_MARK_SENTENCE,
                ),
                None if !refused => (WriteBackProblem::WaitingForNetwork, WAITING_SENTENCE),
                None if pending.refused.as_deref() == Some(NOBODY) => {
                    (WriteBackProblem::Failed, NOBODY_AND_KEPT)
                }
                _ if pending.refused.as_deref() == Some(FOLDER_AT_NAME) => {
                    (WriteBackProblem::NameRefused, NAME_SENTENCE)
                }
                _ if pending.refused.as_deref() == Some(ALREADY_COPIED) => {
                    (WriteBackProblem::Failed, ALREADY_COPIED_SENTENCE)
                }
                _ => (WriteBackProblem::Failed, FAILED_SENTENCE),
            };
            if let Some(rel) = self.path_of_put(&pending)? {
                places.push((pending.drive.clone(), rel, problem, sentence));
            }
        }
        Ok(places)
    }

    /// Where `pending` writes in its drive, through its folder as the manifest last held it.
    fn path_of_put(&self, pending: &Pending) -> Result<Option<String>, FilesError> {
        let (parent_id, name) = pending.place();
        let Some(parent) = self.entry(parent_id)? else {
            return Ok(None);
        };
        let Ok((_, path)) = self.path_of(&parent) else {
            return Ok(None);
        };
        Ok(Some(if path.is_empty() {
            name.to_owned()
        } else {
            format!("{path}/{name}")
        }))
    }

    /// Each save that waits in the queue and whose bytes the server has not: its drive, its
    /// path there, and by which request it waits.
    pub(crate) fn queued_places(&self) -> Result<Vec<(String, String, String)>, FilesError> {
        let mut places = Vec::new();
        for put in self.queue.load()?.into_iter().filter(|put| !put.landed) {
            if let Some(rel) = self.path_of_put(&put)? {
                places.push((put.drive, rel, put.request_id));
            }
        }
        Ok(places)
    }

    /// This device's folder after the server took `pending` (the person's
    /// bytes) as a new entry after a conflict on `of` (119.3). The bytes are
    /// moved only while the file this device had of `of` still holds them:
    /// a file written again since is the next change, and a put from
    /// outside the folder leaves the folder alone.
    ///
    /// Kept at the path (a change beat a delete): the file is the new entry.
    /// Beside it: the file moves to the copy's name in one no-clobber
    /// rename (or, where the volume has none, is linked or copied there and
    /// leaves the path only while the path is still that file), and the
    /// server's revision takes the path through an ordinary fetch; until it
    /// arrives the path is virtual, and a pin fetches it again.
    ///
    /// The copy is recorded as this device's only while what holds its name
    /// is the file that was read, unchanged: a save that landed between the
    /// read and the move is recorded as nothing, so write-back sends it.
    pub(crate) fn place_after_conflict(
        &self,
        of: &str,
        pending: &Pending,
    ) -> Result<(), FilesError> {
        // Where this device had `of`: its seen row, or, once that is gone
        // (a save landed where the path was left to the server), where the
        // manifest holds it, or — if neither exists in this replica — the
        // parent folder plus the original name derived from the copy name.
        // A file there with the copy's bytes is the copy's.
        let (drive, rel) = match self.local.seen(of)? {
            Some(seen) => (seen.drive, seen.path),
            None => {
                if self.awaits_file_list(&pending.drive)? {
                    return Ok(());
                }
                match self.entry(of)?.map(|entry| self.path_of(&entry)) {
                    Some(Ok(place)) => place,
                    _ => match self.fallback_conflict_origin(pending)? {
                        Some(place) => place,
                        None => return Ok(()),
                    },
                }
            }
        };
        let Some(folder) = self.local.drive(&drive)?.and_then(|row| row.folder) else {
            return Ok(());
        };
        let Some(generation) = self.generation_of(&drive, &folder)? else {
            return Ok(());
        };
        let Ok(here) = keeper_paths::lexical_join(&folder, &rel) else {
            return Ok(());
        };
        // The file before its bytes were read and again after: one written
        // meanwhile is the next change, not this one.
        let Some(before) = identity(&here) else {
            return Ok(());
        };
        match crate::cache::digest_file(&here) {
            Ok((hex, _)) if format!("sha256:{hex}") == pending.content_id => {}
            _ => return Ok(()),
        }
        if identity(&here) != Some(before) {
            return Ok(());
        }
        #[cfg(test)]
        if let Some(hook) = &self.seam.place_read {
            hook(self);
        }
        let copy_id = pending.entry_id();
        // Whether the ledger took the copy (`false`: the folder was chosen
        // again, and nothing of it is recorded against the new one).
        let ledger = |file: &Path, at: &str| -> Result<bool, FilesError> {
            let now = self.now();
            if !self.record_seen(copy_id, &drive, at, &pending.content_id, file, &generation)? {
                return Ok(false);
            }
            self.local.upsert_in(
                &crate::local::Row {
                    entry_id: copy_id.to_owned(),
                    drive: drive.clone(),
                    content_id: pending.content_id.clone(),
                    revision: String::new(),
                    at_ms: now,
                    last_used_ms: Some(now),
                    synced_at_ms: Some(now),
                    local_origin: true,
                    pinned: false,
                    release_at_ms: None,
                    size_bytes: Some(pending.size),
                    fetch_tmp: None,
                    fetch_done: None,
                },
                &generation,
            )
        };
        if pending.recreates {
            if ledger(&here, &rel)? {
                if identity(&here) == Some(before) {
                    self.local.forget_seen(of)?;
                } else {
                    // Saved over while it was recorded: what is there now
                    // is not the bytes the server holds.
                    self.local.forget_seen(copy_id)?;
                }
            }
            return Ok(());
        }
        let copy_rel = if self.awaits_file_list(&drive)? {
            None
        } else {
            match self.entry(copy_id)? {
                Some(copy) => self
                    .path_of(&copy)
                    .ok()
                    .filter(|(on, _)| *on == drive)
                    .map(|(_, path)| path),
                None => None,
            }
        }
        .unwrap_or_else(|| {
            let name = pending.place().1;
            match rel.rsplit_once('/') {
                Some((parent, _)) => format!("{parent}/{name}"),
                None => name.to_owned(),
            }
        });
        let Ok(copy_abs) = keeper_paths::lexical_join(&folder, &copy_rel) else {
            return Ok(());
        };
        if self.local.folder_generation(&drive)?.as_deref() != Some(generation.as_str()) {
            return Ok(());
        }
        let moved = match rename_no_clobber(&here, &copy_abs) {
            Ok(()) => Moved::Renamed,
            Err(error) if crate::folder::no_clobber_unsupported(&error) => {
                match link_or_copy(&here, &copy_abs) {
                    Ok(true) => Moved::Linked,
                    Ok(false) => Moved::Copied,
                    Err(error) => {
                        tracing::warn!(%error, "files: a conflict copy was not written beside its file");
                        return Ok(());
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, "files: a conflict copy was not written beside its file");
                return Ok(());
            }
        };
        #[cfg(test)]
        if let Some(hook) = &self.seam.place_moved {
            hook(self);
        }
        // A link or a copy leaves the path only while the path is still the
        // file that was read: a save that replaced it since stays.
        let left = match moved {
            Moved::Renamed => true,
            Moved::Linked | Moved::Copied => {
                identity(&here) == Some(before)
                    && match std::fs::remove_file(&here) {
                        Ok(()) => true,
                        Err(error) => {
                            tracing::warn!(%error, "files: a conflicted file kept its place");
                            false
                        }
                    }
            }
        };
        let faithful = match moved {
            Moved::Renamed | Moved::Linked => identity(&copy_abs) == Some(before),
            // A copy is a new file: its bytes are the ones read only while
            // the path stayed unchanged until it was left.
            Moved::Copied => left,
        };
        if faithful {
            ledger(&copy_abs, &copy_rel)?;
        }
        if !left {
            return Ok(());
        }
        // The server's revision takes the path: what was seen there goes
        // (keeper's own absence is never the person's delete), and a file
        // saved there since is never overwritten by the fetch.
        self.local.forget_seen(of)?;
        if !self.awaits_file_list(&drive)? && self.entry(of)?.is_some() {
            let fetched = self
                .resolve(&Target::Entry(of.to_owned()))
                .and_then(|entry| {
                    let listed = self.listed(&entry)?;
                    self.materialize_recovered(&entry, listed, &mut |_| {})
                });
            if let Err(error) = fetched {
                tracing::warn!(%error, "files: the accepted revision did not arrive yet");
            }
        }
        Ok(())
    }

    /// Fallback for [`Self::place_after_conflict`] when neither `local.seen(of)`
    /// nor `entry(of)` exists in this replica: resolve `(drive, rel)` from
    /// `pending`'s parent folder and original base name (`originals_of`), keeping
    /// the first candidate whose regular file on disk still hashes to
    /// `pending.content_id`.
    fn fallback_conflict_origin(
        &self,
        pending: &Pending,
    ) -> Result<Option<(String, String)>, FilesError> {
        let (parent_id, copy_name) = pending.place();
        let Some(parent) = self.entry(parent_id)? else {
            return Ok(None);
        };
        let Ok((drive, parent_path)) = self.path_of(&parent) else {
            return Ok(None);
        };
        let Some(folder) = self.local.drive(&drive)?.and_then(|row| row.folder) else {
            return Ok(None);
        };
        let candidates = if pending.recreates {
            vec![copy_name.to_owned()]
        } else {
            keeper_paths::conflict::originals_of(copy_name)
        };
        for base in candidates {
            let rel = crate::writeback::join(&parent_path, &base);
            let Ok(here) = keeper_paths::lexical_join(&folder, &rel) else {
                continue;
            };
            if identity(&here).is_none() {
                continue;
            }
            if matches!(
                crate::cache::digest_file(&here),
                Ok((hex, _)) if format!("sha256:{hex}") == pending.content_id
            ) {
                return Ok(Some((drive, rel)));
            }
        }
        Ok(None)
    }

    /// Send `pending`'s `files.put` and read its answer.
    fn send(&self, pending: &Pending) -> Result<Sent, FilesError> {
        let mut operation = match &pending.op {
            PendingOp::Create {
                entry_id,
                parent_id,
                name,
            } => json!({
                "op": "create",
                "id": entry_id,
                "kind": "file",
                "parent_id": parent_id,
                "name": name,
                "content_id": pending.content_id,
                "size": pending.size,
            }),
            PendingOp::Replace {
                entry_id,
                expected_revision,
                ..
            } => json!({
                "op": "replace",
                "id": entry_id,
                "expected_revision": expected_revision,
                "content_id": pending.content_id,
                "size": pending.size,
            }),
        };
        if let (Some(mtime), Some(fields)) = (pending.mtime_ms, operation.as_object_mut()) {
            fields.insert("mtime_ms".to_owned(), json!(mtime));
        }
        match self.ask(
            "files.put",
            &pending.request_id,
            json!({"operation": operation}),
        )? {
            Err(answer) => Ok(Sent::Undecided(answer)),
            Ok(Delivered::Looking(_)) => Ok(Sent::Looking),
            Ok(Delivered::NotSent | Delivered::Unreached) => Ok(Sent::Unreached),
            Ok(Delivered::Unseen) => Ok(Sent::Unseen),
            Ok(Delivered::Receipt(row)) => Ok(Sent::Answer(row)),
        }
    }
}

/// Result of verifying a queued `PendingBody::Source` path before staging or reviving its parent.
enum QueuedSource {
    Ready,
    Changed,
    Gone,
}

/// Verify that `body` is still a non-symlink regular file hashing to `content_id`. Which file it is
/// is not asked: what was queued is a text, and a disk that is mounted anew has another number, and
/// one of FAT gives its files others.
fn verify_queued_source(body: &Path, content_id: &str) -> Result<QueuedSource, FilesError> {
    let meta = match std::fs::symlink_metadata(body) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(QueuedSource::Gone);
        }
        Err(error) => return Err(FilesError::storage("put", &error)),
    };
    if meta.file_type().is_symlink() {
        return Ok(QueuedSource::Changed);
    }
    if !meta.is_file() {
        return Err(FilesError::storage(
            "put",
            &std::io::Error::other("queued source is not a regular file"),
        ));
    }
    match crate::cache::digest_file(body) {
        Ok((hex, _)) if format!("sha256:{hex}") == content_id => Ok(QueuedSource::Ready),
        Ok(_) => Ok(QueuedSource::Changed),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(QueuedSource::Gone),
        Err(error) => Err(FilesError::storage("put", &error)),
    }
}

/// How a conflict's file reached the copy's name.
#[derive(Clone, Copy)]
enum Moved {
    Renamed,
    Linked,
    Copied,
}

/// A file's identity across a move: its device, inode, size and mtime,
/// read without following a link; `None` when no regular file is there.
fn identity(path: &Path) -> Option<(u64, u64, u64, i128)> {
    let meta = std::fs::symlink_metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    let sample = keeper_folder::stability::FileSample::from_metadata(&meta);
    #[cfg(unix)]
    let dev = std::os::unix::fs::MetadataExt::dev(&meta);
    #[cfg(not(unix))]
    let dev = 0;
    Some((dev, sample.inode, sample.size, sample.mtime_ns))
}

/// `from` renamed to `to`, refused when anything is at `to`.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
pub(crate) fn rename_no_clobber(from: &Path, to: &Path) -> std::io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?;
    Ok(())
}

/// No rename here can refuse a name that is taken.
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
pub(crate) fn rename_no_clobber(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// `from`'s bytes at `to` as well, never over a file that is there: a hard
/// link (`true`), or a copy where the volume cannot link (exFAT, FAT),
/// which reaches `to` only whole ([`crate::folder::DirHandle::link_or_copy`]).
fn link_or_copy(from: &Path, to: &Path) -> std::io::Result<bool> {
    use crate::folder::DirHandle;
    let (Some(from_dir), Some(name), Some(to_dir), Some(to_name)) =
        (from.parent(), from.file_name(), to.parent(), to.file_name())
    else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    DirHandle::open(from_dir)?.link_or_copy(name, &DirHandle::open(to_dir)?, to_name)
}

pub(crate) fn place(op: &PendingOp) -> (&str, &str) {
    match op {
        PendingOp::Create {
            parent_id, name, ..
        }
        | PendingOp::Replace {
            parent_id, name, ..
        } => (parent_id, name),
    }
}

/// Whether the unsent put `earlier` of the same place gives way to `later`, sent
/// `from` a file and relying on what its caller read: `later` has all of it, or
/// was made from it and it stays on this device all the same (`is_kept`). What only
/// the drive's folder has goes first instead, or that file would stand there for
/// good as an edit nobody sent. One name takes one new file.
fn takes_in(
    later: &Pending,
    from: &Path,
    earlier: &Pending,
    relies: Relies<'_>,
    is_kept: bool,
) -> bool {
    (is_kept && relies == Relies::Bytes(&earlier.content_id))
        || has_all_of(&later.content_id, from, earlier)
        || matches!(later.op, PendingOp::Create { .. })
}

/// Whether nothing of `earlier` is left that a put of `content_id` has not: they
/// are the same bytes, or it comes `from` the very file, saved once more.
fn has_all_of(content_id: &str, from: &Path, earlier: &Pending) -> bool {
    content_id == earlier.content_id
        || matches!(&earlier.body, Some(PendingBody::Source(file)) if is_one_file(from, file))
}

/// Whether `a` and `b` are names of one file: a put waits under the resolved name of its own,
/// and a drive's folder may be named through a link.
pub(crate) fn is_one_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Whether two puts write the same place over the same state of it: new bytes
/// over one revision, or a new file under one name. The server takes at most
/// one of the two.
fn over_the_same(a: &PendingOp, b: &PendingOp) -> bool {
    let base = |op: &PendingOp| match op {
        PendingOp::Replace {
            expected_revision, ..
        } => Some(expected_revision.clone()),
        PendingOp::Create { .. } => None,
    };
    same_place(a, b) && base(a) == base(b)
}

/// Whether two puts write the same place: one entry, or one name (under
/// the fold) in one folder.
pub(crate) fn same_place(a: &PendingOp, b: &PendingOp) -> bool {
    match (a, b) {
        (
            PendingOp::Create {
                parent_id: parent_a,
                name: name_a,
                ..
            },
            PendingOp::Create {
                parent_id: parent_b,
                name: name_b,
                ..
            },
        ) => {
            parent_a == parent_b
                && keeper_paths::names::name_fold(name_a) == keeper_paths::names::name_fold(name_b)
        }
        (PendingOp::Replace { entry_id: a, .. }, PendingOp::Replace { entry_id: b, .. }) => a == b,
        _ => false,
    }
}
