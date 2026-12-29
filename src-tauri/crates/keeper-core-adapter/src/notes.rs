//! The notes module (story 123.8): search and read the notes of a vault the
//! person ticked (`wire.vaults`), over the [`NotesVaults`] port the shell
//! implements (AD-56: vault IO is the shell's). The dispatcher reaches a
//! vault at step 6 (`Scope::Vault`); this module never decides reach.
//!
//! Socket rung C adds the ticked vaults, the list, a query, a note's history
//! and the tags (reads, [`crate::notes_read`]) and create, trash and rename
//! (writes, [`crate::notes_write`]). `notes.vaults` is the one app-wide
//! read: it answers the [`Reach`] the dispatcher itself reaches, and no
//! other vault.

use std::sync::Arc;

use keeper_notes::index::IndexSnapshot;
use keeper_notes::search;
use keeper_notes_api::catalogue::OPERATIONS;
use keeper_notes_api::{
    CreateAnswer, CreateInput, HistoryInput, NoteHit, NothingInput, ReadAnswer, ReadInput,
    RenameInput, Revision, SearchAnswer, SearchInput, TrashInput, MAX_SEARCH_HITS, MODULE,
    READ_PAGE_BYTES,
};
use keeper_runtime_api::{
    Bindings, CallContext, Caller, Contributions, ErrorCode, Manifest, Module, OpError, Read, Write,
};
use serde_json::Value;

use crate::notes_open::{AllShut, OpenVaults};
use crate::{not_found, notes_read, notes_write, unavailable};

pub use crate::notes_open::{open_text, Shut, ShutError};

/// The vaults a wire caller reaches now, by id, in the tick's order: the
/// ticked ones (`wire.vaults`) this device holds — the very list the
/// dispatcher's `Scope::Vault` check reads (`WireHost::vaults`).
pub type Reach = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// Why a vault could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    /// No such vault or note on this device.
    NotFound,
    /// The vault's backing drive is still fetching changes from the server.
    StillFetching(String),
    /// The vault is held and could not be read now.
    Unavailable(String),
    /// The vault would not take the change (a name already taken, a file
    /// that moved meanwhile): said in a sentence.
    Refused(String),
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

    // Socket rung C.

    /// The vault's name, as the notes view shows it; `None` when this device
    /// does not hold it.
    fn name(&self, vault: &str) -> Option<String>;
    /// Whether `vault`'s backing drive is currently fetching changes from the
    /// server (non-blocking). Used so multi-vault listings do not stall healthy
    /// vaults behind one that is still fetching.
    fn is_behind(&self, _vault: &str) -> bool {
        false
    }
    /// The vault's index as the view last published it: what the list, a
    /// query and the tags read (no file is read for them).
    fn index(&self, vault: &str) -> Result<Arc<IndexSnapshot>, VaultError>;
    /// The whole text of the note at vault-relative `path` (frontmatter
    /// included), for a query's text terms; `None` when it cannot be read.
    fn source(&self, vault: &str, path: &str) -> Option<String>;
    /// At most `limit` revisions of the note at `path`, newest first, from
    /// its commits' trailers (the view's history). Reads only.
    fn history(&self, vault: &str, path: &str, limit: u32) -> Result<Vec<Revision>, VaultError>;
    /// What the note at `path` held at revision `rev`, or `None` when it cannot
    /// be read. Used to omit formerly private revisions from socket history.
    fn revision_text(&self, _vault: &str, _path: &str, _rev: &str) -> Option<String> {
        None
    }
    /// The raw bytes the note at `path` held at revision `rev`, or `None` when
    /// they cannot be read. Used for strict UTF-8 privacy judgement so invalid
    /// UTF-8 revisions fail closed rather than passing after lossy decoding.
    fn revision_bytes(&self, vault: &str, path: &str, rev: &str) -> Option<Vec<u8>> {
        self.revision_text(vault, path, rev).map(String::into_bytes)
    }
    /// The vault's configured subfolder relative to its backing drive root, if
    /// any (`None` for the drive root or a local-only vault).
    fn subfolder(&self, _vault: &str) -> Option<String> {
        None
    }
    /// The vault's configured default template path, if any, used when
    /// `CreateInput::template` is absent.
    fn default_template(&self, _vault: &str) -> Option<String> {
        None
    }
    /// The names in the vault's folder `dir` (vault-relative, `""` for the
    /// root): what a new file name must not repeat.
    fn siblings(&self, vault: &str, dir: &str) -> Result<Vec<String>, VaultError>;
    /// Today's local date, `YYYY-MM-DD`, as the note filename rule wants it.
    fn today(&self) -> String;
    /// Now, local wall clock in Unix milliseconds, as a query's dates read it.
    fn now_ms(&self) -> i64;
    /// Create a note as the view's "New note" does, as the person. The
    /// adapter checked `dest` and `template` are plain paths inside the vault.
    fn create(&self, vault: &str, note: &CreateInput) -> Result<CreateAnswer, VaultError>;
    /// Move the note at `path` into the vault's own trash (recoverable), as
    /// the person. The adapter checked `path` is a plain path in the vault.
    fn trash(&self, vault: &str, path: &str) -> Result<(), VaultError>;
    /// Rename the note file at `from` to `to` in the same vault, as the
    /// person; `Refused` when `to` exists. The adapter checked both paths.
    fn rename(&self, vault: &str, from: &str, to: &str) -> Result<(), VaultError>;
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
/// `keeper_notes::search::find` on its text, at most `limit` hits (and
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

pub(crate) fn vault_error(error: VaultError) -> OpError {
    match error {
        VaultError::NotFound => not_found(),
        VaultError::StillFetching(detail) => unavailable("still_fetching", detail),
        VaultError::Unavailable(detail) => unavailable("vault_unreadable", detail),
        VaultError::Refused(detail) => OpError::new(ErrorCode::Refused, "note_refused", detail),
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

/// The notes module over the shell's vaults, answering `notes.vaults` from
/// `reach`.
pub struct NotesModule {
    vaults: Arc<dyn NotesVaults>,
    /// The same vaults for whoever is not the person.
    open: Arc<OpenVaults>,
    reach: Reach,
}

/// The vaults as one caller has them.
#[derive(Clone)]
struct By {
    vaults: Arc<dyn NotesVaults>,
    /// Set for whoever is not the person: what refuses one private note.
    open: Option<Arc<OpenVaults>>,
}

impl By {
    /// Whether `note` of `vault` may be asked for or changed.
    fn admit(&self, vault: &str, note: &str) -> Result<(), OpError> {
        self.open
            .as_ref()
            .map_or(Ok(()), |open| open.admit(vault, note))
    }

    /// Whether creating a note with `input` touches no private folder or template.
    fn admit_create(&self, input: &CreateInput) -> Result<(), OpError> {
        self.open
            .as_ref()
            .map_or(Ok(()), |open| open.admit_create(input))
    }
}

impl NotesModule {
    #[must_use]
    pub fn new(vaults: Arc<dyn NotesVaults>, reach: Reach) -> Self {
        Self {
            open: Arc::new(OpenVaults::new(Arc::clone(&vaults), Arc::new(AllShut))),
            vaults,
            reach,
        }
    }

    /// The module that tells by `shut` which notes whoever is not the person may
    /// have. Without it they have none.
    #[must_use]
    pub fn behind(mut self, shut: Arc<dyn Shut>) -> Self {
        self.open = Arc::new(OpenVaults::new(Arc::clone(&self.vaults), shut));
        self
    }

    /// The vaults as `caller` has them.
    fn by(&self) -> impl Fn(&Caller) -> By + Send + Sync + Clone + 'static {
        let (vaults, open) = (Arc::clone(&self.vaults), Arc::clone(&self.open));
        move |caller| {
            if caller.is_local() {
                return By {
                    vaults: Arc::clone(&vaults),
                    open: None,
                };
            }
            By {
                vaults: Arc::clone(&open) as Arc<dyn NotesVaults>,
                open: Some(Arc::clone(&open)),
            }
        }
    }
}

async fn blocking<T, F>(by: By, f: F) -> Result<Value, OpError>
where
    T: serde::Serialize + Send + 'static,
    F: FnOnce(&By) -> Result<T, OpError> + Send + 'static,
{
    let answer = tokio::task::spawn_blocking(move || f(&by))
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

/// Where the note `id` of `vault` lies, for whoever is not the person: the
/// dispatcher looks an answer about one note through by its place.
fn place(by: &By, vault: &str, id: &str) -> Option<String> {
    by.open.as_ref()?;
    let index = by.vaults.index(vault).ok()?;
    index.by_id(id).map(|entry| entry.path.clone())
}

fn read_note(by: &By, input: &ReadInput) -> Result<ReadAnswer, OpError> {
    by.admit(&input.vault, &input.note)?;
    let vaults = by.vaults.as_ref();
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
        path: place(by, &input.vault, &input.note),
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
        let by = self.by();
        bindings.read(
            "notes.search",
            move |context: CallContext<Read>, input: SearchInput| {
                let by = by(context.caller());
                async move { blocking(by, move |by| search_vault(by.vaults.as_ref(), &input)).await }
            },
        );
        let by = self.by();
        bindings.read(
            "notes.read",
            move |context: CallContext<Read>, input: ReadInput| {
                let by = by(context.caller());
                async move { blocking(by, move |by| read_note(by, &input)).await }
            },
        );
        let by = self.by();
        let reach = Arc::clone(&self.reach);
        bindings.read(
            "notes.vaults",
            move |context: CallContext<Read>, _: NothingInput| {
                let by = by(context.caller());
                let reach = Arc::clone(&reach);
                async move {
                    blocking(by, move |by| {
                        notes_read::vaults(by.vaults.as_ref(), &reach())
                    })
                    .await
                }
            },
        );
        let by = self.by();
        bindings.read(
            "notes.history",
            move |context: CallContext<Read>, input: HistoryInput| {
                let by = by(context.caller());
                async move {
                    blocking(by, move |by| {
                        by.admit(&input.vault, &input.note)?;
                        let mut answer = notes_read::history(by.vaults.as_ref(), &input)?;
                        answer.path = place(by, &input.vault, &input.note);
                        Ok(answer)
                    })
                    .await
                }
            },
        );
        self.read(bindings, "notes.list", notes_read::list);
        self.read(bindings, "notes.query", notes_read::query);
        self.read(bindings, "notes.tags", notes_read::tags);
        // A private note is changed by the person alone: none of these can be a
        // proposal.
        let by = self.by();
        bindings.write(
            "notes.create",
            move |context: CallContext<Write>, input: CreateInput| {
                let by = by(context.caller());
                async move {
                    blocking(by, move |by| {
                        by.admit_create(&input)?;
                        notes_write::create(by.vaults.as_ref(), &input)
                    })
                    .await
                }
            },
        );
        self.write(
            bindings,
            "notes.trash",
            |input: &TrashInput| Some((input.vault.clone(), input.note.clone())),
            notes_write::trash,
        );
        self.write(
            bindings,
            "notes.rename",
            |input: &RenameInput| Some((input.vault.clone(), input.note.clone())),
            notes_write::rename,
        );
    }
}

impl NotesModule {
    /// Bind read `id` to `f` over the caller's vaults, run off the async workers.
    fn read<I, T>(
        &self,
        bindings: &mut Bindings,
        id: &'static str,
        f: fn(&dyn NotesVaults, &I) -> Result<T, OpError>,
    ) where
        I: serde::de::DeserializeOwned + Send + 'static,
        T: serde::Serialize + Send + 'static,
    {
        let by = self.by();
        bindings.read(id, move |context: CallContext<Read>, input: I| {
            let by = by(context.caller());
            async move { blocking(by, move |by| f(by.vaults.as_ref(), &input)).await }
        });
    }

    /// Bind write `id` to `f` over the caller's vaults, run off the async workers;
    /// `of` is the vault and the note it changes. The dispatcher has applied the
    /// write mode (MA/OQ-1) before this runs.
    fn write<I, T>(
        &self,
        bindings: &mut Bindings,
        id: &'static str,
        of: fn(&I) -> Option<(String, String)>,
        f: fn(&dyn NotesVaults, &I) -> Result<T, OpError>,
    ) where
        I: serde::de::DeserializeOwned + Send + 'static,
        T: serde::Serialize + Send + 'static,
    {
        let by = self.by();
        bindings.write(id, move |context: CallContext<Write>, input: I| {
            let by = by(context.caller());
            async move {
                blocking(by, move |by| {
                    if let Some((vault, note)) = of(&input) {
                        by.admit(&vault, &note)?;
                    }
                    f(by.vaults.as_ref(), &input)
                })
                .await
            }
        });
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
