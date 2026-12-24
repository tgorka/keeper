//! What an export needs of the format, handed in by the composition root
//! ([`GraphModule::exporting`](crate::module::GraphModule::exporting)): this
//! crate links no reader and no writer of OKF, whose files are `keeper-ported`'s
//! (as with [`DocumentReader`](crate::ui::DocumentReader)). Values are JSON.

use serde_json::Value;

/// One key of a page's frontmatter.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub name: String,
    pub value: Value,
    /// The same with every value as the text it was written with, where it stood
    /// in a file: it has the digits of a number.
    pub as_written: Option<Value>,
}

impl Key {
    #[must_use]
    pub fn new(name: impl Into<String>, value: impl Into<Value>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            as_written: None,
        }
    }
}

/// What the text of a page says of itself, by the version its drive declares.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    /// Its keys, in their order.
    pub keys: Vec<Key>,
    /// Those of OKF, as its reader reads them.
    pub kind: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub resource: Option<String>,
    pub tags: Vec<String>,
    pub status: Option<String>,
    pub superseded_by: Option<String>,
    pub stale_after: Option<String>,
    /// When the text changed last; `Some(None)`: the page says that it did, and
    /// not when.
    pub changed: Option<Option<String>>,
    /// The title a reader gives the page: its own, its heading or its name.
    pub called: String,
    /// Where the text after the block starts: at 0 without one, and where there
    /// is one nobody can read.
    pub body: usize,
    /// It has a block nobody can read.
    pub broken: bool,
}

/// What a bundle says of itself at its root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub title: String,
    pub description: Option<String>,
    /// What it does not hold, in a few words.
    pub left_out: Option<String>,
}

/// One line of a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub title: String,
    pub link: String,
    pub description: Option<String>,
}

/// One change of a page, for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// The page was made then.
    pub made: bool,
    pub title: String,
    pub link: String,
}

/// OKF, as an export reads and writes it.
pub trait Okf: Send + Sync {
    /// What `text`, the file at drive-relative `path` of a drive that declares
    /// `version`, says of itself.
    fn block(&self, path: &str, text: &str, version: Option<&str>) -> Block;
    /// Whether `version` is read by the rules before 0.3.
    fn is_older(&self, version: Option<&str>) -> bool;
    /// The files the path `value`, written in `file`, may name, the first that
    /// is there being it; none where it leads out, or nowhere.
    fn leads(&self, file: &str, value: &str, older: bool) -> Vec<String>;
    /// Whether an actor is a person.
    fn is_person(&self, actor: &str) -> bool;
    /// Whether a check made `at` holds for a text `changed` then ([`Block::changed`]).
    fn holds(&self, at: Option<&str>, changed: Option<Option<&str>>) -> bool;
    /// A page: `keys`, the first of two of one name, and `body` as it is.
    fn page(&self, keys: &[Key], body: &str) -> String;
    /// A folder's listing; only the root's has a `head`.
    fn index(&self, head: Option<&Head>, sections: &[(&str, Vec<Line>)]) -> String;
    /// The log of a bundle; `None` without a day.
    fn log(&self, days: &[(String, Vec<Changed>)]) -> Option<String>;
    /// `path` as a link or a path field writes it.
    fn reference(&self, path: &str) -> String;
    /// The day of a time in ms since 1970.
    fn day(&self, ms: i64) -> Option<String>;
    /// That time as a timestamp.
    fn time(&self, ms: i64) -> Option<String>;
}
