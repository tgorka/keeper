//! `_drive.toml`'s rules that hold without Matrix: grammar version, closed key
//! sets, `local_only`, and `[integrity]`. Owner and readers stay in
//! `keeper-core` (`agents::drive::parse`), which calls these functions.
//!
//! A glob of the form `<folder>/**` matches what lies inside the folder, never
//! the folder itself: `70-comms/**` is read as the prefix `70-comms/`, as
//! `keeper-ported::okf::matcher` reads it, so the zone's own folder is an
//! ordinary area (`comms`) while every entry under it is outside content
//! (story 117.1, Ambiguity 9).

use crate::names::fold;

/// The grammar this build reads.
pub const GRAMMAR_VERSION: i64 = 1;

/// Drive-relative globs whose files are `untrusted` whoever wrote them, when
/// the file has no `[integrity]` table: what arrives from outside the drive's
/// readers (an inbox, messages, recordings of other people). Today's folder
/// names first, then those of a reshaped drive. For a file in one of
/// [`INBOX_ZONES`] a reader may ask [`crate::outside`] who wrote it.
pub const DEFAULT_UNTRUSTED: [&str; 7] = [
    "00-inbox/**",
    "70-comms/**",
    "recordings/**",
    "inbox/**",
    "messages/chats/**",
    "messages/contacts/**",
    "messages/archive/**",
];

/// The inbox under its two names, one zone until every drive is reshaped.
pub const INBOX_ZONES: [&str; 2] = ["00-inbox/**", "inbox/**"];

/// Whether a folder called `name` at a drive's top is its inbox, under either
/// name and by its fold as the drive compares names.
#[must_use]
pub fn is_an_inbox(name: &str) -> bool {
    let name = crate::names::fold(name);
    INBOX_ZONES
        .iter()
        .any(|zone| zone.strip_suffix("/**") == Some(name.as_str()))
}

/// The closed set of top-level keys in `_drive.toml`.
pub const ROOT_KEYS: [&str; 8] = [
    "version",
    "id",
    "title",
    "principal",
    "owner",
    "readers",
    "local_only",
    "integrity",
];

/// The closed set of keys in `_drive.toml`'s `[integrity]` table.
pub const INTEGRITY_KEYS: [&str; 1] = ["untrusted"];

/// Why a `_drive.toml` cannot be read. Each is the sentence the zone shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DriveFileRefusal {
    #[error("_drive.toml is not valid TOML: {0}")]
    Syntax(String),
    #[error("_drive.toml has `{key}`, which is not one of its keys.")]
    UnknownKey { key: String },
    #[error("_drive.toml's [integrity] has `{key}`, which is not one of its keys.")]
    UnknownIntegrityKey { key: String },
    #[error("_drive.toml needs `{key}`.")]
    Missing { key: &'static str },
    #[error("`{key}` in _drive.toml must be {expected}, not {found}.")]
    WrongType {
        key: &'static str,
        expected: &'static str,
        found: &'static str,
    },
    #[error(
        "This _drive.toml was written by a newer keeper (version {version}); this keeper reads version {GRAMMAR_VERSION}."
    )]
    NewerVersion { version: i64 },
    #[error("`version` in _drive.toml is {version}; the first version is 1.")]
    BadVersion { version: i64 },
    #[error("`untrusted` holds \"{pattern}\", which is not a glob pattern: {reason}")]
    BadGlob { pattern: String, reason: String },
}

/// The file's two rules, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveRules {
    pub local_only: bool,
    pub untrusted: Vec<String>,
}

impl DriveRules {
    /// The drive's untrusted globs: configured patterns union [`DEFAULT_UNTRUSTED`].
    pub fn untrusted_globs(&self) -> Vec<String> {
        untrusted_globs(&self.untrusted)
    }
}

/// Parse `_drive.toml` in key order and refuse any unknown top-level key.
pub fn table(text: &str) -> Result<toml::Table, DriveFileRefusal> {
    let table: toml::Table = key_order::from_str(text)
        .map_err(|error| DriveFileRefusal::Syntax(first_line(error.message())))?;
    if let Some(key) = table.keys().find(|key| !ROOT_KEYS.contains(&key.as_str())) {
        return Err(DriveFileRefusal::UnknownKey { key: key.clone() });
    }
    Ok(table)
}

/// Read and validate `version`.
pub fn version(table: &toml::Table) -> Result<i64, DriveFileRefusal> {
    match required(table, "version")? {
        toml::Value::Integer(version) if *version > GRAMMAR_VERSION => {
            Err(DriveFileRefusal::NewerVersion { version: *version })
        }
        toml::Value::Integer(version) if *version < 1 => {
            Err(DriveFileRefusal::BadVersion { version: *version })
        }
        toml::Value::Integer(version) => Ok(*version),
        other => Err(wrong("version", "a whole number", other)),
    }
}

/// Read `local_only`, defaulting to `false` when absent.
pub fn local_only(table: &toml::Table) -> Result<bool, DriveFileRefusal> {
    match table.get("local_only") {
        None => Ok(false),
        Some(toml::Value::Boolean(on)) => Ok(*on),
        Some(other) => Err(wrong("local_only", "true or false", other)),
    }
}

/// Read `[integrity].untrusted`, defaulting to [`DEFAULT_UNTRUSTED`] when
/// `[integrity]` is absent and to an empty list when `[integrity]` is present
/// without `untrusted`.
pub fn untrusted(table: &toml::Table) -> Result<Vec<String>, DriveFileRefusal> {
    let integrity = match table.get("integrity") {
        None => {
            return Ok(DEFAULT_UNTRUSTED
                .iter()
                .map(|glob| (*glob).to_owned())
                .collect());
        }
        Some(toml::Value::Table(integrity)) => integrity,
        Some(other) => return Err(wrong("integrity", "a table, [integrity]", other)),
    };
    if let Some(key) = integrity
        .keys()
        .find(|key| !INTEGRITY_KEYS.contains(&key.as_str()))
    {
        return Err(DriveFileRefusal::UnknownIntegrityKey { key: key.clone() });
    }
    let items = match integrity.get("untrusted") {
        None => return Ok(Vec::new()),
        Some(toml::Value::Array(items)) => items,
        Some(other) => return Err(wrong("untrusted", "a list of glob patterns", other)),
    };
    items
        .iter()
        .map(|item| {
            let toml::Value::String(pattern) = item else {
                return Err(wrong("untrusted", "a list of glob patterns", item));
            };
            globset::Glob::new(pattern).map_err(|error| DriveFileRefusal::BadGlob {
                pattern: pattern.clone(),
                reason: error.kind().to_string(),
            })?;
            Ok(pattern.clone())
        })
        .collect()
}

/// Look up a required key in a `_drive.toml` table.
pub fn required<'t>(
    table: &'t toml::Table,
    key: &'static str,
) -> Result<&'t toml::Value, DriveFileRefusal> {
    table.get(key).ok_or(DriveFileRefusal::Missing { key })
}

/// Build a [`DriveFileRefusal::WrongType`] naming `found`'s TOML type.
pub fn wrong(key: &'static str, expected: &'static str, found: &toml::Value) -> DriveFileRefusal {
    DriveFileRefusal::WrongType {
        key,
        expected,
        found: describe(found),
    }
}

/// Read `_drive.toml`'s Matrix-free rules: grammar, `local_only`, and `[integrity]`.
pub fn read(text: &str) -> Result<DriveRules, DriveFileRefusal> {
    let table = table(text)?;
    version(&table)?;
    let local_only = local_only(&table)?;
    let untrusted = untrusted(&table)?;
    Ok(DriveRules {
        local_only,
        untrusted,
    })
}

/// The union of the drive's configured list and [`DEFAULT_UNTRUSTED`],
/// configured first in its order, then each default not already in it. Used as
/// the trust rule by the import; `untrusted()` alone is never the trust rule,
/// because a present `[integrity]` with no `untrusted` key or an empty list
/// reads as no globs, while the agents' runtime treats the defaults as outside
/// content.
pub fn untrusted_globs(configured: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(configured.len() + DEFAULT_UNTRUSTED.len());
    for glob in configured {
        if !out.iter().any(|seen| seen == glob) {
            out.push(glob.clone());
        }
    }
    for default in DEFAULT_UNTRUSTED {
        if !out.iter().any(|seen| seen == default) {
            out.push(default.to_owned());
        }
    }
    out
}

/// Whether the drive-relative path `rel` is outside content under `globs`
/// (the drive's [`untrusted_globs`]), read exactly as
/// `keeper-ported::okf::matcher::matches` reads a pattern (the drive's tools'
/// rule; this crate links no `keeper-ported`): `<folder>/**` and `<folder>/`
/// are literal prefixes, so the folder itself is not inside them; a pattern
/// with no `*` or `?` is the whole path; one with a wildcard and a `/` is
/// matched against the whole path, one without a `/` against the file name.
/// `*` is any run of characters, `/` included, `?` one character, and every
/// other character — `[`, `]`, `{`, `}`, `,` and `\` too — is literal.
///
/// Before any glob, and whatever `globs` are, a saved panel is outside content
/// by its own name ([`is_a_saved_panel`]).
#[must_use]
pub fn is_untrusted(globs: &[String], rel: &str) -> bool {
    if is_a_saved_panel(rel) {
        return true;
    }
    globs.iter().any(|pattern| {
        if let Some(prefix) = pattern.strip_suffix("**").filter(|p| p.ends_with('/')) {
            return rel.starts_with(prefix);
        }
        if pattern.ends_with('/') {
            return rel.starts_with(pattern.as_str());
        }
        if !pattern.contains(['*', '?']) {
            return rel == pattern;
        }
        let subject = if pattern.contains('/') {
            rel
        } else {
            rel.rsplit('/').next().unwrap_or(rel)
        };
        wildcard(pattern.as_bytes(), subject.as_bytes())
    })
}

/// Whether the file at `rel` is a saved panel's: `<name>.panel.json`, the
/// page `<name>.panel.md`, or a copy of either, whatever keeper, a connection or
/// a person put after `.panel`. Its own name alone tells, by its fold: it ends in
/// `.json` or `.md`, and holds `.panel` before a character that is no ASCII letter
/// or digit. A person saved it and an agent wrote what is in it, so the author of
/// the file says nothing of its text. [`is_untrusted`] asks this itself; it is
/// for whoever has a name and no globs.
#[must_use]
pub fn is_a_saved_panel(rel: &str) -> bool {
    let name = fold(rel.rsplit('/').next().unwrap_or(rel));
    let ends = [".json", ".md"].iter().any(|end| name.ends_with(end));
    ends && name.match_indices(".panel").any(|(at, word)| {
        let next = name[at + word.len()..].chars().next();
        next.is_some_and(|c| !c.is_ascii_alphanumeric())
    })
}

/// Whether the drive-relative path `rel` lies in one of the zones every drive
/// has ([`DEFAULT_UNTRUSTED`]), its folders' names compared as the drive
/// compares names, by their fold: `Inbox/` is `inbox/`. A glob is read
/// literally ([`is_untrusted`]) and would pass over it.
#[must_use]
pub fn in_a_zone(rel: &str) -> bool {
    DEFAULT_UNTRUSTED.iter().any(|zone| {
        let mut names = rel.split('/');
        zone.split('/').all(|part| match names.next() {
            Some(name) => part == "**" || fold(name) == fold(part),
            None => false,
        })
    })
}

/// `*` and `?` over bytes, every other byte literal; `?` takes one
/// character, which is one UTF-8 sequence (`keeper-ported::okf::matcher`'s).
fn wildcard(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
                continue;
            }
            Some(b'?') => {
                p += 1;
                t += char_len(text[t]);
                continue;
            }
            Some(&c) if c == text[t] => {
                p += 1;
                t += 1;
                continue;
            }
            _ => {}
        }
        match star {
            Some((sp, st)) => {
                let st = st + char_len(text[st]);
                star = Some((sp, st));
                p = sp + 1;
                t = st;
            }
            None => return false,
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

/// The length of the UTF-8 sequence `first` starts.
fn char_len(first: u8) -> usize {
    match first {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

fn describe(value: &toml::Value) -> &'static str {
    match value {
        toml::Value::String(_) => "text",
        toml::Value::Integer(_) => "a whole number",
        toml::Value::Float(_) => "a decimal number",
        toml::Value::Boolean(_) => "a boolean",
        toml::Value::Datetime(_) => "a date",
        toml::Value::Array(_) => "a list",
        toml::Value::Table(_) => "a table",
    }
}

fn first_line(message: &str) -> String {
    message
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(message)
        .trim()
        .to_owned()
}

/// The same key-order reading as keeper-core's `toml_order` (R170), so the
/// first refusal is the same.
mod key_order {
    use serde::Deserialize;
    use toml::de::{DeTable, DeValue, Deserializer};

    pub fn from_str<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, toml::de::Error> {
        let mut root = DeTable::parse(text)?;
        sort_table(root.get_mut());
        T::deserialize(Deserializer::from(root)).map_err(|mut error| {
            error.set_input(Some(text));
            error
        })
    }

    fn sort_table(table: &mut DeTable<'_>) {
        let mut entries: Vec<_> = std::mem::take(table).into_iter().collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, value) in &mut entries {
            sort_value(value.get_mut());
        }
        *table = entries.into_iter().collect();
    }

    fn sort_value(value: &mut DeValue<'_>) {
        match value {
            DeValue::Table(table) => sort_table(table),
            DeValue::Array(items) => {
                for item in items.iter_mut() {
                    sort_value(item.get_mut());
                }
            }
            _ => {}
        }
    }
}
