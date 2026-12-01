//! Put: the bytes go to the store first (the files upload grant, one `PUT`
//! or parts), then `files.put` commits them. A put that cannot reach the
//! server waits in the queue under the request id it was given and is
//! committed by a later [`Files::flush`]. A put the server answers with
//! `conflict` (another device's change came first) keeps the person's
//! bytes as a new entry through an ordinary put (116.3's rule): nothing a
//! person put is lost. Where that entry goes is `keeper-folder`'s matrix
//! over the kinds the manifest holds (119.3): beside the path under
//! `keeper-files-api`'s conflict-copy name when the server's side holds
//! bytes, at the path itself when the server's side deleted it.

use std::path::Path;
use std::time::UNIX_EPOCH;

use keeper_files_api::rows::{Kind, Lifecycle, Outcome};
use keeper_folder::conflict::{resolve, ChangeKind, Resolution};
use keeper_ports::transfer::Progress;
use serde_json::json;

use crate::command::{refusal, unreachable, Delivered, ReceiptRow};
use crate::queue::{Pending, PendingBody, PendingOp};
use crate::{Files, FilesError, Target};

/// How many conflict copies one put may need before it gives up (each is
/// a fresh name; a second conflict on one means another device raced it).
const COPY_ATTEMPTS: u32 = 8;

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
    /// Its source file is gone or no longer holds the bytes it was queued
    /// with: it was taken out of the queue unsent, so it can never hold
    /// the puts behind it.
    Dropped(Dropped),
}

/// Why a queued put was taken out of the queue without a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dropped {
    /// The source file can no longer be found.
    SourceGone,
    /// The source file no longer hashes to the queued content id.
    SourceChanged,
}

impl Dropped {
    /// The word an answer names it by.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::SourceGone => "source_gone",
            Self::SourceChanged => "source_changed",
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
}

pub(crate) fn mtime_ms(file: &Path) -> Option<i64> {
    let modified = std::fs::metadata(file).ok()?.modified().ok()?;
    let since = modified.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

/// How a send ended.
enum Sent {
    Answer(ReceiptRow),
    Unreached,
    Unseen,
}

impl Files {
    /// Put `file` where `target` names: a new file under a drive's folder,
    /// or new bytes for an existing file. Refused before any request when
    /// `keeper-paths` refuses the path or the contract the name. `progress`
    /// hears the upload's bytes.
    pub fn put(
        &self,
        file: &Path,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<PutReport, FilesError> {
        self.guard_left()?;
        let (drive, op) = self.plan(target)?;
        self.put_planned(file, drive, op, None, progress, &|| true)
    }

    /// [`Files::put`] of an operation already planned. `still` is asked after
    /// the bytes went up (or were read to be queued) and before anything
    /// names them: `false` means the file is no longer the one that was read
    /// (tier 4, 119.2), and nothing is queued or sent — the put answers
    /// [`Dropped::SourceChanged`]. A failed upload of a file that moved is the
    /// same answer, not an error.
    pub(crate) fn put_planned(
        &self,
        file: &Path,
        drive: String,
        op: PendingOp,
        conflict_of: Option<String>,
        progress: &mut dyn FnMut(Progress),
        still: &dyn Fn() -> bool,
    ) -> Result<PutReport, FilesError> {
        let mut sent = (0, 0, 0);
        let modified = mtime_ms(file);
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
        };
        let uploaded = match &self.transfer {
            Some(transfer) => match transfer.stage_put(
                file,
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
                let (hex, size) = crate::cache::digest_file(file)
                    .map_err(|error| FilesError::storage("put", &error))?;
                let body = std::path::absolute(file)
                    .map_err(|error| FilesError::storage("put", &error))?;
                (
                    format!("sha256:{hex}"),
                    size,
                    Some(PendingBody::Source(body)),
                )
            }
        };
        if !still() {
            let mut report = changed(&op, content_id, size);
            (report.bytes_sent, report.parts_sent, report.parts_skipped) = sent;
            return Ok(report);
        }
        let pending = Pending {
            request_id: ulid::Ulid::new().to_string(),
            drive,
            op,
            content_id,
            size,
            mtime_ms: modified,
            body,
            conflict_of,
            recreates: false,
        };
        // A put to the same place that never reached the store (its upload
        // cut, or made offline) was never sent: this put replaces it rather
        // than racing it into a conflict copy of the person's own bytes.
        let _queue_guard = self
            .locks
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let mut report = self.commit(pending)?;
        report.bytes_sent += sent.0;
        report.parts_sent += sent.1;
        report.parts_skipped += sent.2;
        self.record_put(Some(file), here, record, &report)?;
        Ok(report)
    }

    /// Commit every waiting put, oldest first; what became of each. Stops
    /// at the first that cannot reach the server (the rest wait behind it,
    /// in order). A queued put whose source disappeared or changed is
    /// dropped and does not stop the flush.
    pub fn flush(&self) -> Result<Vec<PutReport>, FilesError> {
        self.guard_left()?;
        let _queue_guard = self
            .locks
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut reports = Vec::new();
        for pending in self.queue.load()? {
            let report = self.commit(pending)?;
            self.record_accepted(&report)?;
            let unreached = report.outcome == PutOutcome::Queued;
            reports.push(report);
            if unreached {
                break;
            }
        }
        Ok(reports)
    }

    /// The drive and operation a put to `target` plans, from the replica.
    pub(crate) fn plan(&self, target: &Target) -> Result<(String, PendingOp), FilesError> {
        match target {
            Target::Entry(_) => {
                let entry = self.resolve(target)?;
                if entry.kind != Kind::File {
                    return Err(FilesError::NotAFile(entry.id));
                }
                let (drive, _) = self.path_of(&entry)?;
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

    /// Upload what `pending` still owes the store, send its command and
    /// read its receipt; settle the queue by the answer.
    fn commit(&self, mut pending: Pending) -> Result<PutReport, FilesError> {
        let mut report = PutReport {
            request_id: pending.request_id.clone(),
            entry_id: pending.entry_id().to_owned(),
            content_id: pending.content_id.clone(),
            size: pending.size,
            outcome: PutOutcome::Queued,
            bytes_sent: 0,
            parts_sent: 0,
            parts_skipped: 0,
        };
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
            let handoff = self.queue.handoff(&pending.request_id);
            if matches!(pending.body, Some(PendingBody::Source(_))) {
                let Some(transfer) = &self.transfer else {
                    return Ok(report);
                };
                match transfer.recover_put(&handoff, &pending.content_id, pending.size) {
                    Ok(Some(staged)) => {
                        // Historic send counters belong to the handoff, not to this replay call.
                        pending.body = PendingBody::after_stage(staged).2;
                        self.queue.settle(&pending.request_id, Some(&pending))?;
                    }
                    Ok(None) => {}
                    Err(error) if unreachable(&error) => return Ok(report),
                    Err(error) => return Err(error.into()),
                }
            }
            if let Some(PendingBody::Source(body)) = pending.body.as_ref() {
                let Some(transfer) = &self.transfer else {
                    return Ok(report);
                };
                match crate::cache::digest_file(body) {
                    Ok((hex, _)) if format!("sha256:{hex}") == pending.content_id => {}
                    Ok(_) => {
                        self.queue.settle(&pending.request_id, None)?;
                        crate::queue::Queue::release_handoff(&handoff)?;
                        report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                        return Ok(report);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        self.queue.settle(&pending.request_id, None)?;
                        report.outcome = PutOutcome::Dropped(Dropped::SourceGone);
                        crate::queue::Queue::release_handoff(&handoff)?;
                        return Ok(report);
                    }
                    Err(error) => return Err(FilesError::storage("put", &error)),
                }
                match transfer.stage_put(
                    body,
                    Some(keeper_files_api::names::media_type(pending.place().1)),
                    pending.op.upload_target(),
                    Some(&handoff),
                    &mut |_| {},
                ) {
                    Ok(stage) => {
                        if stage.upload.content_id != pending.content_id {
                            self.queue.settle(&pending.request_id, None)?;
                            crate::queue::Queue::release_handoff(&handoff)?;
                            report.outcome = PutOutcome::Dropped(Dropped::SourceChanged);
                            return Ok(report);
                        }
                        report.bytes_sent += stage.upload.bytes_sent;
                        report.parts_sent += stage.upload.parts_sent;
                        report.parts_skipped += stage.upload.parts_skipped;
                        pending.body = PendingBody::after_stage(stage).2;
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
                        self.queue.settle(&pending.request_id, None)?;
                        report.request_id.clone_from(&pending.request_id);
                        report.entry_id = pending.entry_id().to_owned();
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
                    Outcome::Rejected => {
                        self.queue.settle(&pending.request_id, None)?;
                        return Err(refusal(receipt.reason.as_deref(), receipt.detail));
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
            conflict_of: Some(original_id),
            recreates,
        })
    }

    /// This device's folder after the server took `pending` (the person's
    /// bytes) as a new entry after a conflict on `of` (119.3). The bytes are
    /// moved only while the file this device had of `of` still holds them:
    /// a file written again since is the next change, and a put from
    /// outside the folder leaves the folder alone.
    ///
    /// Kept at the path (a change beat a delete): the file is the new entry.
    /// Beside it: the bytes go to the copy's name (linked, or copied where
    /// the volume cannot link, never over a file that is there), and the
    /// server's revision takes the path through an ordinary fetch; until it
    /// arrives the path is virtual, and a pin fetches it again.
    fn place_after_conflict(&self, of: &str, pending: &Pending) -> Result<(), FilesError> {
        let Some(seen) = self.local.seen(of)? else {
            return Ok(());
        };
        let Some(folder) = self.local.drive(&seen.drive)?.and_then(|row| row.folder) else {
            return Ok(());
        };
        let Some(generation) = self.generation_of(&seen.drive, &folder)? else {
            return Ok(());
        };
        let Ok(here) = keeper_paths::lexical_join(&folder, &seen.path) else {
            return Ok(());
        };
        match crate::cache::digest_file(&here) {
            Ok((hex, _)) if format!("sha256:{hex}") == pending.content_id => {}
            _ => return Ok(()),
        }
        let copy_id = pending.entry_id();
        let ledger = |file: &Path, rel: &str| -> Result<(), FilesError> {
            let now = self.now();
            self.record_seen(
                copy_id,
                &seen.drive,
                rel,
                &pending.content_id,
                file,
                &generation,
            )?;
            self.local.upsert_in(
                &crate::local::Row {
                    entry_id: copy_id.to_owned(),
                    drive: seen.drive.clone(),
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
            )?;
            Ok(())
        };
        if pending.recreates {
            ledger(&here, &seen.path)?;
            self.local.forget_seen(of)?;
            return Ok(());
        }
        let copy_rel = match self.entry(copy_id)? {
            Some(copy) => self
                .path_of(&copy)
                .ok()
                .filter(|(drive, _)| *drive == seen.drive)
                .map(|(_, path)| path),
            None => None,
        }
        .unwrap_or_else(|| {
            let name = pending.place().1;
            match seen.path.rsplit_once('/') {
                Some((parent, _)) => format!("{parent}/{name}"),
                None => name.to_owned(),
            }
        });
        let Ok(copy_abs) = keeper_paths::lexical_join(&folder, &copy_rel) else {
            return Ok(());
        };
        if let Err(error) = link_or_copy(&here, &copy_abs) {
            tracing::warn!(%error, "files: a conflict copy was not written beside its file");
            return Ok(());
        }
        ledger(&copy_abs, &copy_rel)?;
        // The server's revision takes the path: the bytes there are the
        // copy's now, so they go, and what was seen there goes with them
        // (keeper's own absence is never the person's delete).
        if let Err(error) = std::fs::remove_file(&here) {
            tracing::warn!(%error, "files: a conflicted file kept its place");
            return Ok(());
        }
        self.local.forget_seen(of)?;
        if let Err(error) = self.materialize(&Target::Entry(of.to_owned()), &mut |_| {}) {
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
            Delivered::Unreached => Ok(Sent::Unreached),
            Delivered::Unseen => Ok(Sent::Unseen),
            Delivered::Receipt(row) => Ok(Sent::Answer(row)),
        }
    }
}

/// `from`'s bytes at `to` as well, never over a file that is there: a hard
/// link, or a copy where the volume cannot link (exFAT, FAT).
fn link_or_copy(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => {
            let mut source = std::fs::File::open(from)?;
            let mut target = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(to)?;
            std::io::copy(&mut source, &mut target)?;
            target.sync_all()
        }
    }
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
