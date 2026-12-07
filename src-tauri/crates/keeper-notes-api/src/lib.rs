//! The notes contract (story 123.8, MA/AD-10, DR-13): search and read the
//! notes of a vault the person ticked for keeper's socket (`wire.vaults`).
//! A vault is reached by that tick alone: a folder's own files (its
//! `_drive.toml` included) never decide it, and no vault is tied to a domain.
//!
//! Types only; the catalogue is behind the `catalogue` feature (DR-14).

use serde::{Deserialize, Serialize};

/// The module's catalogue, behind the `catalogue` feature.
#[cfg(feature = "catalogue")]
pub mod catalogue;

/// The module's id.
pub const MODULE: &str = "notes";
/// A search stops at this many hits: the notes view's own ceiling.
pub const MAX_SEARCH_HITS: usize = 200;
/// `notes.read` answers a body in pages of at most this many bytes.
pub const READ_PAGE_BYTES: usize = 16 * 1024;

/// `notes.search`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    /// The vault's id, as Settings ticks it.
    pub vault: String,
    /// The text to find, case- and diacritic-insensitively.
    pub text: String,
    /// At most this many hits (at most 200, the default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// One place a note holds the text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NoteHit {
    pub vault: String,
    /// The note's id: what `notes.read` takes.
    pub note: String,
    /// Its path in the vault.
    pub path: String,
    pub title: String,
    /// The 1-based line of the hit.
    pub line: u32,
    /// The line around the hit.
    pub snippet: String,
}

/// `notes.search`'s answer, in the vault's index order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SearchAnswer {
    pub hits: Vec<NoteHit>,
}

/// `notes.read`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ReadInput {
    /// The vault's id.
    pub vault: String,
    /// The note's id.
    pub note: String,
    /// The `next` of the page before; none for the body's start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// `notes.read`'s answer: one page of a note's body (its frontmatter left
/// out) and the revision of the whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ReadAnswer {
    pub vault: String,
    pub note: String,
    /// The file's revision; a page read under another one is of another body.
    pub rev: String,
    /// This page's text: at most 16 KiB, cut at a character boundary.
    pub text: String,
    /// The body's length, in bytes.
    pub bytes: u64,
    /// The cursor of the next page; absent on the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

// ------------------------------------------------------------- socket rung C
//
// More of the notes view (owner, 2026-12-02, "as recommended"): the ticked
// vaults, the plain list, a query, a note's history and the tags as reads;
// create, trash and rename as writes, done as the person under `apply` and
// refused otherwise (MA/OQ-1; none has a proposal form). `notes.write` is not
// served: it needs a proposal form first.

/// `notes.list` and `notes.query` answer at most this many rows a page
/// (AD-58: the list's transport window).
pub const MAX_LIST_ROWS: u32 = 500;
/// A page's rows when the caller names no `limit`: the view's own window.
pub const DEFAULT_LIST_ROWS: u32 = 60;
/// `notes.history` answers at most this many revisions.
pub const MAX_HISTORY: u32 = 200;
/// A title is 1 to this many characters after trimming.
pub const MAX_TITLE_CHARS: usize = 200;
/// `notes.create`'s body is at most this many bytes.
pub const MAX_BODY_BYTES: usize = 256 * 1024;
/// `notes.create` takes at most this many tags.
pub const MAX_TAGS: usize = 64;

/// The sync module's id (socket rung D): the sync folders behind the ticked
/// vaults.
pub const SYNC_MODULE: &str = "sync";

/// An input with nothing in it (`notes.vaults`, `sync.status`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NothingInput {}

/// One vault a wire caller reaches: ticked for the socket and held here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct VaultInfo {
    /// The vault's id, as Settings ticks it (its sync folder's id).
    pub id: String,
    /// Its name, as the notes view shows it.
    pub name: String,
    /// How many notes its index holds now.
    pub notes: u32,
}

/// `notes.vaults`' answer: the ticked vaults this device holds, in the tick's
/// order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct VaultsAnswer {
    pub vaults: Vec<VaultInfo>,
}

/// `notes.list`'s input: the view's plain list of a vault, a page at a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ListInput {
    /// The vault's id.
    pub vault: String,
    /// Where this page starts; the `next` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    /// At most this many rows (60 by default, at most 500).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Also the notes flagged private, which the view leaves out unless asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_private: bool,
}

/// `notes.query`'s input: the notes of a vault a query of the view's language
/// selects (what a space or the filter bar writes), a page at a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct QueryInput {
    /// The vault's id.
    pub vault: String,
    /// The query, e.g. `tag:project is:pinned date:updated>=-7d`.
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Also the notes flagged private, which are left out otherwise (even
    /// under `is:private`), as in the view.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_private: bool,
}

/// One note of a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NoteRow {
    /// The note's id: what `notes.read` takes.
    pub note: String,
    pub path: String,
    pub title: String,
    /// A short excerpt, markup removed.
    pub snippet: String,
    /// Its tag paths.
    pub tags: Vec<String>,
    /// Last change, in Unix milliseconds.
    pub updated_ms: i64,
    pub pinned: bool,
    pub archived: bool,
}

/// `notes.list`'s and `notes.query`'s answer: one page, in the view's order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NotesPage {
    pub vault: String,
    pub rows: Vec<NoteRow>,
    /// How many notes the whole selection holds.
    pub total: u32,
    /// The `offset` of the next page; absent on the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<u32>,
}

/// `notes.history`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct HistoryInput {
    pub vault: String,
    /// The note's id.
    pub note: String,
    /// At most this many revisions, newest first (50 by default, at most 200).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// One revision of a note, from its commit's trailers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Revision {
    /// The commit.
    pub rev: String,
    /// Commit time, in Unix milliseconds.
    pub when_ms: i64,
    /// Which machine wrote it.
    pub device: String,
    /// How the change entered keeper.
    pub origin: String,
    /// `bot` for an agent's write, else the person's path.
    pub source: String,
    pub subject: String,
}

/// `notes.history`'s answer, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct HistoryAnswer {
    pub vault: String,
    pub note: String,
    pub revisions: Vec<Revision>,
}

/// `notes.tags`' input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TagsInput {
    pub vault: String,
}

/// One tag and how many things carry it or a tag under it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TagCount {
    /// The full slash-separated path (`project/keeper`); a parent is its own
    /// entry.
    pub path: String,
    pub count: u32,
}

/// `notes.tags`' answer, by path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TagsAnswer {
    pub vault: String,
    pub tags: Vec<TagCount>,
}

/// `notes.create`'s input: a new note, as the view's "New note" makes one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CreateInput {
    pub vault: String,
    /// The title (1 to 200 characters); from the body's first line when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The body (at most 256 KiB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The folder, vault-relative (`projects/keeper`); the vault's root when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest: Option<String>,
    /// A template's vault-relative path to expand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    /// Tags to carry (at most 64).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// A note a write made or moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NoteRef {
    pub vault: String,
    pub note: String,
    pub path: String,
    pub title: String,
}

/// `notes.create`'s answer: the note, and what keeper could not do as asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CreateAnswer {
    pub note: NoteRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
}

/// `notes.trash`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TrashInput {
    pub vault: String,
    /// The note's id.
    pub note: String,
}

/// `notes.trash`'s answer: the note moved to the vault's own trash, where the
/// view can take it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TrashAnswer {
    pub vault: String,
    pub note: String,
    /// Where it was.
    pub path: String,
}

/// `notes.rename`'s input: a new title, and the file named after it in the
/// same folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RenameInput {
    pub vault: String,
    /// The note's id.
    pub note: String,
    /// 1 to 200 characters.
    pub title: String,
}

// ------------------------------------------------------------- socket rung D

/// One sync folder behind a ticked vault, as the Sync view shows it. No
/// remote address or credential is ever part of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FolderStatus {
    /// The vault's id (its sync folder's).
    pub vault: String,
    pub name: String,
    /// `idle`, `watching`, `syncing`, `offline`, `mediaAbsent`, `paused` or
    /// `needsAttention`.
    pub state: String,
    /// What a sync in flight is doing (`scanning`, `fetching`, … `idle`).
    pub phase: String,
    /// `ahead`, `behind`, `diverged`, `inSync`; absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Changes queued to sync.
    pub pending: u32,
    /// Files seen and still settling before they queue.
    pub settling: u32,
    /// The last good sync, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_ms: Option<i64>,
    /// The standing warning as a code (`auth_failed`, `remote_unreachable`,
    /// `conflict`, `not_running`, `unknown_warning`); never the engine's text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Why it stopped, as a code (`auth_failed`, `remote_unreachable`,
    /// `conflict`, `not_running`, `unknown_error`); never the engine's text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `sync.status`' answer: the folders of the ticked vaults this device holds,
/// in the tick's order, and no other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SyncStatusAnswer {
    pub folders: Vec<FolderStatus>,
}

/// `sync.now`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SyncNowInput {
    /// The ticked vault whose folder syncs now.
    pub vault: String,
}

/// `sync.now`'s answer: what the one pass did, as the Sync view's "Sync now"
/// says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SyncNowAnswer {
    pub vault: String,
    pub committed: bool,
    pub pushed: bool,
    pub pulled: bool,
    pub files_changed: u64,
    /// Paths that met a conflict and kept both sides.
    pub conflicts: u32,
    /// The pass in one sentence, built from the counts above alone.
    pub line: String,
}
