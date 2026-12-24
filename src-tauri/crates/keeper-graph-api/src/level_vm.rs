//! What `graph.level` answers: one node at the level its caller names, its
//! members beside it, and whether that level is there and still true; and
//! the port a file's text is read through, handed to the graph module by the
//! composition that holds the files. Data only.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The bounds of `graph.level`'s input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelLimits {
    /// The most members of a page.
    pub max_members: u32,
    /// The characters of a page when none are named, and the longest text
    /// that is its own overview (level 1).
    pub short: u32,
    /// The most characters of a page.
    pub max_chars: u32,
}

pub const LEVEL_LIMITS: LevelLimits = LevelLimits {
    max_members: 50,
    short: 4_000,
    max_chars: 32_000,
};

/// How a level stands. Whatever is not `current` is said to be so, and never
/// filled with another level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphLevelState {
    Current,
    /// Generated, and what it was made from has changed since.
    Stale,
    /// Generated, and what it was made from is not known here.
    Unchecked,
    /// It belongs here and nobody wrote it yet.
    Missing,
    /// This place is told by its members: read them.
    Members,
    /// This node has no such level.
    None,
    /// Its text could not be had here now.
    Unreadable,
}

/// The node asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphLevelNodeVm {
    pub id: String,
    pub kind: String,
    pub title: String,
    /// The `keeper://` link that opens it.
    pub link: String,
}

/// A member, with its own level 0.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphLevelMemberVm {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub text: Option<String>,
    pub state: GraphLevelState,
    /// A model wrote `text`.
    pub generated: bool,
    /// How many files are a variant of it, as a row of `graph.river` says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32")]
    #[ts(optional)]
    pub variants: Option<u32>,
}

/// One page of `graph.level`: the text first, then the members.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphLevelVm {
    pub ok: bool,
    pub domain: String,
    /// The replica's revision the page was read at (its rows counter).
    pub revision: String,
    pub node: GraphLevelNodeVm,
    /// 0, 1 or 2, as asked.
    pub level: u32,
    pub state: GraphLevelState,
    /// The level's text, or this page's piece of it. It never lists the
    /// members.
    pub text: Option<String>,
    /// A model wrote the text.
    pub generated: bool,
    /// One sentence, with every state but `current`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    /// In the order the map lists them, from the page the text ends on.
    pub members: Vec<GraphLevelMemberVm>,
    /// How many members there are, on every page.
    pub count: u32,
    /// The next page's `after`, `None` on the last page.
    pub next: Option<String>,
}

/// A text the map shows of a node: its level 0, or a stone's level 1. Where a
/// level has no text there is none of these.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphNodeTextVm {
    pub text: String,
    /// A model wrote it.
    pub generated: bool,
    /// What it was made from has changed since. Absent when that is not known
    /// here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool")]
    #[ts(optional)]
    pub stale: Option<bool>,
    /// A model wrote it from what people said in a conversation.
    pub conversation: bool,
}

// ── The port ──────────────────────────────────────────────────────────────

/// What reading an entry's text came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryText {
    Text(String),
    /// Its bytes are no text.
    NotText,
    /// It is larger than was asked for; nothing was fetched.
    TooLarge,
    /// Why it could not be had here now.
    Unreadable(String),
}

/// What asking for an entry's whole file came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryFile {
    /// It stands here on this computer, for reading alone, and may be let go of
    /// at any time.
    Here(std::path::PathBuf),
    /// Why it could not be had here now.
    Unreadable(String),
}

/// Reads the text of a drive's files under the rules `files.get` keeps: the
/// files module's, handed to the graph module by the composition root.
pub trait EntryTexts: Send + Sync {
    /// The text of the live file `entry` of `domain` on `server`, when it is
    /// at most `most` bytes.
    fn text(&self, server: &str, domain: &str, entry: &str, most: u64) -> EntryText;

    /// The bytes of the live file `entry`, whatever they are and however many.
    fn file(&self, _server: &str, _domain: &str, _entry: &str) -> EntryFile {
        EntryFile::Unreadable("no files are open in this program".to_owned())
    }
}
