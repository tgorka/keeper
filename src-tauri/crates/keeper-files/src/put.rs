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
//! Before bytes that keeper's own editor did not write go into a file, the
//! mark that its text is the person's own is taken off it, and nothing of them
//! is sent until that is accepted ([`crate::editor`]). It is asked again on
//! every attempt, so a put cut short keeps the order; and once more when the
//! bytes are there, for a node another device made meanwhile.

use std::path::Path;
use std::time::UNIX_EPOCH;

use keeper_files_api::drive_file::is_an_inbox;
use keeper_files_api::rows::{Kind, Lifecycle, Outcome};
use keeper_folder::conflict::{resolve, ChangeKind, Resolution};
use keeper_ports::transfer::Progress;
use serde_json::json;

use crate::command::{refusal, unreachable, Delivered, ReceiptRow};
use crate::editor::Unmarked;
use crate::queue::{Pending, PendingBody, PendingOp, SourceIdentity};
use crate::writeback::{in_temp, ChangeSent, TEMP_SENTENCE};
use crate::{Files, FilesError, Target};

/// How many conflict copies one put may need before it gives up (each is
/// a fresh name; a second conflict on one means another device raced it).
const COPY_ATTEMPTS: u32 = 8;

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
    /// A conflict copy or a re-created file the server refused, or a put into
    /// a note whose mark could not be taken away: it stays in the queue and
    /// goes again with the next flush.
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
    pub entry_id: String,
    pub content_id: String,
    pub size: u64,
    pub outcome: PutOutcome,
    /// Body bytes this call put on the wire, re-sent parts included.
    pub bytes_sent: u64,
    pub parts_sent: u32,
    /// Parts the store already held (a continued upload).
    pub parts_skipped: u32,
    /// It waits for its file's mark to go ([`crate::editor`]), or for its drive's
    /// files to be looked at, not for the server: whatever waits behind it need not.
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
    /// The file is still at this revision, and nothing newer of it waits here.
    On(&'a str),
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
    /// The server refused bringing it back.
    Refused(String),
    /// The bytes it would keep are no longer at their source: nothing to
    /// bring a folder back for.
    Dropped(Dropped),
}

/// How a send ended.
enum Sent {
    Answer(ReceiptRow),
    Unreached,
    Unseen,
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
        self.put_planned_relying(file, drive, op, None, written, progress, &|| true, relies)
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
        match (relies, op) {
            (Relies::Nothing, _) => Ok(()),
            (Relies::On(expected), PendingOp::Replace { entry_id, .. }) => {
                self.still_at(entry_id, expected)
            }
            (Relies::On(_), PendingOp::Create { entry_id, .. }) => Err(FilesError::Changed {
                entry_id: entry_id.clone(),
                revision: None,
                waiting: false,
            }),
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
                let waiting = self.queue.load()?;
                match waiting.iter().find(|earlier| same_place(&earlier.op, op)) {
                    Some(earlier) => Err(FilesError::Exists(earlier.entry_id().to_owned())),
                    None => Ok(()),
                }
            }
        }
    }

    /// [`FilesError::Changed`] unless the live file `entry_id` is at
    /// `expected` here and no put of it waits. Asked with the queue's lock held.
    pub(crate) fn still_at(&self, entry_id: &str, expected: &str) -> Result<(), FilesError> {
        let revision = self.revision_of(entry_id)?;
        let waiting = self
            .queue
            .load()?
            .iter()
            .any(|earlier| earlier.entry_id() == entry_id);
        if waiting || revision.as_deref() != Some(expected) {
            return Err(FilesError::Changed {
                entry_id: entry_id.to_owned(),
                revision,
                waiting,
            });
        }
        Ok(())
    }

    fn revision_of(&self, entry_id: &str) -> Result<Option<String>, FilesError> {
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
            file,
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
            file,
            drive,
            op,
            conflict_of,
            written,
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
            file,
            drive,
            op,
            None,
            false,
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
        file: &Path,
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
            written,
            progress,
            still,
            relies,
            false,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)] // One put, each part of it once.
    fn put_planned_inner(
        &self,
        file: &Path,
        drive: String,
        op: PendingOp,
        conflict_of: Option<String>,
        written: bool,
        progress: &mut dyn FnMut(Progress),
        still: &dyn Fn() -> bool,
        relies: Relies<'_>,
        allow_held: bool,
        allow_copy_of: bool,
    ) -> Result<PutReport, FilesError> {
        let copy_of = match (&op, allow_copy_of) {
            (PendingOp::Create { .. }, true) => conflict_of.as_deref(),
            _ => None,
        };
        let changed = |op: &PendingOp, content_id: String, size: u64| PutReport {
            request_id: String::new(),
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
        let uploaded = match self.transfer.as_ref().filter(|_| may_go) {
            Some(transfer) => match transfer.stage_put(
                upload_file,
                Some(keeper_files_api::names::media_type(place(&op).1)),
                op.upload_target(),
                None,
                progress,
            ) {
                Ok(uploaded) => Some(uploaded),
                Err(_) if !still() => return Ok(changed(&op, String::new(), 0)),
                Err(error) if unreachable(&error) => None,
                Err(error) => return Err(error.into()),
            },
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
                (
                    format!("sha256:{hex}"),
                    size,
                    Some(PendingBody::Source(body)),
                )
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
        let source_id = matches!(body, Some(PendingBody::Source(_)))
            .then_some(SourceIdentity {
                dev: checked_dev,
                inode: checked_sample.inode,
            })
            .filter(|id| id.inode != 0);
        let pending = Pending {
            request_id: ulid::Ulid::new().to_string(),
            drive,
            op,
            content_id,
            size,
            mtime_ms: modified,
            body,
            source_id,
            conflict_of,
            recreates: false,
            refused: None,
            written,
            landed: false,
        };
        // A put to the same place that never reached the store (its upload
        // cut, or made offline) was never sent: this put replaces it rather
        // than racing it into a conflict copy of the person's own bytes.
        let _queue_guard = self.lock_queue();
        // Again, in the step that writes it: the bytes took their time.
        self.still_relied(&pending.op, relies)?;
        let mut waiting = self.queue.load()?;
        waiting.retain(|earlier| {
            !matches!(earlier.body, Some(PendingBody::Source(_)))
                || !same_place(&earlier.op, &pending.op)
                // Preserve a started handoff even when offline or its directory is unreadable.
                || !matches!(self.queue.handoff(&earlier.request_id).try_exists(), Ok(false))
        });
        self.queue
            .save(waiting.iter().chain(std::iter::once(&pending)))?;
        let here = self.here_of(&pending.drive, &pending.op);
        let record =
            crate::local::pending_row(&pending.request_id, &pending.op, &pending.content_id);
        let mut report = self.commit(pending, may_go, relies)?;
        report.bytes_sent += sent.0;
        report.parts_sent += sent.1;
        report.parts_skipped += sent.2;
        self.record_put(Some(file), here, record, &report)?;
        Ok(report)
    }

    /// Commit every waiting put, oldest first; what became of each. Stops
    /// at the first that cannot reach the server (the rest wait behind it,
    /// in order). A queued put whose source disappeared or changed, or whose
    /// place is in `temp` now, is dropped, and a refused conflict copy and a
    /// put that waits for its file's mark stay queued; none stops the flush.
    pub fn flush(&self) -> Result<Vec<PutReport>, FilesError> {
        self.guard_left()?;
        let _queue_guard = self.lock_queue();
        self.flush_locked()
    }

    /// Flush used by folder sync (`write_back`, `on_round`, `sync_now`):
    /// reconciles mark-cleanup obligations without letting a persistent
    /// cleanup error suppress walking folders, following moves, syncing pins,
    /// releasing files, or reporting uploaded puts. Runs queued byte uploads
    /// when `run_uploads` is true.
    pub(crate) fn flush_for_sync(&self, run_uploads: bool) -> Result<Vec<PutReport>, FilesError> {
        self.guard_left()?;
        let _queue_guard = self.lock_queue();
        if let Err(error) = self.reconcile_mark_cleanups() {
            tracing::warn!(%error, "files: mark cleanup reconciliation error; continuing folder sync");
        }
        if run_uploads {
            self.flush_uploads_locked()
        } else {
            Ok(Vec::new())
        }
    }

    fn flush_locked(&self) -> Result<Vec<PutReport>, FilesError> {
        // Reconcile mark-cleanup obligations in their own pass independent of
        // FIFO byte uploads so a blocked upload never starves mark cleanup, and
        // a single cleanup error never blocks unrelated uploads.
        let cleanup_err = self.reconcile_mark_cleanups().err();
        match self.flush_uploads_locked() {
            Ok(reports) => match cleanup_err {
                Some(err) => Err(err),
                None => Ok(reports),
            },
            Err(upload_err) => Err(cleanup_err.unwrap_or(upload_err)),
        }
    }

    fn flush_uploads_locked(&self) -> Result<Vec<PutReport>, FilesError> {
        let mut reports = Vec::new();
        for pending in self.queue.load()? {
            let report = self.commit(pending, false, Relies::Nothing)?;
            self.record_accepted(&report)?;
            let unreached = report.outcome == PutOutcome::Queued && !report.held;
            reports.push(report);
            if unreached {
                break;
            }
        }
        Ok(reports)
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
        let has_puts = self.transfer.is_some()
            && self
                .pending()
                .ok()
                .is_some_and(|pending| pending.iter().any(|put| put.refused.is_none()));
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
            let report = self.commit(pending, false, Relies::Nothing)?;
            self.record_accepted(&report)?;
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
                let parent_path = path.rsplit_once('/').map_or("", |(parent, _)| parent);
                let parent = self.resolve_path(drive, parent_path)?;
                if parent.kind != Kind::Dir {
                    return Err(FilesError::NotAFolder(parent.id));
                }
                let (drive, _) = self.path_of(&parent)?;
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
    fn goes_into_temp(&self, pending: &Pending) -> Result<bool, FilesError> {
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
            return Ok(Recovered::Wait);
        };
        let handoff = self.queue.handoff(&pending.request_id);
        match handoff.try_exists() {
            Ok(false) => return Ok(Recovered::Continue),
            Ok(true) => {}
            Err(error) => return Err(FilesError::storage("recover staged handoff", &error)),
        }
        // Before promoting a surviving handoff receipt, check the source path without
        // following symlinks: `NotFound` preserves crash recovery when the source was
        // removed after staging, I/O errors fail closed, and symlinks or mismatched
        // `(dev, inode)` drop as `SourceChanged` instead of promoting.
        if let Some(PendingBody::Source(body)) = pending.body.as_ref() {
            match std::fs::symlink_metadata(body) {
                Ok(meta) => {
                    let bad = meta.file_type().is_symlink()
                        || !meta.is_file()
                        || pending.source_id.is_some_and(|exp| {
                            let now_dev = crate::local::held::dev_of_metadata(body, &meta);
                            let now_ino =
                                keeper_folder::stability::FileSample::from_metadata(&meta).inode;
                            (exp.dev != 0 && now_dev != 0 && now_dev != exp.dev)
                                || (exp.inode != 0 && now_ino != exp.inode)
                        });
                    if bad {
                        self.queue.settle(&pending.request_id, None)?;
                        crate::queue::Queue::release_handoff(&handoff)?;
                        return Ok(Recovered::Changed);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(FilesError::storage("put", &error)),
            }
        }
        match transfer.recover_put(&handoff, &pending.content_id, pending.size) {
            Ok(Some(staged)) => {
                // Historic send counters belong to the handoff, not to this replay call.
                pending.body = PendingBody::after_stage(staged).2;
                pending.source_id = None;
                self.queue.settle(&pending.request_id, Some(pending))?;
                Ok(Recovered::Continue)
            }
            Ok(None) => Ok(Recovered::Continue),
            Err(error) if unreachable(&error) => Ok(Recovered::Wait),
            Err(error) => Err(error.into()),
        }
    }

    /// Upload what `pending` still owes the store, send its command and
    /// read its receipt; settle the queue by the answer. `unmarked`: its
    /// file's mark was seen to be off just now. A conflict with what it `relies`
    /// on is the caller's to hear, who waits for the answer; a put that waited
    /// relies on nothing any more, and its bytes are kept.
    fn commit(
        &self,
        mut pending: Pending,
        unmarked: bool,
        relies: Relies<'_>,
    ) -> Result<PutReport, FilesError> {
        let mut report = PutReport {
            request_id: pending.request_id.clone(),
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
        // Its bytes wait with it. They are what was put, by their hash, whatever became of
        // the file since. Gate landed puts too before touching marks.
        if self.is_looked_at(&pending.drive)? {
            // What waits behind it for another drive need not.
            report.held = true;
            return Ok(report);
        }
        if pending.landed {
            return self.settle_landed(&pending, report);
        }
        let mut unmarked = unmarked;
        for _ in 0..COPY_ATTEMPTS {
            // A replace whose entry was deleted elsewhere before its bytes
            // went up has nothing to upload against (the server refuses the
            // grant's target): the matrix decides it now, from what the
            // manifest holds, and the bytes go up for what it decided.
            if matches!(pending.op, PendingOp::Replace { .. })
                && matches!(pending.body, Some(PendingBody::Source(_)))
                && self
                    .entry(pending.entry_id())?
                    .is_some_and(|entry| entry.lifecycle != Lifecycle::Live)
            {
                let mut copy = self.conflict_copy(&pending)?;
                copy.body = pending.body.take();
                crate::queue::Queue::release_handoff(&self.queue.handoff(&pending.request_id))?;
                self.queue.settle(&pending.request_id, Some(&copy))?;
                pending = copy;
            }
            // Asked before a folder is brought back for it: nothing is made
            // in `temp` for bytes that stay here. Bytes already stored are
            // finished: their source may be gone.
            if matches!(pending.body, Some(PendingBody::Source(_)))
                && self.goes_into_temp(&pending)?
            {
                match self.recover_staged(&mut pending)? {
                    Recovered::Continue => {}
                    Recovered::Wait => return Ok(report),
                    Recovered::Changed => {
                        report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                        return Ok(report);
                    }
                }
                if matches!(pending.body, Some(PendingBody::Source(_))) {
                    self.queue.settle(&pending.request_id, None)?;
                    crate::queue::Queue::release_handoff(&self.queue.handoff(&pending.request_id))?;
                    report.outcome = PutOutcome::Dropped(Dropped::StaysHere);
                    return Ok(report);
                }
            }
            match self.revive_parent(&mut pending)? {
                Parent::Ready => {}
                Parent::Waiting => return Ok(report),
                Parent::Refused(reason) => return self.keep_refused(pending, report, reason),
                Parent::Dropped(why) => {
                    self.queue.settle(&pending.request_id, None)?;
                    crate::queue::Queue::release_handoff(&self.queue.handoff(&pending.request_id))?;
                    report.outcome = PutOutcome::Dropped(why);
                    return Ok(report);
                }
            }
            let handoff = self.queue.handoff(&pending.request_id);
            if matches!(pending.body, Some(PendingBody::Source(_))) {
                match self.recover_staged(&mut pending)? {
                    Recovered::Continue => {}
                    Recovered::Wait => return Ok(report),
                    Recovered::Changed => {
                        report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                        return Ok(report);
                    }
                }
            }
            // Validate queued source files BEFORE taking away write marks so a changed,
            // missing, or unreadable source never clears marks first.
            if let Some(PendingBody::Source(body)) = pending.body.as_ref() {
                match verify_queued_source(body, pending.source_id, &pending.content_id)? {
                    QueuedSource::Ready => {}
                    QueuedSource::Changed => {
                        self.queue.settle(&pending.request_id, None)?;
                        crate::queue::Queue::release_handoff(&handoff)?;
                        report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                        return Ok(report);
                    }
                    QueuedSource::Gone => {
                        self.queue.settle(&pending.request_id, None)?;
                        report.outcome = PutOutcome::Dropped(Dropped::SourceGone);
                        crate::queue::Queue::release_handoff(&handoff)?;
                        return Ok(report);
                    }
                }
            }
            if !std::mem::take(&mut unmarked) {
                match self.unmark_for(&pending) {
                    Ok(Unmarked::Done) => {}
                    Ok(Unmarked::Waiting) => {
                        report.held = true;
                        return Ok(report);
                    }
                    // The file keeps what it has, and the person their bytes.
                    Err(FilesError::Marked(why)) => return self.keep_refused(pending, report, why),
                    Err(error) => return Err(error),
                }
            }
            if let Some(PendingBody::Source(body)) = pending.body.as_ref() {
                let Some(transfer) = &self.transfer else {
                    return Ok(report);
                };
                // Re-verify after unmark_for so a swap during unmark_for never reaches stage_put.
                match verify_queued_source(body, pending.source_id, &pending.content_id)? {
                    QueuedSource::Ready => {}
                    QueuedSource::Changed => {
                        self.queue.settle(&pending.request_id, None)?;
                        crate::queue::Queue::release_handoff(&handoff)?;
                        report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                        return Ok(report);
                    }
                    QueuedSource::Gone => {
                        self.queue.settle(&pending.request_id, None)?;
                        report.outcome = PutOutcome::Dropped(Dropped::SourceGone);
                        crate::queue::Queue::release_handoff(&handoff)?;
                        return Ok(report);
                    }
                }
                match transfer.stage_put(
                    body,
                    Some(keeper_files_api::names::media_type(pending.place().1)),
                    pending.op.upload_target(),
                    Some(&handoff),
                    &mut |_| {},
                ) {
                    Ok(stage) => {
                        let post_meta = std::fs::symlink_metadata(body);
                        let swapped = match &post_meta {
                            Ok(meta) => {
                                meta.file_type().is_symlink()
                                    || !meta.is_file()
                                    || pending.source_id.is_some_and(|exp| {
                                        let now_dev =
                                            crate::local::held::dev_of_metadata(body, meta);
                                        let now_ino =
                                            keeper_folder::stability::FileSample::from_metadata(
                                                meta,
                                            )
                                            .inode;
                                        (exp.dev != 0 && now_dev != 0 && now_dev != exp.dev)
                                            || (exp.inode != 0 && now_ino != exp.inode)
                                    })
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                            Err(_) => false,
                        };
                        if stage.upload.content_id != pending.content_id || swapped {
                            self.queue.settle(&pending.request_id, None)?;
                            crate::queue::Queue::release_handoff(&handoff)?;
                            report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                            return Ok(report);
                        }
                        if let Err(error) = post_meta {
                            // Post-stage source verification failed with an I/O error (e.g.
                            // PermissionDenied): drop the unverified handoff receipt so the next
                            // flush must re-verify the source rather than promoting it blindly.
                            crate::queue::Queue::release_handoff(&handoff)?;
                            return Err(FilesError::storage("put", &error));
                        }
                        report.bytes_sent += stage.upload.bytes_sent;
                        report.parts_sent += stage.upload.parts_sent;
                        report.parts_skipped += stage.upload.parts_skipped;
                        pending.body = PendingBody::after_stage(stage).2;
                        pending.source_id = None;
                        self.queue.settle(&pending.request_id, Some(&pending))?;
                    }
                    Err(error) if unreachable(&error) => return Ok(report),
                    Err(error) => return Err(error.into()),
                }
            }
            // Source is no longer authoritative on disk. A crash before this unlink
            // leaves a harmless receipt; replay of Placement/ready retires it too.
            crate::queue::Queue::release_handoff(&handoff)?;
            if let Some(PendingBody::Placement { plan, .. }) = pending.body.as_mut() {
                let Some(transfer) = &self.transfer else {
                    return Ok(report);
                };
                let was_unconfirmed = plan.presence_unconfirmed;
                let target = pending.op.upload_target();
                let result = transfer.confirm_put(
                    plan,
                    &pending.content_id,
                    pending.size,
                    Some(keeper_files_api::names::media_type(place(&pending.op).1)),
                    target,
                );
                let probe_changed = was_unconfirmed != plan.presence_unconfirmed;
                match result {
                    Ok(()) => {
                        pending.body = None;
                        self.queue.settle(&pending.request_id, Some(&pending))?;
                    }
                    Err(error) => {
                        if probe_changed {
                            self.queue.settle(&pending.request_id, Some(&pending))?;
                        }
                        if unreachable(&error) {
                            return Ok(report);
                        }
                        return Err(error.into());
                    }
                }
            }
            match self.send(&pending)? {
                Sent::Unreached => return Ok(report),
                Sent::Unseen => {
                    report.outcome = PutOutcome::Sent;
                    return Ok(report);
                }
                Sent::Answer(receipt) => match receipt.outcome {
                    Outcome::Accepted => {
                        // Another device may have made a marked node of it
                        // since it was asked. Until that is seen to, the put
                        // stays, and is sent no more.
                        if !matches!(self.unmark_for(&pending), Ok(Unmarked::Done)) {
                            pending.landed = true;
                            self.queue.settle(&pending.request_id, Some(&pending))?;
                            report.outcome = PutOutcome::Sent;
                            return Ok(report);
                        }
                        self.queue.settle(&pending.request_id, None)?;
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
                        return self.keep_refused(pending, report, reason);
                    }
                    Outcome::Rejected => {
                        self.queue.settle(&pending.request_id, None)?;
                        return Err(refusal(receipt.reason.as_deref(), receipt.detail));
                    }
                    Outcome::Conflict if relies != Relies::Nothing => {
                        self.queue.settle(&pending.request_id, None)?;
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
                        self.queue.settle(&pending.request_id, None)?;
                        report.outcome = PutOutcome::Accepted;
                        return Ok(report);
                    }
                    Outcome::Conflict => {
                        let copy = self.conflict_copy(&pending)?;
                        self.queue.settle(&pending.request_id, Some(&copy))?;
                        pending = copy;
                    }
                    Outcome::Proposed => {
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
    ) -> Result<PutReport, FilesError> {
        report.outcome = match self.unmark_for(pending) {
            Ok(Unmarked::Done) => {
                self.queue.settle(&pending.request_id, None)?;
                PutOutcome::Accepted
            }
            Ok(Unmarked::Waiting) | Err(_) => PutOutcome::Sent,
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
    /// refusal. Deleted on the server: a change beats a delete, so a new
    /// entry at the original's own name and folder.
    fn conflict_copy(&self, pending: &Pending) -> Result<Pending, FilesError> {
        let (planned_parent, planned_name) = pending.place();
        let original_id = pending
            .conflict_of
            .clone()
            .unwrap_or_else(|| pending.entry_id().to_owned());
        let original = self.entry(&original_id)?;
        let live = original
            .as_ref()
            .filter(|entry| entry.lifecycle == Lifecycle::Live && !entry.is_root());
        let parent_id = live.map_or_else(
            || planned_parent.to_owned(),
            |entry| entry.parent_id.clone(),
        );
        // A copy of a copy is still named after the original.
        let base = match (&pending.conflict_of, &original) {
            (Some(_), Some(entry)) => entry.name.clone(),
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
                let taken: Vec<String> = self
                    .children(&parent_id)?
                    .into_iter()
                    .map(|child| child.name_fold)
                    .collect();
                let name =
                    keeper_files_api::names::conflict_copy_name(&base, &stamp, device, &taken)
                        .ok_or_else(|| {
                            FilesError::Storage(format!("no free conflict name for {base}"))
                        })?;
                (name, false)
            }
        };
        Ok(Pending {
            request_id: ulid::Ulid::new().to_string(),
            drive: pending.drive.clone(),
            op: PendingOp::Create {
                entry_id: ulid::Ulid::new().to_string(),
                parent_id,
                name,
            },
            content_id: pending.content_id.clone(),
            size: pending.size,
            mtime_ms: pending.mtime_ms,
            body: None,
            source_id: pending.source_id,
            conflict_of: Some(original_id),
            recreates,
            refused: None,
            written: pending.written,
            landed: false,
        })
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
                match verify_queued_source(body, pending.source_id, &pending.content_id)? {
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
        if let PendingOp::Create { parent_id, .. } = &mut pending.op {
            *parent_id = parent;
        }
        self.queue.settle(&pending.request_id, Some(pending))?;
        Ok(Parent::Ready)
    }

    /// `pending` stays in the queue under `reason`, to be sent again by the
    /// next flush; the card names its path meanwhile. A refused request is
    /// final on the server (asked again, it answers the same receipt), so
    /// the retry goes under a request id of its own.
    fn keep_refused(
        &self,
        mut pending: Pending,
        mut report: PutReport,
        reason: String,
    ) -> Result<PutReport, FilesError> {
        tracing::warn!(%reason, "files: a put that keeps a person's bytes was refused; it waits");
        let refused = std::mem::replace(&mut pending.request_id, ulid::Ulid::new().to_string());
        crate::queue::Queue::release_handoff(&self.queue.handoff(&refused))?;
        pending.refused = Some(reason.clone());
        self.queue.settle(&refused, Some(&pending))?;
        report.outcome = PutOutcome::Refused { reason };
        Ok(report)
    }

    /// The drive and drive-relative path of each waiting put the server
    /// refused: where it writes, through its folder as the manifest last
    /// held it, live or not.
    pub(crate) fn refused_places(&self) -> Result<Vec<(String, String)>, FilesError> {
        let mut places = Vec::new();
        for pending in self.queue.load()? {
            if pending.refused.is_none() {
                continue;
            }
            let (parent_id, name) = pending.place();
            let Some(parent) = self.entry(parent_id)? else {
                continue;
            };
            let Ok((_, path)) = self.path_of(&parent) else {
                continue;
            };
            let rel = if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}/{name}")
            };
            places.push((pending.drive.clone(), rel));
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
    fn place_after_conflict(&self, of: &str, pending: &Pending) -> Result<(), FilesError> {
        // Where this device had `of`: its seen row, or, once that is gone
        // (a save landed where the path was left to the server), where the
        // manifest holds it — a file there with the copy's bytes is the copy's.
        let (drive, rel) = match self.local.seen(of)? {
            Some(seen) => (seen.drive, seen.path),
            None => match self.entry(of)?.map(|entry| self.path_of(&entry)) {
                Some(Ok(place)) => place,
                _ => return Ok(()),
            },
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
        let copy_rel = match self.entry(copy_id)? {
            Some(copy) => self
                .path_of(&copy)
                .ok()
                .filter(|(on, _)| *on == drive)
                .map(|(_, path)| path),
            None => None,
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
        let fetched = self
            .resolve(&Target::Entry(of.to_owned()))
            .and_then(|entry| {
                let listed = self.listed(&entry)?;
                self.materialize_recovered(&entry, listed, &mut |_| {})
            });
        if let Err(error) = fetched {
            tracing::warn!(%error, "files: the accepted revision did not arrive yet");
        }
        Ok(())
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
        match self.deliver(
            "files.put",
            &pending.request_id,
            json!({"operation": operation}),
        )? {
            Delivered::Looking(_) | Delivered::NotSent | Delivered::Unreached => {
                Ok(Sent::Unreached)
            }
            Delivered::Unseen => Ok(Sent::Unseen),
            Delivered::Receipt(row) => Ok(Sent::Answer(row)),
        }
    }
}

/// Outcome of checking a staged handoff receipt in [`Files::recover_staged`].
enum Recovered {
    Continue,
    Wait,
    Changed,
}

/// Result of verifying a queued `PendingBody::Source` path before staging or reviving its parent.
enum QueuedSource {
    Ready,
    Changed,
    Gone,
}

/// Verify that `body` is still a non-symlink regular file matching `expected` `(dev, inode)` (when
/// recorded) and hashing to `content_id`.
fn verify_queued_source(
    body: &Path,
    expected: Option<SourceIdentity>,
    content_id: &str,
) -> Result<QueuedSource, FilesError> {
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
    if let Some(exp) = expected {
        let now_dev = crate::local::held::dev_of_metadata(body, &meta);
        let now_ino = keeper_folder::stability::FileSample::from_metadata(&meta).inode;
        if (exp.dev != 0 && now_dev != 0 && now_dev != exp.dev)
            || (exp.inode != 0 && now_ino != exp.inode)
        {
            return Ok(QueuedSource::Changed);
        }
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
fn rename_no_clobber(from: &Path, to: &Path) -> std::io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?;
    Ok(())
}

/// No rename here can refuse a name that is taken.
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn rename_no_clobber(_from: &Path, _to: &Path) -> std::io::Result<()> {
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

/// Whether two puts write the same place: one entry, or one name (under
/// the fold) in one folder.
fn same_place(a: &PendingOp, b: &PendingOp) -> bool {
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
