//! A file's versions as keeper shows them (graph-modules E09 S1): one row for
//! each content the file held, and what differs between two of them.
//!
//! The rows are read from `files.history`, which stays as it is; a version is
//! what `syncular/README.md`, *Which old versions may go*, calls one.
//!
//! What is written here with three strokes is part of the operations'
//! descriptions, of which an agent reads one at a time and none may be long
//! (`b3_describe_every_operation`): the rest stands in plain comments.

use serde::{Deserialize, Serialize};

use crate::rows::OriginClass;

/// How many versions one page holds when nobody says.
pub const PAGE: u32 = 50;

/// The most versions one page holds.
pub const PAGE_MAX: u32 = 100;

/// The largest text two versions are compared of, and the largest the text
/// viewer shows: 2 MiB.
pub const TEXT_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// What gave the file this content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum VersionChange {
    // The file was made with it.
    Created,
    // It replaced another.
    Changed,
    // An earlier change was taken back.
    Reversed,
    // It is what an older version of the file holds, put there again.
    Restored,
}

// A name a person gave a version (graph-modules E09 S3), as `keeper:versions` of
// the file's node holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct VersionName {
    /// The revision it stands at: one the version held.
    pub revision: String,
    pub name: String,
}

/// One version of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FileVersion {
    /// The file's revision that gave it this content: what a version is named by.
    pub revision: String,
    /// The event that did.
    pub event_id: String,
    /// When, in milliseconds since the Unix epoch.
    pub at_ms: i64,
    /// Whose content it is, by the name the domain knows them by.
    pub by: String,
    /// Whether that is a person (`human`), an `agent`, a `tool`, an `import` or
    /// a `job`; absent where nobody can tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "catalogue", schemars(with = "Option<String>"))]
    pub origin: Option<OriginClass>,
    /// Who approved it, where it was proposed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    pub change: VersionChange,
    /// Its size in bytes, where the history says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// What it holds: two versions of one content id hold the same bytes.
    pub content_id: String,
    /// When its content was removed, in milliseconds since the Unix epoch; absent
    /// while it is there. Nothing brings a removed one back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_at_ms: Option<i64>,
    /// The names it was given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<VersionName>,
}

/// A text a connection's runner put beside a file that was changed on two sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OutsideText {
    /// The entry it is a version of: its own, not the file's.
    pub entry_id: String,
    /// It stands beside the file now, and a person is to choose.
    pub now: bool,
    pub version: FileVersion,
}

// One version that may go, or went (graph-modules E09 S5): as the server judged
// it, and where its file lies as this device has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OldFileVersion {
    pub entry_id: String,
    // The one that gave the file this content: what a version is named by.
    pub revision: String,
    pub size: u64,
    /// When a newer version replaced it.
    pub replaced_at_ms: i64,
    /// Its days are over: it goes with the removal.
    pub due: bool,
    /// The last moment it is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at_ms: Option<i64>,
    // Absent while its content is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_at_ms: Option<i64>,
    // Its file's, where this device has the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// How a text ends its lines; `none` has one line and no end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LineEnds {
    None,
    // `\n`, as Linux and macOS write them.
    Lf,
    // `\r\n`, as Windows writes them.
    Crlf,
    // `\r` alone.
    Cr,
    // More than one of them.
    Mixed,
}

/// The line ends of a text, which are no part of the compared lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextEnds {
    pub lines: LineEnds,
    /// Whether its last line has an end too.
    pub last: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LineChange {
    Same,
    Added,
    Removed,
}

/// One line of a comparison, without its end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ComparedLine {
    pub change: LineChange,
    pub text: String,
}

/// Lines that changed, with a few before and after them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ComparedPart {
    /// Its first line in the older text, from 1.
    pub from_line: u32,
    /// Its first line in the newer text, from 1.
    pub to_line: u32,
    pub lines: Vec<ComparedLine>,
}

/// What differs between two texts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextComparison {
    /// All that were added, and all that were removed, `cut` or not.
    pub added: u32,
    pub removed: u32,
    pub parts: Vec<ComparedPart>,
    /// `parts` ends early, or a line in it does.
    pub cut: bool,
    pub from_ends: TextEnds,
    pub to_ends: TextEnds,
}

/// Why two versions are not compared line by line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum NotCompared {
    NotText,
    // One of them is over [`TEXT_MAX_BYTES`].
    TooLarge,
}
