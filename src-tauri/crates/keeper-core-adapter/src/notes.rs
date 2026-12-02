//! The notes module (story 123.8): search and read the notes of a vault the
//! person ticked (`wire.vaults`), over the [`NotesVaults`] port the shell
//! implements (AD-56: vault IO is the shell's). The dispatcher reaches a
//! vault at step 6 (`Scope::Vault`); this module never decides reach.

use std::sync::Arc;

use keeper_core::notes::search;
use keeper_notes_api::catalogue::OPERATIONS;
use keeper_notes_api::{
    NoteHit, ReadAnswer, ReadInput, SearchAnswer, SearchInput, MAX_SEARCH_HITS, MODULE,
    READ_PAGE_BYTES,
};
use keeper_runtime_api::{Bindings, CallContext, Contributions, Manifest, Module, OpError, Read};
use serde_json::Value;

use crate::{not_found, unavailable};

/// Why a vault could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    /// No such vault or note on this device.
    NotFound,
    /// The vault is held and could not be read now.
    Unavailable(String),
}

/// A note's body (its frontmatter left out) and the whole file's revision,
/// as the notes view's `notes_body_read` reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteBody {
    pub rev: String,
    pub text: String,
}

/// The vaults this device holds, as the shell reads them (the port).
pub trait NotesVaults: Send + Sync {
    /// The ids of the vaults this device holds.
    fn vaults(&self) -> Vec<String>;
    /// At most `limit` hits of `text` in `vault`, through [`scan`].
    fn search(&self, vault: &str, text: &str, limit: usize) -> Result<Vec<NoteHit>, VaultError>;
    /// Note `note`'s body and revision.
    fn read(&self, vault: &str, note: &str) -> Result<NoteBody, VaultError>;
}

/// One hit of [`scan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanHit {
    pub id: String,
    pub path: String,
    pub title: String,
    pub line: u32,
    pub snippet: String,
}

/// The one content scan of a vault, shared by the notes view's search and
/// `notes.search`: over the index's `entries` (id, path, title) in order,
/// each note read once by `read` (a note that cannot be read is skipped),
/// `keeper_core::notes::search::find` on its text, at most `limit` hits (and
/// never more than [`MAX_SEARCH_HITS`]). An empty or blank `needle` finds
/// nothing. `sink` takes each hit in order; it answers `false` to stop.
pub fn scan<'a, E, R, S>(entries: E, mut read: R, needle: &str, limit: usize, mut sink: S)
where
    E: IntoIterator<Item = (&'a str, &'a str, &'a str)>,
    R: FnMut(&str) -> Option<String>,
    S: FnMut(ScanHit) -> bool,
{
    if needle.trim().is_empty() {
        return;
    }
    let limit = limit.min(MAX_SEARCH_HITS);
    let mut total = 0usize;
    for (id, path, title) in entries {
        if total >= limit {
            return;
        }
        let Some(text) = read(path) else {
            continue;
        };
        for hit in search::find(&text, needle, limit - total) {
            total += 1;
            let more = sink(ScanHit {
                id: id.to_owned(),
                path: path.to_owned(),
                title: title.to_owned(),
                line: hit.line,
                snippet: hit.snippet,
            });
            if !more {
                return;
            }
        }
    }
}

fn vault_error(error: VaultError) -> OpError {
    match error {
        VaultError::NotFound => not_found(),
        VaultError::Unavailable(detail) => unavailable("vault_unreadable", detail),
    }
}

/// The page of `text` starting at byte `cursor`: at most
/// [`READ_PAGE_BYTES`], cut at a character boundary, and the next cursor.
fn page(text: &str, cursor: Option<&str>) -> Result<(String, Option<String>), OpError> {
    let start = match cursor {
        None => 0,
        Some(raw) => raw
            .parse::<usize>()
            .ok()
            .filter(|at| *at < text.len() && text.is_char_boundary(*at))
            .ok_or_else(|| OpError::invalid_argument("/cursor", "not a cursor of this note"))?,
    };
    let mut end = (start + READ_PAGE_BYTES).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let next = (end < text.len()).then(|| end.to_string());
    Ok((text[start..end].to_owned(), next))
}

/// The notes module over the shell's vaults.
pub struct NotesModule(Arc<dyn NotesVaults>);

impl NotesModule {
    #[must_use]
    pub fn new(vaults: Arc<dyn NotesVaults>) -> Self {
        Self(vaults)
    }
}

async fn blocking<T, F>(vaults: &Arc<dyn NotesVaults>, f: F) -> Result<Value, OpError>
where
    T: serde::Serialize + Send + 'static,
    F: FnOnce(&dyn NotesVaults) -> Result<T, OpError> + Send + 'static,
{
    let vaults = Arc::clone(vaults);
    let answer = tokio::task::spawn_blocking(move || f(vaults.as_ref()))
        .await
        .map_err(|e| unavailable("internal", e))??;
    serde_json::to_value(answer).map_err(|e| unavailable("internal", e))
}

fn search_vault(vaults: &dyn NotesVaults, input: &SearchInput) -> Result<SearchAnswer, OpError> {
    let limit = match input.limit {
        None | Some(0) => MAX_SEARCH_HITS,
        Some(limit) => (limit as usize).min(MAX_SEARCH_HITS),
    };
    let hits = vaults
        .search(&input.vault, &input.text, limit)
        .map_err(vault_error)?;
    Ok(SearchAnswer { hits })
}

fn read_note(vaults: &dyn NotesVaults, input: &ReadInput) -> Result<ReadAnswer, OpError> {
    let body = vaults
        .read(&input.vault, &input.note)
        .map_err(vault_error)?;
    let (text, next) = if body.text.is_empty() && input.cursor.is_none() {
        (String::new(), None)
    } else {
        page(&body.text, input.cursor.as_deref())?
    };
    Ok(ReadAnswer {
        vault: input.vault.clone(),
        note: input.note.clone(),
        rev: body.rev,
        text,
        bytes: body.text.len() as u64,
        next,
    })
}

impl Module for NotesModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let vaults = Arc::clone(&self.0);
        bindings.read(
            "notes.search",
            move |_: CallContext<Read>, input: SearchInput| {
                let vaults = Arc::clone(&vaults);
                async move { blocking(&vaults, move |v| search_vault(v, &input)).await }
            },
        );
        let vaults = Arc::clone(&self.0);
        bindings.read(
            "notes.read",
            move |_: CallContext<Read>, input: ReadInput| {
                let vaults = Arc::clone(&vaults);
                async move { blocking(&vaults, move |v| read_note(v, &input)).await }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_cut_at_a_character_boundary_and_join_to_the_body() {
        let body = "ż".repeat(READ_PAGE_BYTES); // two bytes each
        let mut cursor: Option<String> = None;
        let mut joined = String::new();
        loop {
            let (text, next) = page(&body, cursor.as_deref()).expect("page");
            assert!(text.len() <= READ_PAGE_BYTES);
            joined.push_str(&text);
            match next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(joined, body);
        assert!(page(&body, Some("1")).is_err(), "inside a character");
        assert!(page(&body, Some("nope")).is_err());
    }

    #[test]
    fn a_blank_needle_finds_nothing_and_the_scan_stops_at_its_limit() {
        let entries = [("a", "a.md", "A"), ("b", "b.md", "B")];
        let read = |_: &str| Some("word\n".repeat(150));
        let mut hits = Vec::new();
        scan(entries, read, "  ", 200, |h| {
            hits.push(h);
            true
        });
        assert!(hits.is_empty());
        scan(entries, read, "word", 10_000, |h| {
            hits.push(h);
            true
        });
        assert_eq!(hits.len(), MAX_SEARCH_HITS);
        assert_eq!(hits[149].id, "a");
        assert_eq!(hits[150].id, "b");
    }
}
