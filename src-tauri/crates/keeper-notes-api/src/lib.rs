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
