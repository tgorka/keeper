//! A file's versions (graph-modules E09 S1): which it had, the bytes of one,
//! and one of them put back.
//!
//! They are read from `files.history` as it is, all of the file's events from
//! the first on, for the newest are at the end of it. A version is what the
//! contract calls one: a content the file held, from the operation that gave it
//! until another gave other bytes. A move, a deletion and a change of the mode
//! alone make none.
//!
//! Putting one back is an ordinary replace that names a content the server has
//! already, so no byte travels. It is asked for once and never waits in the
//! queue: whoever restores looks at the list, and a restore sent later would
//! come over what they did not see.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use keeper_files_api::rows::{
    ApprovalBasis, Entry, Event, Kind, Op, Operation, OriginClass, Outcome,
};
use keeper_files_api::versions::{FileVersion, VersionChange};
use keeper_ports::transfer::Progress;
use serde_json::{json, Value};

use crate::command::{refusal, Delivered};
use crate::editor::Unmarked;
#[cfg(feature = "module")]
use crate::outside::Side;
use crate::queue::{Pending, PendingOp};
use crate::tree::Listed;
use crate::{Fetched, Files, FilesError, Target};

/// The largest file whose copy in the drive's folder follows a restore before
/// that is answered: 16 MiB, what is read or looked at. A long video is not
/// waited for.
const AT_ONCE_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// One page of a file's versions, the newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionsPage {
    /// The file as it is now.
    pub entry: Listed,
    pub versions: Vec<FileVersion>,
    /// What the next page asks for the versions before; `None` on the last.
    pub next: Option<String>,
    /// The version the file holds now, whatever page this is.
    pub newest: Option<String>,
}

/// What became of a version somebody wanted back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    /// The file holds it again, as its newest version.
    Restored,
    /// The file holds that content now: there was nothing to do.
    Unchanged,
    /// The file has a newer version than the one it was asked over: nothing
    /// was written.
    Changed,
    /// This device has bytes of the file that the server has not: nothing was
    /// written, and they go first.
    Unsent,
}

/// A version as the history tells it, before anybody is named.
struct Stood {
    revision: String,
    event_id: String,
    at_ms: i64,
    /// Whose bytes they are, and what that is where the event says it.
    by: String,
    origin: Option<OriginClass>,
    approved_by: Option<String>,
    change: VersionChange,
    size: Option<u64>,
    content_id: String,
}

/// Everything a file held, the oldest first.
#[derive(Default)]
struct Past {
    versions: Vec<Stood>,
    /// Each revision of the file with the version that stood at it, by its
    /// place in `versions`.
    revisions: Vec<(String, usize)>,
}

impl Past {
    fn add(&mut self, held: &mut HashSet<String>, event: &Event, op: &Op) {
        let gives = matches!(op.operation, Operation::Create | Operation::Replace);
        if let Some(content_id) = op.after_content_id.as_ref().filter(|_| gives) {
            let stands = self.versions.last().map(|version| &version.content_id);
            if stands != Some(content_id) {
                let again = !held.insert(content_id.clone());
                self.versions.push(stood(event, op, content_id, again));
            }
        }
        if let (Some(revision), Some(at)) = (&op.after_revision, self.versions.len().checked_sub(1))
        {
            self.revisions.push((revision.clone(), at));
        }
    }

    /// The version that stood at `revision`.
    fn at(&self, revision: &str) -> Option<&Stood> {
        let found = self.revisions.iter().rfind(|(at, _)| at == revision)?;
        self.versions.get(found.1)
    }

    /// The file's revision now.
    fn present(&self) -> Option<&str> {
        self.revisions.last().map(|(revision, _)| revision.as_str())
    }
}

fn stood(event: &Event, op: &Op, content_id: &str, again: bool) -> Stood {
    let change = match op.operation {
        Operation::Create => VersionChange::Created,
        _ if event.reverses_event_id.is_some() => VersionChange::Reversed,
        _ if again => VersionChange::Restored,
        _ => VersionChange::Changed,
    };
    // What was proposed is its proposer's, though the event is of whoever
    // approved it.
    let (by, origin, approved_by) = match &event.approval_basis {
        ApprovalBasis::Proposal { proposer_actor, .. } => {
            (proposer_actor.clone(), None, Some(event.actor_id.clone()))
        }
        _ => (event.actor_id.clone(), Some(event.origin_class), None),
    };
    Stood {
        revision: op.after_revision.clone().unwrap_or_default(),
        event_id: event.id.clone(),
        at_ms: event.event_time_ms.unwrap_or(event.recorded_at_ms),
        by,
        origin,
        approved_by,
        change,
        size: op
            .after_value
            .as_ref()
            .and_then(|value| value.get("size"))
            .and_then(Value::as_u64),
        content_id: content_id.to_owned(),
    }
}

/// Names each actor once.
struct Names<'f> {
    files: &'f Files,
    known: HashMap<String, (String, Option<OriginClass>)>,
}

impl Names<'_> {
    fn of(&mut self, actor: &str) -> &(String, Option<OriginClass>) {
        self.known
            .entry(actor.to_owned())
            .or_insert_with(|| (self.files.actor_name(actor), self.files.actor_is(actor)))
    }

    fn shown(&mut self, stood: &Stood) -> FileVersion {
        let (by, is) = self.of(&stood.by).clone();
        FileVersion {
            revision: stood.revision.clone(),
            event_id: stood.event_id.clone(),
            at_ms: stood.at_ms,
            by,
            origin: stood.origin.or(is),
            approved_by: stood.approved_by.as_ref().map(|who| self.of(who).0.clone()),
            change: stood.change,
            size: stood.size,
            content_id: stood.content_id.clone(),
        }
    }
}

impl Files {
    fn names(&self) -> Names<'_> {
        Names {
            files: self,
            known: HashMap::new(),
        }
    }

    /// What `actor` is in this domain's directory, where that knows them.
    fn actor_is(&self, actor: &str) -> Option<OriginClass> {
        let found = self
            .source
            .replica
            .query("SELECT kind FROM actors WHERE id = ?1", &[json!(actor)])
            .ok()?;
        match found.first()?.get("kind")?.as_str()? {
            "person" => Some(OriginClass::Human),
            "agent" => Some(OriginClass::Agent),
            "tool" => Some(OriginClass::Tool),
            _ => None,
        }
    }

    /// The live file `target` names.
    fn file_at(&self, target: &Target) -> Result<Entry, FilesError> {
        self.guard_left()?;
        let entry = self.resolve(target)?;
        if entry.kind == Kind::File {
            Ok(entry)
        } else {
            Err(FilesError::NotAFile(entry.id))
        }
    }

    fn past(&self, entry_id: &str) -> Result<Past, FilesError> {
        let mut past = Past::default();
        let mut held = HashSet::new();
        self.each_change(entry_id, &mut |event, op| past.add(&mut held, event, op))?;
        Ok(past)
    }

    /// The versions of the file `target` names, the newest first: at most
    /// `limit` of those before the version `before`, or from the newest on.
    ///
    /// # Errors
    ///
    /// [`FilesError::Offline`] when the server cannot be asked, its refusal when
    /// this caller may not read the history, and [`FilesError::NotFound`] for a
    /// `before` that is none of the file's versions.
    pub fn versions(
        &self,
        target: &Target,
        before: Option<&str>,
        limit: usize,
    ) -> Result<VersionsPage, FilesError> {
        let entry = self.file_at(target)?;
        let past = self.past(&entry.id)?;
        let end = match before {
            None => past.versions.len(),
            Some(before) => past
                .versions
                .iter()
                .position(|version| version.revision == before)
                .ok_or_else(|| no_version(before))?,
        };
        let start = end.saturating_sub(limit.max(1));
        let page = &past.versions[start..end];
        let mut names = self.names();
        Ok(VersionsPage {
            entry: self.listed(&entry)?,
            versions: page.iter().rev().map(|one| names.shown(one)).collect(),
            next: (start > 0).then(|| page[0].revision.clone()),
            newest: past.versions.last().map(|newest| newest.revision.clone()),
        })
    }

    /// The versions that stood at each of `revisions`, in their order.
    ///
    /// # Errors
    ///
    /// As [`Files::versions`], and [`FilesError::NotFound`] for a revision the
    /// file never had.
    pub fn versions_at(
        &self,
        target: &Target,
        revisions: [&str; 2],
    ) -> Result<(Entry, [FileVersion; 2]), FilesError> {
        let entry = self.file_at(target)?;
        let past = self.past(&entry.id)?;
        let mut names = self.names();
        let mut one = |revision: &str| {
            let stood = past.at(revision).ok_or_else(|| no_version(revision))?;
            Ok::<_, FilesError>(names.shown(stood))
        };
        let both = [one(revisions[0])?, one(revisions[1])?];
        Ok((entry, both))
    }

    /// The version that stood at `revision` of the file `target` names, and the
    /// file, also of one that was removed ([`Files::file_ever`]).
    ///
    /// # Errors
    ///
    /// As [`Files::versions_at`].
    #[cfg(feature = "module")]
    pub(crate) fn version_at(&self, target: &Target, revision: &str) -> Result<Side, FilesError> {
        let entry = self.file_ever(target)?;
        let past = self.past(&entry.id)?;
        let stood = past.at(revision).ok_or_else(|| no_version(revision))?;
        let version = self.names().shown(stood);
        Ok((entry, version))
    }

    /// Every version of the file `entry`, the newest first.
    pub(crate) fn versions_of(&self, entry: &Entry) -> Result<Vec<FileVersion>, FilesError> {
        let past = self.past(&entry.id)?;
        let mut names = self.names();
        Ok(past
            .versions
            .iter()
            .rev()
            .map(|one| names.shown(one))
            .collect())
    }

    /// The bytes the file `target` names held at `revision`, in the cache:
    /// [`Files::get`] of that version, under the same rules, and which version
    /// it is. Without a revision, and at the one the file has now, it is
    /// [`Files::get`]: that needs no history, so it is answered offline too, with
    /// no version.
    ///
    /// # Errors
    ///
    /// As [`Files::get`] and [`Files::versions_at`].
    pub fn get_at(
        &self,
        target: &Target,
        revision: Option<&str>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(Fetched, Option<FileVersion>), FilesError> {
        let entry = self.file_ever(target)?;
        let Some(revision) = revision.filter(|asked| *asked != entry.revision) else {
            return self.get(target, progress).map(|fetched| (fetched, None));
        };
        let past = self.past(&entry.id)?;
        let stood = past.at(revision).ok_or_else(|| no_version(revision))?;
        let version = self.names().shown(stood);
        let fetched = self.get_version(&entry, &version, progress)?;
        Ok((fetched, Some(version)))
    }

    /// The bytes of `version` of the file `entry`, in the cache.
    ///
    /// # Errors
    ///
    /// As [`Files::get`].
    pub fn get_version(
        &self,
        entry: &Entry,
        version: &FileVersion,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Fetched, FilesError> {
        let size = version
            .size
            .ok_or_else(|| FilesError::Row(format!("version {} has no size", version.revision)))?;
        self.obtain_body(entry, &version.content_id, size, progress, &|content_id| {
            self.now_theirs(content_id);
        })
    }

    /// Give the file `target` names the content it held at `revision` again, as
    /// a version of its own, if its newest version is still `over`. The mark that
    /// its text is its person's own goes first, as before any bytes that
    /// keeper's editor did not write just now ([`crate::editor`]).
    ///
    /// # Errors
    ///
    /// As [`Files::versions_at`]; [`FilesError::Marked`] when the mark stays;
    /// [`FilesError::Unanswered`] when it was sent and nobody said what became
    /// of it, so it may have been done; the server's refusal, `content_absent` for a content that was
    /// removed since. Nothing is queued in any of them.
    pub fn restore(
        &self,
        target: &Target,
        revision: &str,
        over: &str,
    ) -> Result<Restored, FilesError> {
        let entry = self.file_at(target)?;
        // The rules of any put: nothing is written into the drive's `temp`.
        let (drive, _) = self.plan(&Target::Entry(entry.id.clone()))?;
        let past = self.past(&entry.id)?;
        let wanted = past.at(revision).ok_or_else(|| no_version(revision))?;
        let (Some(newest), Some(present)) = (past.versions.last(), past.present()) else {
            return Err(no_version(over));
        };
        if newest.revision != over {
            return Ok(Restored::Changed);
        }
        if newest.content_id == wanted.content_id {
            return Ok(Restored::Unchanged);
        }
        if self.has_unsent(&entry, &past)? {
            return Ok(Restored::Unsent);
        }
        let size = wanted
            .size
            .ok_or_else(|| FilesError::Row(format!("version {revision} has no size")))?;
        let done = self.give_again(&entry, drive, present, &wanted.content_id, size)?;
        if done == Restored::Restored && size <= AT_ONCE_MAX_BYTES && self.is_here(&entry)? {
            // What is open from the folder on this device is read again right
            // away. A larger one comes with the next round, as from any device.
            if let Err(error) = self.materialize(&Target::Entry(entry.id), &mut |_| {}) {
                tracing::warn!(%error, "files: a restored file is not in its folder yet");
            }
        }
        Ok(done)
    }

    /// Whether this device holds bytes of `entry` that the server never had: a
    /// put that waits, or a file in the drive's folder that is none of its
    /// versions.
    fn has_unsent(&self, entry: &Entry, past: &Past) -> Result<bool, FilesError> {
        let mut waiting = self.queue.load()?.into_iter();
        if waiting.any(|put| put.entry_id() == entry.id && !put.landed) {
            return Ok(true);
        }
        let Some(file) = self.in_folder(entry)? else {
            return Ok(false);
        };
        Ok(crate::local::content_at(&file)?
            .is_some_and(|content| !past.versions.iter().any(|one| one.content_id == content)))
    }

    /// Where `entry` lies in its drive's folder on this device; `None` for a
    /// drive with no folder here.
    fn in_folder(&self, entry: &Entry) -> Result<Option<PathBuf>, FilesError> {
        let (drive, path) = self.path_of(entry)?;
        Ok(self.local_path(&drive, &path).ok())
    }

    fn is_here(&self, entry: &Entry) -> Result<bool, FilesError> {
        Ok(self.in_folder(entry)?.is_some_and(|file| file.is_file()))
    }

    fn give_again(
        &self,
        entry: &Entry,
        drive: String,
        present: &str,
        content_id: &str,
        size: u64,
    ) -> Result<Restored, FilesError> {
        let _queue_guard = self
            .locks
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.unmark(&entry.id)? != Unmarked::Done {
            return Err(FilesError::Offline(
                "files.put: the note's mark could not be asked about".to_owned(),
            ));
        }
        let request_id = ulid::Ulid::new().to_string();
        let now = self.now();
        let operation = json!({
            "op": "replace",
            "id": entry.id,
            "expected_revision": present,
            "content_id": content_id,
            "size": size,
            "mtime_ms": now,
        });
        let payload = json!({ "operation": operation });
        match self.deliver("files.put", &request_id, payload)? {
            // The server may have heard it and not been heard.
            Delivered::Unreached | Delivered::Unseen => {
                return Err(FilesError::Unanswered(request_id))
            }
            Delivered::Receipt(receipt) => match receipt.outcome {
                Outcome::Accepted => {}
                // Somebody was faster by a moment, or the file went.
                Outcome::Conflict => return Ok(Restored::Changed),
                Outcome::Rejected | Outcome::Proposed => {
                    return Err(refusal(receipt.reason.as_deref(), receipt.detail))
                }
            },
        }
        // Another device may have marked it since it was asked: then the queue
        // keeps this as a put that landed, until the mark is off.
        if !matches!(self.unmark(&entry.id), Ok(Unmarked::Done)) {
            let landed = Pending {
                request_id,
                drive,
                op: PendingOp::Replace {
                    entry_id: entry.id.clone(),
                    expected_revision: present.to_owned(),
                    parent_id: entry.parent_id.clone(),
                    name: entry.name.clone(),
                },
                content_id: content_id.to_owned(),
                size,
                mtime_ms: Some(now),
                body: None,
                conflict_of: None,
                recreates: false,
                refused: None,
                written: false,
                landed: true,
            };
            let waiting = self.queue.load()?;
            self.queue
                .save(waiting.iter().chain(std::iter::once(&landed)))?;
        }
        Ok(Restored::Restored)
    }
}

fn no_version(revision: &str) -> FilesError {
    FilesError::NotFound(format!("version {revision} of this file"))
}
