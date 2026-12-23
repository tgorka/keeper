//! One OKF document as the drive's tools read it: its frontmatter, its
//! body, and the title and description a listing shows for it.
//!
//! The OKF digest names the parts — a YAML block between `---` lines,
//! `title` and `description` recommended, `index.md` and `log.md` reserved;
//! the fallbacks are the drive's answers over `tests/fixtures/okf/docs.jsonl`.
//! What the frontmatter says by OKF 0.3 is in [`Doc::facts`].

use super::config::is_older;
use super::facts::{self, Facts};
use super::yaml::{self, Schema, Value};

/// The file names OKF reserves: a listing and an update history.
pub const RESERVED: [&str; 2] = ["index.md", "log.md"];

/// A document read from its text.
#[derive(Debug, Clone, PartialEq)]
pub struct Doc {
    /// Drive-relative, `/`-separated.
    pub path: String,
    /// The frontmatter, a mapping; empty without one or when it does not
    /// parse. Its plain scalars are YAML 1.1's in a drive before 0.3 and
    /// 1.2's from there on.
    pub meta: Value,
    /// What the frontmatter says of the page.
    pub facts: Facts,
    /// The text after the frontmatter, the whole text without one.
    pub body: String,
    /// Why the frontmatter could not be read.
    pub error: Option<String>,
}

/// The frontmatter's text and the body, when `text` opens with a `---` line;
/// `Err` when that block is never closed.
pub fn split_frontmatter(text: &str) -> Result<Option<(&str, &str)>, &'static str> {
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return Ok(None);
    };
    let mut at = 0;
    loop {
        let line_end = rest[at..].find('\n').map(|end| at + end);
        let line = &rest[at..line_end.unwrap_or(rest.len())];
        if line.strip_suffix('\r').unwrap_or(line) == "---" {
            let meta = rest[..at].strip_suffix('\n').unwrap_or(&rest[..at]);
            let body = line_end.map_or("", |end| &rest[end + 1..]);
            return Ok(Some((meta, body)));
        }
        match line_end {
            Some(end) => at = end + 1,
            None => return Err("opening --- has no closing ---"),
        }
    }
}

/// Whether the file at `path`, whose frontmatter names the type `kind`, is a
/// page of the bundle (OKF 0.3, section 3.2): a Markdown file that says its
/// type, under no name the format reserves and nowhere hidden.
#[must_use]
pub fn is_page(path: &str, kind: Option<&str>) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    kind.is_some()
        && name.ends_with(".md")
        && !RESERVED.contains(&name)
        && !path.split('/').any(|part| part.starts_with('.'))
}

impl Doc {
    /// Read `text` as the document at `path` of a drive that declares no OKF
    /// version: as [`Doc::read_in`] reads one of 0.2.
    pub fn read(path: &str, text: &str) -> Doc {
        Doc::read_in(path, text, None)
    }

    /// Read `text` as the document at `path` of a drive that declares
    /// `version` ([`declared_version`](super::config::declared_version)).
    pub fn read_in(path: &str, text: &str, version: Option<&str>) -> Doc {
        let empty = Value::Map(Vec::new());
        let nothing = || Facts::of(&Value::Null, version);
        let schema = if is_older(version) {
            Schema::Yaml11
        } else {
            Schema::Core
        };
        match split_frontmatter(text) {
            Ok(None) => Doc {
                path: path.to_owned(),
                meta: empty,
                facts: nothing(),
                body: text.to_owned(),
                error: None,
            },
            Ok(Some((source, body))) => {
                let facts = facts::said(source, version)
                    .map_or_else(|_| nothing(), |said| Facts::of(&said, version));
                let (meta, error) = match yaml::parse_as(source, schema) {
                    Ok(value @ Value::Map(_)) => (value, None),
                    Ok(Value::Null) => (empty, None),
                    Ok(_) => (empty, Some("the frontmatter is not a mapping".to_owned())),
                    Err(error) => (empty, Some(error.to_string())),
                };
                Doc {
                    path: path.to_owned(),
                    meta,
                    facts,
                    body: body.to_owned(),
                    error,
                }
            }
            Err(error) => Doc {
                path: path.to_owned(),
                meta: empty,
                facts: nothing(),
                body: text.to_owned(),
                error: Some(error.to_owned()),
            },
        }
    }

    /// The file's own name.
    pub fn basename(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Whether OKF reserves the file's name.
    pub fn reserved(&self) -> bool {
        RESERVED.contains(&self.basename())
    }

    /// The OKF `type`, when the frontmatter states one as text.
    pub fn kind(&self) -> Option<&str> {
        self.facts.kind.as_deref()
    }

    /// Whether the file is a page of the bundle ([`is_page`]). Its other facts
    /// are given all the same.
    pub fn is_page(&self) -> bool {
        is_page(&self.path, self.kind())
    }

    /// The title: the frontmatter's `title` when it is non-blank text, else
    /// the first line of the body that starts `# `, else the file's stem
    /// with `-` and `_` read as spaces.
    pub fn title(&self) -> String {
        if let Some(title) = &self.facts.title {
            return title.trim().to_owned();
        }
        if let Some(heading) = self.body.lines().find_map(|line| line.strip_prefix("# ")) {
            return heading.trim().to_owned();
        }
        let name = self.basename();
        name.strip_suffix(".md")
            .unwrap_or(name)
            .replace(['-', '_'], " ")
    }

    /// The description: the frontmatter's `description` when it is text,
    /// its whitespace collapsed; else empty.
    pub fn description(&self) -> String {
        self.facts
            .description
            .as_deref()
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    }
}
