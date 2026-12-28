//! What this device has of a file and the server has not got yet, for whoever
//! opens the file here meanwhile: the newest bytes that wait in the queue, and
//! not the ones the drive still names. Made from the older ones, the next save
//! would take the place of the one that waits.
//!
//! It is asked in one place below everybody who opens a file as it is now
//! ([`Files::get_at`] without a revision, [`Files::cached_body`] without a
//! content). [`Files::get`] is no such place: it hands out what the drive has,
//! which is what a revision, a citation and an index speak of. Nor is anybody
//! told of it but the person ([`Files::behind`]): these bytes were judged by
//! nobody.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{MutexGuard, PoisonError};

use keeper_files_api::rows::{Entry, Lifecycle};
use keeper_folder::stability::FileSample;
use keeper_ports::transfer::{DownloadReference, Progress};
use serde::Serialize;

use crate::put::is_one_file;
use crate::queue::{Pending, PendingBody, PendingOp};
use crate::{Fetched, Files, FilesError, Target};

/// The bytes of a file that wait on this device to be sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unsent {
    /// Their digest, by which a save made from them names them
    /// ([`crate::Relies::Bytes`]).
    pub content_id: String,
    /// How many there are.
    pub size: u64,
}

/// What waits here of a file.
pub(crate) enum Waits {
    Nothing,
    /// Bytes newer than the drive's, and where they lie. With [`NotShown::Lost`] where still
    /// newer ones were saved over them and are gone.
    Here(Unsent, PathBuf, Option<NotShown>),
    /// There may be newer ones, which cannot be shown.
    NotShown(NotShown),
}

/// Why what was saved last on this device is not what is shown of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotShown {
    /// It waits to be sent, and only the store has its bytes. No save passes it.
    Waits,
    /// Its file is gone or holds others by now: it is never sent.
    Lost,
    /// This device cannot read what waits. Nothing is saved until it can.
    Unknown,
}

impl NotShown {
    /// The word an answer names it by.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Waits => "waits",
            Self::Lost => "lost",
            Self::Unknown => "unknown",
        }
    }
}

impl Waits {
    pub(crate) fn not_shown(&self) -> Option<NotShown> {
        match self {
            Self::NotShown(why) => Some(*why),
            Self::Here(_, _, newer) => *newer,
            Self::Nothing => None,
        }
    }
}

/// How the bytes are looked at before they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    /// Read whole, and their digest compared.
    Whole,
    /// Only whether the file is as it was when it was queued: for a reader
    /// that asks for one range of a film after another. Of a file from before
    /// this start of the system that proves nothing, for a stop may have left
    /// it its size and its time without its bytes: it is read whole once.
    Quick,
}

/// The newest of `waiting` that puts bytes into the file `entry_id`. A conflict
/// copy is a file of its own, and what landed is the server's by now.
///
/// A new file is left out, and has to stay so: it has no entry on the drive for
/// anybody to open it by, and Keeperbook takes a picture that it can read by its
/// entry for one that was sent. Its pictures are always made and never replaced.
pub(crate) fn newest<'a>(waiting: &'a [Pending], entry_id: &str) -> Option<&'a Pending> {
    newest_first(waiting, entry_id).next()
}

/// [`newest`], and after it each it was saved over.
pub(crate) fn newest_first<'a: 'b, 'b>(
    waiting: &'a [Pending],
    entry_id: &'b str,
) -> impl Iterator<Item = &'a Pending> + 'b {
    waiting.iter().rev().filter(move |put| {
        matches!(put.op, PendingOp::Replace { .. })
            && put.entry_id() == entry_id
            && put.conflict_of.is_none()
            && !put.landed
    })
}

impl Files {
    /// What waits here of `entry`: nothing where the drive names it already, and
    /// for whoever is not the person.
    pub(crate) fn unsent(&self, entry: &Entry, look: Look) -> Result<Waits, FilesError> {
        if self.lesser || entry.lifecycle != Lifecycle::Live {
            return Ok(Waits::Nothing);
        }
        let waiting = match self.queue.load() {
            Ok(waiting) => waiting,
            Err(error) => {
                // What the drive has can be read all the same.
                tracing::warn!(%error, "files: what waits to be sent could not be read");
                return Ok(Waits::NotShown(NotShown::Unknown));
            }
        };
        let is_newer = |put: &&Pending| entry.content_id.as_ref() != Some(&put.content_id);
        let Some(last) = newest(&waiting, &entry.id).filter(is_newer) else {
            return Ok(Waits::Nothing);
        };
        let left = self.newest_left(&waiting, &entry.id)?;
        let is_last = left.is_some_and(|put| put.request_id == last.request_id);
        let newer = (!is_last).then_some(NotShown::Lost);
        let Some(put) = left.filter(is_newer) else {
            return Ok(newer.map_or(Waits::Nothing, Waits::NotShown));
        };
        let unsent = Unsent {
            content_id: put.content_id.clone(),
            size: put.size,
        };
        Ok(match self.bytes_of_put(put, look)? {
            Some(file) => Waits::Here(unsent, file, newer),
            None if self.is_lost(put)? => Waits::NotShown(NotShown::Lost),
            None => Waits::NotShown(NotShown::Waits),
        })
    }

    /// The newest of `waiting` that puts bytes into the file `entry_id` and has them still:
    /// where the last is lost, the one it was saved over is the newest there is.
    pub(crate) fn newest_left<'a>(
        &self,
        waiting: &'a [Pending],
        entry_id: &str,
    ) -> Result<Option<&'a Pending>, FilesError> {
        for put in newest_first(waiting, entry_id) {
            if !self.is_lost(put)? {
                return Ok(Some(put));
            }
        }
        Ok(None)
    }

    /// Whether nothing is left of what `put` was to send: its file is gone or
    /// holds others by now, and the next flush lets go of it.
    pub(crate) fn is_lost(&self, put: &Pending) -> Result<bool, FilesError> {
        Ok(matches!(put.body, Some(PendingBody::Source(_)))
            && self.bytes_of_put(put, Look::Quick)?.is_none())
    }

    /// Where the bytes of `put` lie on this device: in the file they are to be
    /// sent from, or once the store has them in the cache or the drive's folder.
    fn bytes_of_put(&self, put: &Pending, look: Look) -> Result<Option<PathBuf>, FilesError> {
        let cached = self.cache.path(&put.content_id)?;
        if let Some(PendingBody::Source(file)) = &put.body {
            let named = is_one_file(file, &cached);
            return Ok(self
                .has_bytes_of(file, put, look, named)?
                .then(|| file.clone()));
        }
        if self.has_bytes_of(&cached, put, look, true)? {
            return Ok(Some(cached));
        }
        let here = self.here_of(&put.drive, &put.op).map(|(_, file)| file);
        match here {
            Some(file) if self.has_bytes_of(&file, put, look, false)? => Ok(Some(file)),
            _ => Ok(None),
        }
    }

    /// Whether `file` holds the bytes of `put`. One that is `named` by them is
    /// written once and whole, and only its use changes its time.
    fn has_bytes_of(
        &self,
        file: &Path,
        put: &Pending,
        look: Look,
        named: bool,
    ) -> Result<bool, FilesError> {
        let Ok(Some(sample)) = FileSample::of(file) else {
            return Ok(false);
        };
        if sample.size != put.size {
            return Ok(false);
        }
        let as_queued =
            || named || (put.mtime_ms.is_some() && crate::put::mtime_ms(file) == put.mtime_ms);
        if look == Look::Quick && as_queued() {
            let key = (file.to_owned(), put.content_id.clone());
            let was = self.proven().get(&key).copied();
            let is_proven = match was {
                Some(was) if named => was.inode == sample.inode,
                Some(was) => was == sample,
                None => !named && self.local.start()?.is_before(&sample),
            };
            if is_proven {
                return Ok(true);
            }
        }
        let holds = crate::cache::digest_file(file)
            .is_ok_and(|(hex, _)| format!("sha256:{hex}") == put.content_id);
        if holds {
            self.note_read(file, &put.content_id, sample);
        }
        Ok(holds)
    }

    /// `file` was read whole and has `content_id`; it was as `before` when that began. Where it
    /// is so still, its size and its time are enough from now on.
    pub(crate) fn note_read(&self, file: &Path, content_id: &str, before: FileSample) {
        if FileSample::of(file).ok().flatten() == Some(before) {
            let key = (file.to_owned(), content_id.to_owned());
            self.proven().insert(key, before);
        }
    }

    pub(crate) fn proven(&self) -> MutexGuard<'_, HashMap<(PathBuf, String), FileSample>> {
        (self.locks.proven.lock()).unwrap_or_else(PoisonError::into_inner)
    }

    /// The file `target` names as this device has it: what waits of it, else
    /// [`Files::get`], which says where something newer waits that cannot be
    /// shown. Whether the caller may read the file the server is asked as ever,
    /// by the content it has.
    pub(crate) fn get_newest(
        &self,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Fetched, FilesError> {
        self.guard_left()?;
        // What cannot be opened is refused by `get`.
        let Ok(entry) = self.file_at(target) else {
            return self.get(target, progress);
        };
        let (unsent, file, not_shown) = match self.unsent(&entry, Look::Whole)? {
            Waits::Here(unsent, file, newer) => (unsent, file, newer),
            other => {
                let mut fetched = self.get(target, progress)?;
                fetched.not_shown = other.not_shown();
                return Ok(fetched);
            }
        };
        let listed = self.listed(&entry)?;
        self.lets_read(&entry, &listed.path)?;
        self.local.note_use(&entry.id, self.now())?;
        Ok(Fetched {
            entry: listed,
            file,
            fetched: false,
            bytes_fetched: 0,
            grants: 0,
            unsent: Some(unsent),
            not_shown,
        })
    }

    /// Whether this caller may read the file `entry`, which stands at `path`, now.
    pub(crate) fn lets_read(&self, entry: &Entry, path: &str) -> Result<(), FilesError> {
        let Some(content_id) = entry.content_id.as_deref() else {
            return Err(FilesError::Row(format!("file {} has no content", entry.id)));
        };
        let reference = DownloadReference::Entry {
            entry_id: &entry.id,
        };
        self.may_hand_out(content_id, reference, path)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    fn put(request: &str, more: Value) -> Pending {
        let mut put = json!({
            "request_id": request, "drive": "notes", "content_id": format!("sha256:{request}"),
            "size": 1, "mtime_ms": null, "body": null,
            "op": {"op": "replace", "entry_id": "a", "expected_revision": "1",
                "parent_id": "root", "name": "a.md"},
        });
        for (key, value) in more.as_object().expect("fields") {
            put[key] = value.clone();
        }
        serde_json::from_value(put).expect("a put")
    }

    #[test]
    fn a_copy_what_landed_and_other_files_are_not_the_newest_of_a_file() {
        let create = json!({"op": "create", "entry_id": "a", "parent_id": "root", "name": "a.md"});
        let mut other = put("other", json!({}));
        if let PendingOp::Replace { entry_id, .. } = &mut other.op {
            "b".clone_into(entry_id);
        }
        let waiting = [
            put("first", json!({})),
            put("second", json!({"refused": "why"})),
            put("landed", json!({"landed": true})),
            put("copy", json!({"conflict_of": "a"})),
            put("made", json!({ "op": create })),
            other,
        ];
        let found = newest(&waiting, "a").map(|put| put.request_id.as_str());
        assert_eq!(found, Some("second"));
        assert!(newest(&waiting[2..], "a").is_none());
    }
}
