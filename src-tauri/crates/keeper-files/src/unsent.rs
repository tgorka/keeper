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

use std::path::{Path, PathBuf};

use keeper_files_api::rows::{Entry, Lifecycle};
use keeper_ports::transfer::{DownloadReference, Progress};
use serde::Serialize;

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
    /// Bytes newer than the drive's, and where they lie.
    Here(Unsent, PathBuf),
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
            Self::Nothing | Self::Here(..) => None,
        }
    }
}

/// How the bytes are looked at before they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    /// Read whole, and their digest compared.
    Whole,
    /// Only whether the file is as it was when it was queued: for a reader
    /// that asks for one range of a film after another.
    Quick,
}

/// The newest of `waiting` that puts bytes into the file `entry_id`. A conflict
/// copy is a file of its own, and what landed is the server's by now.
///
/// A new file is left out, and has to stay so: it has no entry on the drive for
/// anybody to open it by, and Keeperbook takes a picture that it can read by its
/// entry for one that was sent. Its pictures are always made and never replaced.
pub(crate) fn newest<'a>(waiting: &'a [Pending], entry_id: &str) -> Option<&'a Pending> {
    waiting.iter().rev().find(|put| {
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
        let Some(put) = newest(&waiting, &entry.id)
            .filter(|put| entry.content_id.as_deref() != Some(put.content_id.as_str()))
        else {
            return Ok(Waits::Nothing);
        };
        let unsent = Unsent {
            content_id: put.content_id.clone(),
            size: put.size,
        };
        Ok(match self.bytes_of_put(put, look)? {
            Some(file) => Waits::Here(unsent, file),
            None if self.is_lost(put)? => Waits::NotShown(NotShown::Lost),
            None => Waits::NotShown(NotShown::Waits),
        })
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
            return Ok(holds(file, put, look, *file == cached).then(|| file.clone()));
        }
        if holds(&cached, put, look, true) {
            return Ok(Some(cached));
        }
        let here = self.here_of(&put.drive, &put.op).map(|(_, file)| file);
        Ok(here.filter(|file| holds(file, put, look, false)))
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
        let (unsent, file) = match self.unsent(&entry, Look::Whole)? {
            Waits::Here(unsent, file) => (unsent, file),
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
            not_shown: None,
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

/// Whether `file` holds the bytes of `put`. One that is `named` by them is
/// written once and whole, and only its use changes its time.
fn holds(file: &Path, put: &Pending, look: Look, named: bool) -> bool {
    let is_whole = std::fs::metadata(file)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == put.size);
    let as_queued =
        || named || (put.mtime_ms.is_some() && crate::put::mtime_ms(file) == put.mtime_ms);
    is_whole
        && ((look == Look::Quick && as_queued())
            || crate::cache::digest_file(file)
                .is_ok_and(|(hex, _)| format!("sha256:{hex}") == put.content_id))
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
