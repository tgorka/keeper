//! What a drive leaves out of the search (D-60): the document
//! `drive/search.toml` of its shared configuration.
//!
//! ```toml
//! version = 1
//!
//! [words]                           # not found by their words; a file's name still is
//! exclude = ["files/scans"]
//!
//! [meaning]                         # found by their words, and by no meaning
//! exclude = ["files/code", "tag:life/health"]
//! max_mb = 16                       # a larger file has none
//! ```
//!
//! A line names a folder, by its path in the drive, or a tag. Either stands for
//! all that is below it. What `words` leaves out is left out of `meaning` too.
//! A drive without a document of its own takes the general domain's, and with
//! neither only [`TEMP`] is left out, which no document can put in.
//!
//! It says what is made of a file, never who may read it.
//! `syncular/search.vectors.json` pins every rule here for the server too.

use std::fmt;

use keeper_graph_protocol::tag;
use keeper_paths::names::name_fold;
use toml::{Table, Value};

use crate::connections::is_folder;

/// The key of a drive's document.
pub const SEARCH_KEY: &str = "drive/search.toml";

/// The folders at the top of a drive nothing is ever made of: what lies there
/// is large, passes, and is one device's. The second is what live drives call
/// it until they are reshaped.
pub const TEMP: [&str; 2] = ["temp", "99-temp"];

/// What a line that names a tag begins with.
pub const TAG: &str = "tag:";

/// The megabytes up to which a file has its meaning read, unless the document
/// says otherwise.
pub const DEFAULT_MAX_MB: u32 = 16;

/// The most `max_mb` may be.
pub const MOST_MAX_MB: u32 = 1_024;

/// The most lines a list may have.
pub const MOST_LINES: usize = 256;

/// The longest line, in bytes.
pub const MOST_LINE: usize = 512;

const VERSION: i64 = 1;
const MB: u64 = 1024 * 1024;

/// How much of a file the search has, the least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reach {
    /// Not even its name: it lies under [`TEMP`].
    Nothing,
    /// Its name.
    Name,
    /// Its name and its words.
    Words,
    /// All of it.
    Meaning,
}

/// One line: a folder with all that is in it, or a tag with all below it.
#[derive(Debug, Clone)]
pub struct LeftOut {
    /// As it is written, [`TAG`] included.
    text: String,
    /// What it is compared by: a folder's path as the drive compares names, or
    /// a tag's one form.
    key: String,
    tag: bool,
}

impl PartialEq for LeftOut {
    fn eq(&self, other: &Self) -> bool {
        self.tag == other.tag && self.key == other.key
    }
}

impl Eq for LeftOut {}

impl LeftOut {
    /// The line `text`; `None` when it names neither a folder nor a tag.
    #[must_use]
    pub fn of(text: &str) -> Option<Self> {
        if text.len() > MOST_LINE || text.chars().any(char::is_control) {
            return None;
        }
        if let Some(name) = text.strip_prefix(TAG) {
            let key = tag::normalise(name)?;
            return Some(Self {
                text: format!("{TAG}{key}"),
                key,
                tag: true,
            });
        }
        is_folder(text).then(|| Self {
            text: text.to_owned(),
            key: folded(text),
            tag: false,
        })
    }

    /// The line as the document has it.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The tag it names; `None` for a folder.
    #[must_use]
    pub fn tag(&self) -> Option<&str> {
        self.tag.then_some(self.key.as_str())
    }

    /// Whether the folder `path` or the tag is it, or below it.
    fn holds(&self, tag: bool, key: &str) -> bool {
        self.tag == tag
            && key
                .strip_prefix(self.key.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }
}

fn folded(path: &str) -> String {
    let names: Vec<String> = path.split('/').map(name_fold).collect();
    names.join("/")
}

/// Whether the folder `path` is one of [`TEMP`] or below it.
#[must_use]
pub fn is_temp(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or_default();
    TEMP.contains(&name_fold(first).as_str())
}

/// What a drive's document says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchDoc {
    words: Vec<LeftOut>,
    meaning: Vec<LeftOut>,
    max_mb: u32,
}

impl Default for SearchDoc {
    /// Where no document is: nothing but [`TEMP`] is left out.
    fn default() -> Self {
        Self {
            words: Vec::new(),
            meaning: Vec::new(),
            max_mb: DEFAULT_MAX_MB,
        }
    }
}

/// Why a document is refused whole. It says where, never what stood there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFault {
    Toml,
    Version,
    /// A key this keeper does not know: a misspelt `exclude` must not look as
    /// if it counted.
    Unknown,
    /// `words` or `meaning` is no table, or its `exclude` no list of texts.
    Lists,
    Line,
    TooMany,
    MaxMb,
}

impl fmt::Display for SearchFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Toml => f.write_str("This is not valid TOML."),
            Self::Version => write!(f, "This document must say version = {VERSION}."),
            Self::Unknown => f.write_str(
                "This document holds a key that is not \"exclude\" in [words], or \"exclude\" or \
                 \"max_mb\" in [meaning].",
            ),
            Self::Lists => f.write_str("\"exclude\" must be a list of folders and tags."),
            Self::Line => write!(
                f,
                "Each line must be a folder of the drive, as files/code, or a tag, as \
                 {TAG}life/health."
            ),
            Self::TooMany => write!(f, "A list has more than {MOST_LINES} lines."),
            Self::MaxMb => write!(f, "\"max_mb\" must be a whole number, 1 to {MOST_MAX_MB}."),
        }
    }
}

impl std::error::Error for SearchFault {}

impl SearchDoc {
    /// Reads a document. A line that says nothing new is dropped: one of
    /// [`TEMP`], one that stands twice, and one of `meaning` that `words` has.
    ///
    /// # Errors
    ///
    /// The first thing wrong with it.
    pub fn parse(text: &str) -> Result<Self, SearchFault> {
        if crate::home::too_deep(text) {
            return Err(SearchFault::Toml);
        }
        let doc: Table = toml::from_str(text).map_err(|_| SearchFault::Toml)?;
        if doc.get("version") != Some(&Value::Integer(VERSION)) {
            return Err(SearchFault::Version);
        }
        known(&doc, &["version", "words", "meaning"])?;
        let words = table(&doc, "words")?;
        let meaning = table(&doc, "meaning")?;
        if let Some(words) = words {
            known(words, &["exclude"])?;
        }
        if let Some(meaning) = meaning {
            known(meaning, &["exclude", "max_mb"])?;
        }
        let max_mb = match meaning.and_then(|meaning| meaning.get("max_mb")) {
            None => DEFAULT_MAX_MB,
            Some(Value::Integer(most)) => u32::try_from(*most)
                .ok()
                .filter(|most| (1..=MOST_MAX_MB).contains(most))
                .ok_or(SearchFault::MaxMb)?,
            Some(_) => return Err(SearchFault::MaxMb),
        };
        let words = lines(words, &[])?;
        Ok(Self {
            meaning: lines(meaning, &words)?,
            words,
            max_mb,
        })
    }

    /// The document as it is stored: what [`Self::parse`] reads back.
    #[must_use]
    pub fn render(&self) -> String {
        let list = |lines: &[LeftOut]| {
            let lines = lines
                .iter()
                .map(|line| Value::String(line.text.clone()).to_string());
            format!("[{}]", lines.collect::<Vec<_>>().join(", "))
        };
        format!(
            "version = {VERSION}\n\n\
             # Not found by their words. A file's name still is.\n\
             [words]\nexclude = {}\n\n\
             # Found by their words, and by no meaning. A larger file has none either.\n\
             [meaning]\nexclude = {}\nmax_mb = {}\n",
            list(&self.words),
            list(&self.meaning),
            self.max_mb
        )
    }

    /// Every line with what it leaves: [`Reach::Name`] or [`Reach::Words`].
    pub fn lines(&self) -> impl Iterator<Item = (&LeftOut, Reach)> {
        let words = self.words.iter().map(|line| (line, Reach::Name));
        words.chain(self.meaning.iter().map(|line| (line, Reach::Words)))
    }

    /// The megabytes up to which a file has its meaning read.
    #[must_use]
    pub fn max_mb(&self) -> u32 {
        self.max_mb
    }

    /// Whether a line names a tag.
    #[must_use]
    pub fn has_tags(&self) -> bool {
        self.lines().any(|(line, _)| line.tag)
    }

    /// What is left of a file in the folder `path`; the drive's root is the
    /// empty path. The folder's own description is held to the same, but under
    /// [`TEMP`], whose two folders keep their names.
    #[must_use]
    pub fn folder(&self, path: &str) -> Reach {
        if is_temp(path) {
            return Reach::Nothing;
        }
        self.least(false, &folded(path))
    }

    /// What a line that names just the folder `path` leaves of what is in it,
    /// for who walks down the folders and keeps the least of them.
    #[must_use]
    pub fn just(&self, path: &str) -> Reach {
        if self.words.is_empty() && self.meaning.is_empty() {
            return Reach::Meaning;
        }
        let key = folded(path);
        let least = self
            .lines()
            .filter(|(line, _)| !line.tag && line.key == key)
            .map(|(_, reach)| reach)
            .min();
        least.unwrap_or(Reach::Meaning)
    }

    /// The line that leaves the folder `path` out with one above it, and what it
    /// leaves: of several the one that leaves least.
    #[must_use]
    pub fn above(&self, path: &str) -> Option<(&LeftOut, Reach)> {
        let key = folded(path);
        self.lines()
            .filter(|(line, _)| line.key != key && line.holds(false, &key))
            .min_by_key(|(_, reach)| *reach)
    }

    /// What is left of what has the tag, in its one form.
    #[must_use]
    pub fn tag(&self, tag: &str) -> Reach {
        self.least(true, tag)
    }

    /// What is left of the file at `path`, which has `tags`, each in its one
    /// form, and so many bytes.
    #[must_use]
    pub fn file<'a>(
        &self,
        path: &str,
        tags: impl IntoIterator<Item = &'a str>,
        bytes: u64,
    ) -> Reach {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let tags = tags.into_iter().map(|tag| self.tag(tag)).min();
        self.folder(folder)
            .min(tags.unwrap_or(Reach::Meaning))
            .min(self.size(bytes))
    }

    /// What is left of a file of so many bytes.
    #[must_use]
    pub fn size(&self, bytes: u64) -> Reach {
        match bytes > u64::from(self.max_mb) * MB {
            true => Reach::Words,
            false => Reach::Meaning,
        }
    }

    fn least(&self, tag: bool, key: &str) -> Reach {
        let least = self
            .lines()
            .filter(|(line, _)| line.holds(tag, key))
            .map(|(_, reach)| reach)
            .min();
        least.unwrap_or(Reach::Meaning)
    }

    /// The document with `line` leaving `reach`: in no list where that is
    /// everything. `None` where there is no more room for a line, and for one
    /// of [`TEMP`], which no document changes.
    #[must_use]
    pub fn with(&self, line: LeftOut, reach: Reach) -> Option<Self> {
        if !line.tag && is_temp(&line.key) {
            return None;
        }
        let mut doc = self.clone();
        doc.words.retain(|one| *one != line);
        doc.meaning.retain(|one| *one != line);
        let list = match reach {
            Reach::Meaning => return Some(doc),
            Reach::Words => &mut doc.meaning,
            Reach::Name | Reach::Nothing => &mut doc.words,
        };
        list.push(line);
        (list.len() <= MOST_LINES).then_some(doc)
    }

    /// The document with files of more than `max_mb` megabytes left out of the
    /// meaning; `None` for a number no document may have.
    #[must_use]
    pub fn with_max_mb(&self, max_mb: u32) -> Option<Self> {
        (1..=MOST_MAX_MB).contains(&max_mb).then(|| Self {
            max_mb,
            ..self.clone()
        })
    }
}

/// What a drive goes by, from the text of its own document and of the general
/// domain's, `None` where a domain has none: its own wins whole, and with
/// neither only [`TEMP`] is left out. `None` is a list that cannot be told, and
/// never an empty one: the general document does not stand in for a drive's own
/// that cannot be followed, and one that is there and cannot be read is given
/// as an empty text. Who has gone by a list keeps to it then, and who never has
/// makes nothing for the meaning.
#[must_use]
pub fn chosen(own: Option<&str>, general: Option<&str>) -> Option<SearchDoc> {
    match own.or(general) {
        Some(text) => SearchDoc::parse(text).ok(),
        None => Some(SearchDoc::default()),
    }
}

fn known(table: &Table, keys: &[&str]) -> Result<(), SearchFault> {
    match table.keys().all(|key| keys.contains(&key.as_str())) {
        true => Ok(()),
        false => Err(SearchFault::Unknown),
    }
}

fn table<'a>(doc: &'a Table, key: &str) -> Result<Option<&'a Table>, SearchFault> {
    match doc.get(key) {
        None => Ok(None),
        Some(value) => value.as_table().map(Some).ok_or(SearchFault::Lists),
    }
}

/// The lines of `list`'s `exclude`, without those that `before` has.
fn lines(list: Option<&Table>, before: &[LeftOut]) -> Result<Vec<LeftOut>, SearchFault> {
    let Some(value) = list.and_then(|list| list.get("exclude")) else {
        return Ok(Vec::new());
    };
    let values = value.as_array().ok_or(SearchFault::Lists)?;
    if values.len() > MOST_LINES {
        return Err(SearchFault::TooMany);
    }
    let mut lines: Vec<LeftOut> = Vec::with_capacity(values.len());
    for value in values {
        let text = value.as_str().ok_or(SearchFault::Lists)?;
        let line = LeftOut::of(text).ok_or(SearchFault::Line)?;
        let says = line.tag || !is_temp(&line.key);
        if says && !before.contains(&line) && !lines.contains(&line) {
            lines.push(line);
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> SearchDoc {
        SearchDoc::parse(&format!("version = 1\n{text}")).expect("a document")
    }

    fn line(text: &str) -> LeftOut {
        LeftOut::of(text).expect("a line")
    }

    fn said(doc: &SearchDoc) -> Vec<(&str, Reach)> {
        let lines = doc.lines();
        lines.map(|(line, reach)| (line.text(), reach)).collect()
    }

    const BOTH: &str = "[words]\nexclude = [\"temp\", \"files/Scans\"]\n\
         [meaning]\nexclude = [\"temp\", \"files/code\", \"files/scans\", \"tag:#Life/Health\"]\n\
         max_mb = 4\n";

    #[test]
    fn a_line_stands_for_all_that_is_below_it() {
        let doc = doc(BOTH);
        for (path, reach) in [
            ("", Reach::Meaning),
            ("files", Reach::Meaning),
            ("files/code", Reach::Words),
            ("files/code/keeper/src", Reach::Words),
            ("Files/Code/keeper", Reach::Words),
            ("files/codex", Reach::Meaning),
            ("wiki/files/code", Reach::Meaning),
            ("files/scans/2026", Reach::Name),
        ] {
            assert_eq!(doc.folder(path), reach, "{path}");
        }
        for (tag, reach) in [
            ("life/health", Reach::Words),
            ("life/health/sleep", Reach::Words),
            ("life", Reach::Meaning),
            ("life/healthy", Reach::Meaning),
        ] {
            assert_eq!(doc.tag(tag), reach, "{tag}");
        }
        let above = |path| doc.above(path).map(|(line, reach)| (line.text(), reach));
        assert_eq!(above("files/code"), None, "its own line is not above it");
        assert_eq!(above("files/code/a"), Some(("files/code", Reach::Words)));
        assert_eq!(above("files/scans/a/b"), Some(("files/Scans", Reach::Name)));
        let file = |path, tag, bytes| doc.file(path, [tag], bytes);
        assert_eq!(file("files/a.md", "work", 1), Reach::Meaning);
        assert_eq!(file("files/a.md", "life/health", 1), Reach::Words);
        assert_eq!(file("files/scans/a.md", "life/health", 1), Reach::Name);
        assert_eq!(file("files/a.md", "work", 5 * MB), Reach::Words);
        assert_eq!(file("temp/a.md", "work", 1), Reach::Nothing);
        assert_eq!(doc.file("a.md", [], 1), Reach::Meaning);
        assert_eq!(doc.size(4 * MB), Reach::Meaning);
        assert_eq!(doc.size(4 * MB + 1), Reach::Words);
    }

    /// E02-REQ-22: whatever a document says.
    #[test]
    fn temp_is_never_put_in() {
        for doc in [SearchDoc::default(), doc(""), doc(BOTH)] {
            for path in ["temp", "temp/worktrees/a", "99-temp/b", "Temp"] {
                assert_eq!(doc.folder(path), Reach::Nothing, "{path}");
            }
            assert_eq!(doc.folder("wiki/temp"), Reach::Meaning, "only at the top");
            assert_eq!(doc.folder("temporary"), Reach::Meaning);
            assert_eq!(doc.with(line("temp"), Reach::Meaning), None);
            assert_eq!(doc.with(line("99-temp/a"), Reach::Words), None);
        }
    }

    #[test]
    fn what_says_nothing_new_is_dropped() {
        assert_eq!(
            said(&doc(BOTH)),
            [
                ("files/Scans", Reach::Name),
                ("files/code", Reach::Words),
                ("tag:life/health", Reach::Words),
            ]
        );
    }

    #[test]
    fn a_document_is_written_as_it_is_read() {
        for doc in [SearchDoc::default(), doc(BOTH), {
            let odd = line("files/a \"b\"/ć");
            SearchDoc::default()
                .with(odd, Reach::Name)
                .expect("a document")
        }] {
            assert_eq!(SearchDoc::parse(&doc.render()), Ok(doc.clone()));
        }
    }

    #[test]
    fn a_line_is_changed_in_its_place() {
        let before = doc(BOTH);
        let code = |reach| before.with(line("Files/Code"), reach).expect("a document");
        assert_eq!(code(Reach::Meaning).folder("files/code"), Reach::Meaning);
        assert_eq!(code(Reach::Name).folder("files/code"), Reach::Name);
        assert_eq!(said(&code(Reach::Name)).len(), 3, "it moved");
        assert_eq!(code(Reach::Words).folder("files/code"), Reach::Words);
        assert_eq!(before.with_max_mb(0), None);
        assert_eq!(before.with_max_mb(2).map(|doc| doc.max_mb()), Some(2));
        let mut full = SearchDoc::default();
        for n in 0..MOST_LINES {
            full = full
                .with(line(&format!("a/{n}")), Reach::Words)
                .expect("room");
        }
        assert_eq!(full.with(line("b"), Reach::Words), None);
        assert!(SearchDoc::parse(&full.render()).is_ok());
    }

    #[test]
    fn a_document_that_may_not_be_followed_is_refused_whole() {
        for (text, fault) in [
            ("version = ", SearchFault::Toml),
            ("", SearchFault::Version),
            ("version = 2", SearchFault::Version),
            ("version = 1\nexclude = []", SearchFault::Unknown),
            (
                "version = 1\n[words]\nexclud = [\"a\"]",
                SearchFault::Unknown,
            ),
            ("version = 1\n[words]\nmax_mb = 2", SearchFault::Unknown),
            ("version = 1\nwords = 3", SearchFault::Lists),
            ("version = 1\n[words]\nexclude = \"a\"", SearchFault::Lists),
            ("version = 1\n[words]\nexclude = [1]", SearchFault::Lists),
            (
                "version = 1\n[words]\nexclude = [\"/a\"]",
                SearchFault::Line,
            ),
            (
                "version = 1\n[words]\nexclude = [\"a/../b\"]",
                SearchFault::Line,
            ),
            ("version = 1\n[words]\nexclude = [\"\"]", SearchFault::Line),
            (
                "version = 1\n[words]\nexclude = [\"tag:\"]",
                SearchFault::Line,
            ),
            ("version = 1\n[meaning]\nmax_mb = 0", SearchFault::MaxMb),
            ("version = 1\n[meaning]\nmax_mb = 1025", SearchFault::MaxMb),
            ("version = 1\n[meaning]\nmax_mb = 1.5", SearchFault::MaxMb),
        ] {
            assert_eq!(SearchDoc::parse(text), Err(fault), "{text}");
            assert!(!fault.to_string().is_empty());
        }
        let many = "\"a\",".repeat(MOST_LINES + 1);
        let many = format!("version = 1\n[words]\nexclude = [{many}]");
        assert_eq!(SearchDoc::parse(&many), Err(SearchFault::TooMany));
        let deep = format!("version = 1\nwords = {}", "[".repeat(200));
        assert_eq!(SearchDoc::parse(&deep), Err(SearchFault::Toml));
    }
}
