//! What a page's frontmatter says of it, read as OKF 0.3 defines the keys of
//! its sections 4 to 7 and with the fallbacks of section 12.1 for a drive
//! that declares an earlier version or none.
//!
//! Written from the specification's text (`UPSTREAM.md`). A value is given as
//! written and never judged away: an unknown `status` keeps its word, a
//! `stale_after` that is no date is [`StaleAfter::Malformed`], and a check
//! that no longer holds is still in the list, but not [`Facts::is_current`].
//! `syncular/okf-format.vectors.json` pins every rule here, for this reader
//! and for the notes' own (`keeper-core::notes::okf`).

use chrono::{DateTime, NaiveDate, Utc};

use super::config::is_older;
use super::links::{lead, Lead};
use super::yaml::{self, Schema, Value, YamlError};

/// What a page says of itself. An absent key, a null, an empty text and an
/// empty list are the same here: nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// Whether the drive declares no version, or one before 0.3.
    pub older: bool,
    /// `type`: without one a Markdown file is no page of the bundle. This, the
    /// title and the description are, before 0.3, only what YAML 1.1 calls a
    /// string, as the drive's own tools have them.
    pub kind: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// The address of what the page describes.
    pub resource: Option<String>,
    pub tags: Vec<String>,
    pub sources: Vec<Source>,
    pub generated: Option<Generated>,
    /// Every check, in written order; [`Facts::is_current`] says which hold.
    pub verified: Vec<Check>,
    /// The word as written; [`Facts::is_stable`] reads it.
    pub status: Option<String>,
    /// The page that replaces this one: a path, to be read with [`Facts::lead`].
    pub superseded_by: Option<String>,
    /// As written; [`Facts::stale_from`] reads it.
    pub stale_after: Option<String>,
}

/// One entry of `sources`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Source {
    pub id: Option<String>,
    /// A URL, a path to be read with [`Facts::lead`], or a scope in words.
    pub resource: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub usage_count: Option<u64>,
    pub last_modified: Option<String>,
}

/// `generated`: how the present text was made. Empty where the page has the key
/// in a shape nobody can read: then no check is known to be newer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Generated {
    /// Empty when the page names nobody.
    pub by: String,
    /// The text's last change.
    pub at: Option<String>,
}

/// One entry of `verified`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Check {
    pub by: String,
    pub at: Option<String>,
}

impl Check {
    /// Whether a person made it: the scheme `human:` alone says so.
    #[must_use]
    pub fn by_person(&self) -> bool {
        by_person(&self.by)
    }
}

/// Whether `actor` is a person by OKF 0.3 (section 7), which takes every
/// scheme but `human:` for none.
#[must_use]
pub fn by_person(actor: &str) -> bool {
    actor
        .trim()
        .strip_prefix("human:")
        .is_some_and(|id| !id.trim().is_empty())
}

/// From when on a page is to be checked again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StaleAfter {
    At(DateTime<Utc>),
    /// The text, which is no date of RFC 3339: such a page is not fresh.
    Malformed(String),
}

impl StaleAfter {
    #[must_use]
    pub fn read(text: &str) -> StaleAfter {
        instant(text).map_or_else(|| StaleAfter::Malformed(text.to_owned()), StaleAfter::At)
    }
}

/// The instant `text` names: an RFC 3339 date-time, or a date alone, which is
/// the start of that day in UTC. A date-time without an offset names none.
#[must_use]
pub fn instant(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    // chrono reads `2026-9-3` too, which RFC 3339 does not have.
    let date = text.len() == 10
        && text.bytes().enumerate().all(|(at, b)| match at {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        });
    if date {
        let day = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
        return Some(day.and_hms_opt(0, 0, 0)?.and_utc());
    }
    Some(DateTime::parse_from_rfc3339(text).ok()?.to_utc())
}

/// Whether a check made `at` still holds: it is not before the text's last
/// change, `generated.at`, or the page has no `generated` (`None`). A time
/// that is missing or does not parse proves nothing.
#[must_use]
pub fn holds(at: Option<&str>, generated: Option<Option<&str>>) -> bool {
    let Some(at) = at.and_then(instant) else {
        return false;
    };
    match generated {
        None => true,
        Some(changed) => changed
            .and_then(instant)
            .is_some_and(|changed| at >= changed),
    }
}

/// Whether `status` says the page is ready to be used: it is `stable`, or
/// there is none. Another word, known or not, is not `stable`.
#[must_use]
pub fn is_stable(status: Option<&str>) -> bool {
    status.is_none_or(|status| status == "stable")
}

/// The frontmatter `src` as [`Facts::of`] takes it. From 0.3 on a text key is
/// the text it is written with; before, it is what YAML 1.1 makes of it, as
/// the drive's own tools have it.
///
/// # Errors
/// Where `src` is not YAML this reads.
pub fn said(src: &str, version: Option<&str>) -> Result<Value, YamlError> {
    let schema = if is_older(version) {
        Schema::Yaml11
    } else {
        Schema::Text
    };
    yaml::parse_as(src, schema)
}

/// A scalar's text; a null, a blank one and a collection are none.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        value => value.scalar_text().filter(|text| !text.trim().is_empty()),
    }
}

/// A list's items; one item where a list belongs is a list of it, and one that
/// says nothing is none.
fn items(value: Option<&Value>) -> &[Value] {
    match value {
        None | Some(Value::Null) => &[],
        Some(Value::Str(blank)) if blank.trim().is_empty() => &[],
        Some(Value::Map(entries)) if entries.is_empty() => &[],
        Some(Value::List(items)) => items,
        Some(one) => std::slice::from_ref(one),
    }
}

fn source(item: &Value) -> Option<Source> {
    let of = |key: &str| item.get(key).and_then(text);
    // A bare text where an entry belongs can only be its `resource`: keeper
    // has read it so from the start, and dropping it would lose the source.
    if let Value::Str(_) = item {
        return Some(Source {
            resource: text(item)?,
            ..Source::default()
        });
    }
    Some(Source {
        id: of("id"),
        resource: of("resource")?,
        title: of("title"),
        author: of("author"),
        usage_count: of("usage_count").and_then(|count| count.parse().ok()),
        last_modified: of("last_modified"),
    })
}

impl Facts {
    /// What the frontmatter `said` ([`said`]) says in a drive that declares
    /// `version`.
    #[must_use]
    pub fn of(said: &Value, version: Option<&str>) -> Facts {
        let older = is_older(version);
        let of = |key: &str| said.get(key).and_then(text);
        let own = |key: &str| {
            let value = said.get(key)?;
            (!older || value.as_str().is_some()).then(|| text(value))?
        };
        let tags = match said.get("tags") {
            Some(Value::List(items)) => items.iter().filter_map(text).collect(),
            // Commas parted tags before 0.3 and are part of the one tag since.
            Some(one) if older => text(one)
                .iter()
                .flat_map(|tags| tags.split(','))
                .map(|tag| tag.trim().to_owned())
                .filter(|tag| !tag.is_empty())
                .collect(),
            one => one.and_then(text).into_iter().collect(),
        };
        let generated = match items(said.get("generated")) {
            // 0.1 wrote `timestamp` where 0.2 writes `generated.at`.
            [] => of("timestamp").filter(|_| older).map(|at| Generated {
                by: String::new(),
                at: Some(at),
            }),
            [made] => Some(Generated {
                by: made.get("by").and_then(text).unwrap_or_default(),
                at: made.get("at").and_then(text),
            }),
            _ => Some(Generated::default()),
        };
        Facts {
            older,
            kind: own("type"),
            title: own("title"),
            description: own("description"),
            resource: of("resource"),
            tags,
            sources: items(said.get("sources"))
                .iter()
                .filter_map(source)
                .collect(),
            generated,
            verified: items(said.get("verified"))
                .iter()
                .filter_map(|check| {
                    Some(Check {
                        by: check.get("by").and_then(text)?,
                        at: check.get("at").and_then(text),
                    })
                })
                .collect(),
            status: of("status"),
            superseded_by: of("superseded_by"),
            stale_after: of("stale_after"),
        }
    }

    /// Whether `check` still holds for the present text ([`holds`]). Trust is
    /// drawn from such checks alone.
    #[must_use]
    pub fn is_current(&self, check: &Check) -> bool {
        holds(
            check.at.as_deref(),
            self.generated.as_ref().map(|made| made.at.as_deref()),
        )
    }

    /// Whether the page is ready to be used ([`is_stable`]).
    #[must_use]
    pub fn is_stable(&self) -> bool {
        is_stable(self.status.as_deref())
    }

    /// From when on the page is to be checked again; `None` when it says no
    /// such time.
    #[must_use]
    pub fn stale_from(&self) -> Option<StaleAfter> {
        self.stale_after.as_deref().map(StaleAfter::read)
    }

    /// Where the path `value`, written in the file at drive-relative `file`,
    /// leads ([`lead`]).
    #[must_use]
    pub fn lead(&self, file: &str, value: &str) -> Lead {
        lead(file, value, self.older)
    }
}
