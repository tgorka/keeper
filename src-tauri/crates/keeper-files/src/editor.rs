//! Which bytes keeper's own editor wrote (D-59, D-64).
//!
//! An agent believes a note its person wrote in keeper (`keeper:written` on
//! its node) as the person's own words. So before other bytes go into such a
//! file, its mark is taken away ([`Files::unmark`]), and nothing goes up until
//! that is accepted. Every put says whether keeper's editor wrote its bytes;
//! one that does not say so counts as not.
//!
//! What a folder on this device holds may come from any program. The notes
//! editor writes there too, so it notes down what it wrote over what
//! ([`wrote`]), beside the folder's own marker and never sent. Write-back
//! takes a file for the editor's only where that leads without a gap from the
//! bytes the drive has to the bytes the file holds now ([`is_the_editors`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use keeper_files_api::refusal::Code;
use keeper_folder::volume::MARKER_DIR;
use keeper_ports::written::MarkStays;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{Files, FilesError};
use keeper_graph_protocol::wire;

/// The mark's name.
const WRITTEN: &str = keeper_graph_protocol::okf::WRITTEN;
/// Where the editor's notes lie in keeper's own folder.
const NOTES_DIR: &str = "written";
/// The most saves kept of one file between two passes; the oldest goes.
const MOST_SAVES: usize = 256;

/// Why such a file is not replaced where nobody can take the mark away.
pub(crate) const NOBODY: &str = "This note was written in keeper, and it cannot be replaced from \
     here. Replace it from keeper on a computer.";
/// The same on the drive's card, of new text that stays here for it.
pub(crate) const NOBODY_AND_KEPT: &str = "This note was written in keeper, and it cannot be \
     replaced from here. The new text is safe on this device. Copy it into a new note, or replace \
     this one from keeper on a computer.";

/// How a file stands for bytes the editor did not write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unmarked {
    /// No node calls it the person's own writing any more: the bytes may go.
    Done,
    /// That cannot be said yet: nothing is sent, and it is asked again.
    Waiting,
}

impl Files {
    /// Take the mark of a person's own writing off file `entry_id`, before
    /// bytes from elsewhere go into it, and once more when they are there.
    ///
    /// # Errors
    ///
    /// [`FilesError::Marked`]: the mark stays, so the bytes do not go.
    pub(crate) fn unmark(&self, entry_id: &str) -> Result<Unmarked, FilesError> {
        let Some(marks) = &self.marks else {
            return self.seen_unmarked(entry_id);
        };
        match marks.take_away(entry_id) {
            Ok(()) => Ok(Unmarked::Done),
            Err(MarkStays::Waiting) => Ok(Unmarked::Waiting),
            Err(MarkStays::Refused(why)) => Err(FilesError::Marked(why)),
        }
    }

    /// Whether file `entry_id` may take other bytes where nobody can take its
    /// mark away: only while no node calls it its person's own writing. A
    /// domain that declares the mark is asked itself, as this device's rows
    /// may be behind.
    fn seen_unmarked(&self, entry_id: &str) -> Result<Unmarked, FilesError> {
        let marked = || Err(FilesError::Marked(NOBODY.to_owned()));
        if self.marked_entries()?.contains(entry_id) {
            return marked();
        }
        if !self.declares_the_mark()? {
            return Ok(Unmarked::Done);
        }
        let of = json!({"version": 1, "entry_id": entry_id});
        let found = match self.read("files.resource_of", of) {
            Ok(found) => found,
            // Whoever may not see the graph is not the domain's own person.
            Err(FilesError::Refused {
                code: Code::Forbidden,
                ..
            }) => return Ok(Unmarked::Done),
            Err(_) => return Ok(Unmarked::Waiting),
        };
        let Some(node) = found.get("node_id").filter(|id| id.is_string()) else {
            return Ok(Unmarked::Done);
        };
        // Whole, in the graph's own words: the server refuses a question that lacks a member, and
        // a refused one is no answer however often it is asked.
        let node = node.as_str().unwrap_or_default();
        let of = wire::get_params(None, node, true);
        let Ok(image) = self.read(wire::GET_NODE, of) else {
            return Ok(Unmarked::Waiting);
        };
        match image.get("properties").and_then(|held| held.get(WRITTEN)) {
            None | Some(serde_json::Value::Bool(false)) => Ok(Unmarked::Done),
            Some(_) => marked(),
        }
    }

    /// Whether this device holds the domain's definition of the mark.
    fn declares_the_mark(&self) -> Result<bool, FilesError> {
        let found = self.source.replica.query(
            "SELECT 1 AS one FROM kg_nodes WHERE graph = ?1 AND kind = 'Vocabulary' \
             AND json_valid(properties) \
             AND json_extract(properties, '$.\"$definition\".defines') = ?2 LIMIT 1",
            &[json!(self.at().domain), json!(WRITTEN)],
        );
        match found {
            Ok(rows) => Ok(!rows.is_empty()),
            Err(error) if crate::graph::absent_table(&error) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// The files a node this device holds calls its person's own writing.
    fn marked_entries(&self) -> Result<HashSet<String>, FilesError> {
        let found = self.source.replica.query(
            &format!(
                "SELECT json_extract(properties, '$.\"$locator\".locator') AS names \
                 FROM kg_nodes WHERE graph = ?1 AND kind = 'Resource' \
                 AND instr(properties, '{WRITTEN}') > 0 AND json_valid(properties) \
                 AND json_extract(properties, '$.\"{WRITTEN}\"') <> 0"
            ),
            &[json!(self.at().domain)],
        );
        match found {
            Ok(rows) => Ok(rows
                .iter()
                .filter_map(|row| row.get("names")?.as_str())
                .filter_map(keeper_graph_protocol::file_ref::parse)
                .map(|named| named.entry_id)
                .collect()),
            Err(error) if crate::graph::absent_table(&error) => Ok(HashSet::new()),
            Err(error) => Err(error.into()),
        }
    }
}

fn content_id(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

/// The note of what the editor wrote at `rel` in `folder`; `None` where the
/// folder is none keeper sends from.
fn note_of(folder: &Path, rel: &str) -> Option<PathBuf> {
    let own = folder.join(MARKER_DIR);
    own.is_dir().then(|| {
        own.join(NOTES_DIR)
            .join(hex::encode(Sha256::digest(rel.as_bytes())))
    })
}

/// The contents the editor led the file through, oldest first.
fn saves(note: &Path) -> Vec<String> {
    std::fs::read(note)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn keep(note: &Path, saves: &[String]) -> std::io::Result<()> {
    if let Some(dir) = note.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let staged = note.with_extension(format!("{}.tmp", ulid::Ulid::new()));
    std::fs::write(&staged, serde_json::to_vec(saves)?)
        .and_then(|()| std::fs::rename(&staged, note))
        .inspect_err(|_| drop(std::fs::remove_file(&staged)))
}

/// Keeper's own editor is about to write `after` over `before` at `rel` (drive
/// relative, `/` between names) in the drive's `folder`, at the person's hand.
/// Said before the file is written: a pass in between finds bytes nobody noted.
///
/// Best effort: a save not noted down is taken for somebody else's, which
/// costs the note its mark and vouches for nothing.
pub fn wrote(folder: &Path, rel: &str, before: &[u8], after: &[u8]) {
    let Some(note) = note_of(folder, rel) else {
        return;
    };
    let (before, after) = (content_id(before), content_id(after));
    let mut led = saves(&note);
    match led.iter().rposition(|content| *content == before) {
        // Saved again, or saved anew after a write that did not land.
        Some(at) => led.truncate(at + 1),
        // Somebody else wrote in between: what came before leads nowhere.
        None => led = vec![before],
    }
    led.push(after);
    let over = led.len().saturating_sub(MOST_SAVES);
    led.drain(..over);
    if let Err(error) = keep(&note, &led) {
        tracing::warn!(%error, "files: what keeper's editor wrote was not noted down");
    }
}

/// Whether the editor alone led the file at `rel` from `had`, what the drive
/// has of it, to `holds`.
pub(crate) fn is_the_editors(folder: &Path, rel: &str, had: &str, holds: &str) -> bool {
    let Some(note) = note_of(folder, rel) else {
        return false;
    };
    let led = saves(&note);
    let Some(to) = led.iter().rposition(|content| content == holds) else {
        return false;
    };
    led[..to].iter().any(|content| content == had)
}

/// Whether the editor wrote what the file at `rel` `holds`, over whosever text.
pub(crate) fn is_typed(folder: &Path, rel: &str, holds: &str) -> bool {
    let led = note_of(folder, rel).map(|note| saves(&note));
    let to = led.and_then(|led| led.iter().rposition(|content| content == holds));
    // The first is what it found there.
    to.is_some_and(|to| to > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REL: &str = "inbox/new/Idea.md";

    fn drive() -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("a folder");
        std::fs::create_dir(folder.path().join(MARKER_DIR)).expect("keeper's own folder");
        folder
    }

    fn is(folder: &Path, had: &str, holds: &str) -> bool {
        is_the_editors(
            folder,
            REL,
            &content_id(had.as_bytes()),
            &content_id(holds.as_bytes()),
        )
    }

    fn save(folder: &Path, before: &str, after: &str) {
        wrote(folder, REL, before.as_bytes(), after.as_bytes());
    }

    /// Several saves between two passes lead from what the drive has to what
    /// the file holds; a write by anybody else in between does not.
    #[test]
    fn only_an_unbroken_line_of_saves_is_the_editors() {
        let folder = drive();
        let at = folder.path();
        assert!(!is(at, "a", "b"), "nothing noted");
        save(at, "a", "b");
        save(at, "b", "c");
        assert!(is(at, "a", "c") && is(at, "b", "c") && is(at, "a", "b"));
        assert!(!is(at, "c", "a"), "never backwards");
        assert!(!is(at, "x", "c"), "the drive had something else");
        assert!(!is(at, "a", "x"), "another program wrote last");
        // Another program wrote `x`, and the person went on from there.
        save(at, "x", "y");
        assert!(!is(at, "c", "y") && !is(at, "a", "y"));
        assert!(is(at, "x", "y"));
        // Another file, and a folder that is none of keeper's.
        let other = content_id(b"y");
        assert!(!is_the_editors(at, "Other.md", &content_id(b"x"), &other));
        let bare = tempfile::tempdir().expect("a folder");
        save(bare.path(), "a", "b");
        assert!(!is(bare.path(), "a", "b"));
        assert_eq!(std::fs::read_dir(bare.path()).expect("listed").count(), 0);
    }

    #[test]
    fn a_long_line_keeps_its_end() {
        let folder = drive();
        for n in 0..=MOST_SAVES {
            save(folder.path(), &n.to_string(), &(n + 1).to_string());
        }
        let last = (MOST_SAVES + 1).to_string();
        assert!(is(folder.path(), "9", &last));
        assert!(!is(folder.path(), "0", &last), "too old to tell");
    }

    /// Over whosever text: but what the editor found there is not its own.
    #[test]
    fn what_was_typed_over_anybodys_text_is_typed() {
        let folder = drive();
        let typed = |holds: &str| is_typed(folder.path(), REL, &content_id(holds.as_bytes()));
        assert!(!typed("a program's"), "nobody wrote here");
        wrote(folder.path(), REL, b"a program's", b"a program's, and mine");
        assert!(typed("a program's, and mine"));
        assert!(!typed("a program's") && !typed("another's"));
        assert!(!is(folder.path(), "the drive's", "a program's, and mine"));
    }
}
