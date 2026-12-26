//! The vaults as whoever is not the person reads them: without the notes their
//! owner marked private, and without a word that something is missing.
//!
//! A note stays out by its properties or its text, by the folder it lies in, and
//! by what the map says of it ([`Shut`]). It is read here to tell, once for every
//! change of its file.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use keeper_graph_protocol::private::{is_private, judge, Judged};
use keeper_notes::index::{IndexBuilder, IndexEntry, IndexSnapshot};
use keeper_notes_api::{CreateAnswer, CreateInput, NoteHit, Revision};
use keeper_runtime_api::{ErrorCode, OpError};

use crate::notes::{NoteBody, NotesVaults, VaultError};

/// Whether `text` has no private mark under the shared rule, and can be told.
#[must_use]
pub fn open_text(text: &str) -> bool {
    judge(text) == Judged::Open
}

/// Tells which notes may go to whoever is not the person (the composition's).
pub trait Shut: Send + Sync {
    /// Whether a note whose file holds `text` has no mark, and that can be told.
    fn open_text(&self, text: &str) -> bool;
    /// Which of `notes`, paths in `vault`, are private by the folder they lie in or
    /// by what the map says of them.
    ///
    /// # Errors
    /// Why that is not known: then none of them is given out.
    fn left_out(&self, vault: &str, notes: &[&str]) -> Result<HashSet<String>, String>;
}

/// Of a composition that says nothing: no note is given out.
pub(crate) struct AllShut;

impl Shut for AllShut {
    fn open_text(&self, _: &str) -> bool {
        false
    }
    fn left_out(&self, _: &str, _: &[&str]) -> Result<HashSet<String>, String> {
        Err("this keeper cannot tell".to_owned())
    }
}

/// The sentence of one note that is asked for by its id.
pub(crate) fn private() -> OpError {
    OpError::new(
        ErrorCode::Refused,
        "private",
        "This is marked private, or could not be read to tell: keeper gives it to no program.",
    )
}

/// What a file was when it was read: another size, time or place is another file.
type Stamp = (u64, i128, u64);

/// `inner` without the notes that are left out.
pub(crate) struct OpenVaults {
    inner: Arc<dyn NotesVaults>,
    shut: Arc<dyn Shut>,
    /// Whether the text of each file is open, by its vault and path.
    judged: Mutex<HashMap<(String, String), (Stamp, bool)>>,
}

impl OpenVaults {
    pub(crate) fn new(inner: Arc<dyn NotesVaults>, shut: Arc<dyn Shut>) -> Self {
        Self {
            inner,
            shut,
            judged: Mutex::default(),
        }
    }

    /// Whether the note `entry` says of itself that it is open.
    fn says_open(&self, vault: &str, entry: &IndexEntry) -> bool {
        if entry.has_flag("private") || entry.tags.iter().any(|tag| is_private(tag)) {
            return false;
        }
        let stamp = (entry.size, entry.mtime_ns, entry.ino);
        let key = (vault.to_owned(), entry.path.clone());
        let judged = || self.judged.lock().unwrap_or_else(PoisonError::into_inner);
        // A stamp that says nothing is of no file in particular.
        let known = judged().get(&key).copied();
        if let Some((_, open)) = known.filter(|(of, _)| *of == stamp && stamp.1 != 0) {
            return open;
        }
        let text = self.inner.source(vault, &entry.path);
        let open = text.is_some_and(|text| self.shut.open_text(&text));
        judged().insert(key, (stamp, open));
        open
    }

    /// The notes of `vault` that are given out.
    fn open(&self, vault: &str) -> Result<Vec<IndexEntry>, VaultError> {
        let index = self.inner.index(vault)?;
        let all: Vec<&str> = index.entries().iter().map(|e| e.path.as_str()).collect();
        let left = self
            .shut
            .left_out(vault, &all)
            .map_err(VaultError::Unavailable)?;
        let open = index
            .entries()
            .iter()
            .filter(|entry| !left.contains(&entry.path) && self.says_open(vault, entry));
        Ok(open.cloned().collect())
    }

    /// Refuse `note` where it is there and left out: only who asks for one by its id
    /// hears of it.
    pub(crate) fn admit(&self, vault: &str, note: &str) -> Result<(), OpError> {
        let there = |index: &IndexSnapshot| index.by_id(note).is_some();
        let known = self.inner.index(vault).is_ok_and(|index| there(&index));
        if known && !self.index(vault).is_ok_and(|index| there(&index)) {
            return Err(private());
        }
        Ok(())
    }
}

impl NotesVaults for OpenVaults {
    fn vaults(&self) -> Vec<String> {
        self.inner.vaults()
    }

    fn search(&self, vault: &str, text: &str, limit: usize) -> Result<Vec<NoteHit>, VaultError> {
        let open = self.open(vault)?;
        // The scan of the vault, over the open notes alone, so that its limit is
        // filled with them.
        let mut hits = Vec::new();
        let notes = open
            .iter()
            .map(|entry| (entry.id.as_str(), entry.path.as_str(), entry.title.as_str()));
        let read = |path: &str| {
            let text = self.inner.source(vault, path)?;
            self.shut.open_text(&text).then_some(text)
        };
        crate::notes::scan(notes, read, text, limit, |hit| {
            hits.push(NoteHit {
                vault: vault.to_owned(),
                note: hit.id,
                path: hit.path,
                title: hit.title,
                line: hit.line,
                snippet: hit.snippet,
            });
            true
        });
        Ok(hits)
    }

    fn read(&self, vault: &str, note: &str) -> Result<NoteBody, VaultError> {
        let open = self.index(vault)?;
        let entry = open.by_id(note).ok_or(VaultError::NotFound)?;
        let body = self.inner.read(vault, note)?;
        // The body has no properties: those of the file as it is now are judged, and
        // the body itself, for it may be of the moment after.
        let whole = self.inner.source(vault, &entry.path);
        let open = whole.is_some_and(|text| self.shut.open_text(&text));
        if !open || !self.shut.open_text(&body.text) {
            return Err(VaultError::NotFound);
        }
        Ok(body)
    }

    fn name(&self, vault: &str) -> Option<String> {
        self.inner.name(vault)
    }

    fn index(&self, vault: &str) -> Result<Arc<IndexSnapshot>, VaultError> {
        Ok(IndexBuilder::from_entries(self.open(vault)?).snapshot())
    }

    fn source(&self, vault: &str, path: &str) -> Option<String> {
        let text = self.inner.source(vault, path)?;
        self.shut.open_text(&text).then_some(text)
    }

    fn history(&self, vault: &str, path: &str, limit: u32) -> Result<Vec<Revision>, VaultError> {
        self.inner.history(vault, path, limit)
    }

    fn siblings(&self, vault: &str, dir: &str) -> Result<Vec<String>, VaultError> {
        self.inner.siblings(vault, dir)
    }

    fn today(&self) -> String {
        self.inner.today()
    }

    fn now_ms(&self) -> i64 {
        self.inner.now_ms()
    }

    fn create(&self, vault: &str, note: &CreateInput) -> Result<CreateAnswer, VaultError> {
        self.inner.create(vault, note)
    }

    fn trash(&self, vault: &str, path: &str) -> Result<(), VaultError> {
        self.inner.trash(vault, path)
    }

    fn rename(&self, vault: &str, from: &str, to: &str) -> Result<(), VaultError> {
        self.inner.rename(vault, from, to)
    }
}
