//! A drive's connections: the documents `connections/<name>.toml` of its
//! shared configuration, when a run of one is due, and what a document says of
//! the files under its folder.
//!
//! A connection keeps a copy of something outside in one folder of the drive.
//! The document says what, how often, and which one machine (the runner)
//! brings it. The server, the runner's commands and the window all read it by
//! these functions; `syncular/connections.vectors.json` pins every one of them
//! for the TypeScript side too.
//!
//! Nothing here holds a secret: `secret` is a reference to one, and a value
//! that looks like a credential is refused under any key. A refusal names the
//! key and never repeats what stood there.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use crate::credential::credential_shaped;

/// The configuration key a connection's document stands under is this, its
/// name and [`SUFFIX`].
pub const PREFIX: &str = "connections/";
/// See [`PREFIX`].
pub const SUFFIX: &str = ".toml";
/// The kind of a run's job.
pub const JOB_KIND: &str = "connection.sync";
/// What a runner declares, so that a run placed on `node:connection` may be
/// its to take.
pub const CAPABILITY: &str = "connection";
/// How long a run is the runner's before it must be renewed.
pub const LEASE_MS: u64 = 360_000;
/// How often one run is tried before it is given up.
pub const MAX_ATTEMPTS: u32 = 3;

/// The codes a run may fail with, and whether the same run is tried again.
pub const FAILURES: [(&str, bool); 5] = [
    ("connection.sync.signed_out", false),
    ("connection.sync.document_refused", false),
    ("connection.sync.target_missing", false),
    ("connection.sync.drive_refused", false),
    ("connection.sync.source_unavailable", true),
];

/// Every key a document may hold, in the order they are judged.
pub const KEYS: [&str; 12] = [
    "version",
    "provider",
    "account",
    "secret",
    "include",
    "branch",
    "direction",
    "every",
    "runner",
    "target",
    "keep_days",
    "trusted",
];

/// What a refusal names when the text is no document at all.
pub const DOCUMENT: &str = "document";
/// What a refusal names when the connection's own name is at fault.
pub const NAME: &str = "name";

/// The drive a connection's target is in, where a domain has several.
pub const MAIN_DRIVE: &str = "main";

/// Shapes of a credential beside the settings contract's
/// ([`crate::credential::PATTERNS`]): those of the providers and of the place
/// the secrets are kept in. Every pattern reads the same in ECMAScript.
pub const PATTERNS: &[(&str, &str)] = &[
    ("github_token", r"\bgh[pousr]_[A-Za-z0-9]{16,}"),
    ("onepassword_token", r"\bops_[A-Za-z0-9+/=_\-]{16,}"),
    ("google_token", r"\bya29\.[A-Za-z0-9_\-]{16,}"),
    ("google_refresh_token", r"\b1//[A-Za-z0-9_\-]{20,}"),
    ("google_client_secret", r"\bGOCSPX-[A-Za-z0-9_\-]{16,}"),
    ("omi_key", r"\bomi_(?:mcp|dev)_[A-Za-z0-9]{16,}"),
];

#[allow(clippy::expect_used)]
static COMPILED: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    PATTERNS
        .iter()
        .map(|&(_, pattern)| {
            Regex::new(pattern).expect("compiled-in credential pattern must be a valid regex")
        })
        .collect()
});

const VERSION: i64 = 1;
const NAME_MAX: usize = 32;
const ACCOUNT_MAX_CHARS: usize = 64;
const SECRET_MAX: usize = 256;
const INCLUDE_MAX: usize = 500;
const INCLUDE_LINE_MAX: usize = 512;
const TARGET_MAX: usize = 1_024;
const KEEP_DAYS_MAX: i64 = 3_650;
/// What `keep_days` is for a GitHub connection that does not say: GitHub has
/// the history itself.
const GITHUB_KEEP_DAYS: u32 = 7;

/// A document that was refused, or a name, by the key that is at fault. Its
/// text never repeats a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refused {
    /// One of [`KEYS`], [`DOCUMENT`], [`NAME`], or the unknown key itself.
    pub key: String,
    /// One line for a person.
    pub sentence: &'static str,
}

impl Refused {
    fn of(key: &str, sentence: &'static str) -> Self {
        Self {
            key: key.to_owned(),
            sentence,
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.sentence)
    }
}

impl std::error::Error for Refused {}

/// Where a connection reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Github,
    Google,
    Omi,
}

impl Provider {
    /// Whether an edit may go back there. Where it may, its runner keeps both
    /// texts of a file that was changed on two sides (D-95).
    #[must_use]
    pub const fn goes_both_ways(self) -> bool {
        matches!(self, Self::Google)
    }
}

/// Which way changes travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    In,
    Both,
}

/// How often a connection runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Every {
    #[serde(rename = "15m")]
    Quarter,
    #[serde(rename = "1h")]
    Hour,
    #[serde(rename = "1d")]
    Day,
    #[serde(rename = "manual")]
    Manual,
}

impl Every {
    /// The time between the end of a run and the next one; `None` when only a
    /// person starts it.
    #[must_use]
    pub const fn ms(self) -> Option<u64> {
        match self {
            Self::Quarter => Some(15 * 60 * 1_000),
            Self::Hour => Some(60 * 60 * 1_000),
            Self::Day => Some(24 * 60 * 60 * 1_000),
            Self::Manual => None,
        }
    }
}

/// A connection's document, with what it leaves out filled in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Document {
    pub version: u32,
    pub provider: Provider,
    /// A label for people, never a sign-in.
    pub account: String,
    /// `op://<vault>/<item>`; `None`: the provider's token comes from a broker,
    /// as GitHub's always does.
    pub secret: Option<String>,
    pub include: Vec<String>,
    /// GitHub's alone: `default` stands for each repository's own main branch.
    pub branch: Option<String>,
    pub direction: Direction,
    pub every: Every,
    /// The one machine that runs it.
    pub runner: String,
    /// The folder of the drive that follows the source.
    pub target: String,
    /// How many days a replaced version stays that the runner brought; `Some(0)`
    /// keeps all, `None` leaves it to the drive's own rule.
    pub keep_days: Option<u32>,
    /// Whether what arrives counts as the drive's own content.
    pub trusted: bool,
}

/// The configuration key of the connection `name`.
#[must_use]
pub fn key_of(name: &str) -> String {
    format!("{PREFIX}{name}{SUFFIX}")
}

/// The name in a connection's configuration key; `None` for any other key.
#[must_use]
pub fn name_of(key: &str) -> Option<&str> {
    key.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)
}

/// The drive of a domain that its connections' targets are in: the only one of
/// `drives`, which leave out the log's, or [`MAIN_DRIVE`] of several.
#[must_use]
pub fn drive_of<'a>(drives: &[&'a str]) -> Option<&'a str> {
    match drives {
        [only] => Some(only),
        several => several.iter().find(|name| **name == MAIN_DRIVE).copied(),
    }
}

/// Every shape a credential has, as patterns that read the same in ECMAScript:
/// a window goes by them before it sends what a person typed.
pub fn shapes() -> impl Iterator<Item = &'static str> {
    crate::credential::PATTERNS
        .iter()
        .chain(PATTERNS)
        .map(|&(_, pattern)| pattern)
}

/// Whether `text` names a connection or a runner: `[a-z][a-z0-9-]{0,31}`.
#[must_use]
pub fn is_name(text: &str) -> bool {
    text.len() <= NAME_MAX
        && text.starts_with(|c: char| c.is_ascii_lowercase())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Read the document `text` of the connection `name`.
///
/// Judged in one order, so both sides name the same key: the name, the text,
/// the keys the contract does not know (the first in byte order), then
/// [`KEYS`] one by one.
pub fn parse(name: &str, text: &str) -> Result<Document, Refused> {
    if !is_name(name) {
        return Err(Refused::of(
            NAME,
            "a connection's name is a lowercase word of at most 32 characters",
        ));
    }
    if crate::home::too_deep(text) {
        return Err(Refused::of(DOCUMENT, "it nests too deep to be read"));
    }
    let doc: Table =
        toml::from_str(text).map_err(|_| Refused::of(DOCUMENT, "it is not a TOML document"))?;
    if let Some(unknown) = doc.keys().filter(|key| !KEYS.contains(&key.as_str())).min() {
        // A refusal is shown to people: a secret put where a key stands is not.
        if is_credential(unknown) {
            return Err(Refused::of(DOCUMENT, "a key of it looks like a credential"));
        }
        return Err(Refused::of(unknown, "a connection has no such key"));
    }
    if let Some(key) = KEYS
        .iter()
        .find(|key| doc.get(**key).is_some_and(looks_like_a_credential))
    {
        return Err(Refused::of(
            key,
            "it looks like a credential; name where the secret is kept instead",
        ));
    }

    if doc.get("version") != Some(&Value::Integer(VERSION)) {
        return Err(Refused::of("version", "it must be 1"));
    }
    let provider = match word(&doc, "provider")? {
        Some("github") => Provider::Github,
        Some("google") => Provider::Google,
        Some("omi") => Provider::Omi,
        _ => {
            return Err(Refused::of(
                "provider",
                "it must be \"github\", \"google\" or \"omi\"",
            ))
        }
    };
    let account = word(&doc, "account")?
        .filter(|label| {
            !label.trim().is_empty()
                && label.chars().count() <= ACCOUNT_MAX_CHARS
                && !label.chars().any(char::is_control)
        })
        .ok_or_else(|| Refused::of("account", "it must be a label of 1 to 64 characters"))?;
    let secret = word(&doc, "secret")?;
    if secret.is_some_and(|secret| !is_reference(secret)) {
        return Err(Refused::of(
            "secret",
            "it must be a reference, op://<vault>/<item>, never the secret",
        ));
    }
    if secret.is_some() && provider == Provider::Github {
        // The runner's place for secrets holds other drives' sign-ins too: a
        // document that could name one would read another domain's repositories.
        return Err(Refused::of(
            "secret",
            "a GitHub connection has none; its runner has a sign-in of its own",
        ));
    }
    let include = include(&doc, provider)?;
    let branch = match (provider, word(&doc, "branch")?) {
        (Provider::Github, None) => Some("default"),
        (Provider::Github, Some(branch)) if is_branch(branch) => Some(branch),
        (Provider::Github, Some(_)) => {
            return Err(Refused::of("branch", "it is no name of a branch"))
        }
        (_, None) => None,
        (_, Some(_)) => {
            return Err(Refused::of("branch", "only a GitHub connection has one"));
        }
    };
    let direction = match (word(&doc, "direction")?, provider) {
        (None | Some("in"), _) => Direction::In,
        (Some("both"), provider) if provider.goes_both_ways() => Direction::Both,
        (Some("both"), _) => {
            return Err(Refused::of("direction", "this provider is only read"));
        }
        _ => return Err(Refused::of("direction", "it must be \"in\" or \"both\"")),
    };
    let every = match word(&doc, "every")? {
        None | Some("1d") => Every::Day,
        Some("1h") => Every::Hour,
        Some("15m") => Every::Quarter,
        Some("manual") => Every::Manual,
        _ => {
            return Err(Refused::of(
                "every",
                "it must be \"15m\", \"1h\", \"1d\" or \"manual\"",
            ))
        }
    };
    let runner = word(&doc, "runner")?
        .filter(|runner| is_name(runner))
        .ok_or_else(|| {
            Refused::of(
                "runner",
                "it must be one machine's name, a lowercase word of at most 32 characters",
            )
        })?;
    let target = word(&doc, "target")?
        .filter(|target| is_folder(target))
        .ok_or_else(|| Refused::of("target", "it must be a folder of the drive"))?;
    let keep_days = match doc.get("keep_days") {
        None if provider == Provider::Github => Some(GITHUB_KEEP_DAYS),
        None => None,
        Some(Value::Integer(days)) if (0..=KEEP_DAYS_MAX).contains(days) => {
            Some(u32::try_from(*days).unwrap_or_default())
        }
        Some(_) => {
            return Err(Refused::of(
                "keep_days",
                "it must be a whole number, 0 to 3650",
            ))
        }
    };
    let trusted = match doc.get("trusted") {
        None => false,
        Some(Value::Boolean(trusted)) => *trusted,
        Some(_) => return Err(Refused::of("trusted", "it must be true or false")),
    };
    Ok(Document {
        version: 1,
        provider,
        account: account.to_owned(),
        secret: secret.map(str::to_owned),
        include,
        branch: branch.map(str::to_owned),
        direction,
        every,
        runner: runner.to_owned(),
        target: target.to_owned(),
        keep_days,
        trusted,
    })
}

/// Read the document a writer would store under `name`, beside the ones the
/// drive has: refused too when one of them already follows into its target.
pub fn check<'a>(
    name: &str,
    text: &str,
    others: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<Document, Refused> {
    let document = parse(name, text)?;
    let taken = others
        .into_iter()
        .filter(|(other, _)| *other != name)
        .filter_map(|(other, text)| parse(other, text).ok())
        .any(|other| same_folder(&other.target, &document.target));
    if taken {
        return Err(second_target());
    }
    Ok(document)
}

/// Every connection of a drive, by name. The server refuses a second document
/// with one target; where two stand all the same, the first by name keeps it
/// and the others are refused, so no two runs write one folder.
#[must_use]
pub fn read_all<'a>(
    documents: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> BTreeMap<String, Result<Document, Refused>> {
    let sorted: BTreeMap<&str, &str> = documents.into_iter().collect();
    let mut targets: Vec<String> = Vec::new();
    sorted
        .into_iter()
        .map(|(name, text)| {
            let read = parse(name, text).and_then(|document| {
                if targets.iter().any(|t| same_folder(t, &document.target)) {
                    return Err(second_target());
                }
                targets.push(document.target.clone());
                Ok(document)
            });
            (name.to_owned(), read)
        })
        .collect()
}

fn second_target() -> Refused {
    Refused::of("target", "another connection already writes this folder")
}

/// How long a replaced version of the file at `path` stays that a connection's
/// runner brought. For what anybody else wrote there these days can only add to
/// the drive's own (D-76, `keeper_files_api::retention`). It is what the
/// connection whose folder holds it says, the deepest folder's when several
/// do. `None`: no connection says, so the drive's own rule holds. `Some(0)`
/// keeps every version.
#[must_use]
pub fn keep_days<'a>(documents: impl IntoIterator<Item = &'a Document>, path: &str) -> Option<u32> {
    documents
        .into_iter()
        .filter_map(|document| Some((inside(&document.target, path)?, document.keep_days)))
        .max_by_key(|(depth, _)| *depth)
        .and_then(|(_, days)| days)
}

/// Whether the file at `path` is outside content because a connection the
/// owner does not trust brought its folder.
#[must_use]
pub fn untrusted<'a>(documents: impl IntoIterator<Item = &'a Document>, path: &str) -> bool {
    documents
        .into_iter()
        .any(|document| !document.trusted && inside(&document.target, path).is_some())
}

/// How deep `target` lies when `path` is that folder or stands below it.
/// Names are compared as the drive compares them, whatever their case.
fn inside(target: &str, path: &str) -> Option<usize> {
    let mut path = path.split('/');
    let mut depth = 0;
    for name in target.split('/') {
        if keeper_paths::names::name_fold(path.next()?) != keeper_paths::names::name_fold(name) {
            return None;
        }
        depth += 1;
    }
    Some(depth)
}

/// Where `path` lies below the folder `target`; `None` where it does not.
#[must_use]
pub fn below<'p>(target: &str, path: &'p str) -> Option<&'p str> {
    (0..inside(target, path)?).try_fold(path, |rest, _| Some(rest.split_once('/')?.1))
}

/// The folders below which a runner may keep both texts of a conflict, by a
/// domain's `documents`, each with its key.
#[must_use]
pub fn both_ways(documents: &[(String, String)]) -> Vec<String> {
    targets(documents, true)
}

/// Those whose source is only read: whatever its runner brings there is a file of
/// the source's own, whatever its name.
#[must_use]
pub fn one_way(documents: &[(String, String)]) -> Vec<String> {
    targets(documents, false)
}

fn targets(documents: &[(String, String)], both: bool) -> Vec<String> {
    let named = documents
        .iter()
        .filter_map(|(key, text)| Some((name_of(key)?, text.as_str())));
    let read = read_all(named).into_values().flatten();
    read.filter(|document| document.provider.goes_both_ways() == both)
        .map(|document| document.target)
        .collect()
}

/// Which of a conflict's two texts a person keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Keep {
    /// The drive's own: the runner sends it to the source.
    Here,
    /// The source's: the runner brings it, and the other is a version of the file.
    Outside,
}

/// A person's choice for the conflict of one file, as an `asked` run carries it
/// in `resolve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub entry_id: String,
    pub keep: Keep,
}

/// The key of a run's params that holds its choices.
pub const RESOLVE: &str = "resolve";

/// What a person chose for a run of these params; one that does not read is none.
#[must_use]
pub fn choices(params: &serde_json::Value) -> Vec<Choice> {
    let all = params.get(RESOLVE).and_then(serde_json::Value::as_array);
    all.into_iter()
        .flatten()
        .filter_map(|one| Choice::deserialize(one).ok())
        .collect()
}

fn same_folder(one: &str, other: &str) -> bool {
    inside(one, other).is_some() && inside(other, one).is_some()
}

/// A run that has not ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OpenRun {
    /// It waits for its runner since then.
    Waiting { since_ms: u64 },
    /// The runner is at it.
    Running,
}

/// What is known of a connection's runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runs {
    /// When its last run ended, however it ended.
    #[serde(default)]
    pub last_ended_ms: Option<u64>,
    #[serde(default)]
    pub open: Option<OpenRun>,
}

/// Whether a run is to be started now: `every` has passed since the last one
/// ended, or there was none, and none is open.
#[must_use]
pub fn due(every: Every, runs: &Runs, now_ms: u64) -> bool {
    runs.open.is_none()
        && every.ms().is_some_and(|every| {
            runs.last_ended_ms
                .is_none_or(|ended| now_ms >= ended.saturating_add(every))
        })
}

/// Since when a run is owed, or when the next one will be: an open run that
/// waits is due since it was asked for. `written_ms` is when the document was
/// written, the time a connection that never ran is due since; without it
/// that is not known and the answer is 0. `None`: nothing is owed, because a
/// run is under way or only a person starts one.
#[must_use]
pub fn due_ms(every: Every, runs: &Runs, written_ms: Option<u64>) -> Option<u64> {
    match runs.open {
        Some(OpenRun::Waiting { since_ms }) => Some(since_ms),
        Some(OpenRun::Running) => None,
        None => {
            let every = every.ms()?;
            Some(match runs.last_ended_ms {
                Some(ended) => ended.saturating_add(every),
                None => written_ms.unwrap_or(0),
            })
        }
    }
}

/// Since when a run is late: it has been due for longer than `every`. `None`
/// while it is not, when nobody can say since when it is due, and for a
/// connection only a person starts.
#[must_use]
pub fn late_since_ms(
    every: Every,
    runs: &Runs,
    written_ms: Option<u64>,
    now_ms: u64,
) -> Option<u64> {
    let since = due_ms(every, runs, written_ms).filter(|since| *since > 0)?;
    let late = since.saturating_add(every.ms()?);
    (now_ms > late).then_some(late)
}

/// The text under `key`; refused when another type stands there.
fn word<'a>(doc: &'a Table, key: &'static str) -> Result<Option<&'a str>, Refused> {
    match doc.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(Refused::of(key, "it must be a text")),
    }
}

fn include(doc: &Table, provider: Provider) -> Result<Vec<String>, Refused> {
    let (admits, sentence): (fn(&str) -> bool, _) = match provider {
        Provider::Github => (
            is_repository,
            "each line must be <owner>/* or <owner>/<repository>, with an optional @<branch>",
        ),
        Provider::Google => (
            is_google,
            "each line must be file:<id>, folder:<id>, contacts or calendar:<id>",
        ),
        Provider::Omi => (|line| line == "*", "its one line is \"*\""),
    };
    let lines = doc
        .get("include")
        .and_then(Value::as_array)
        .filter(|lines| (1..=INCLUDE_MAX).contains(&lines.len()))
        .ok_or_else(|| Refused::of("include", "it must list 1 to 500 things"))?;
    lines
        .iter()
        .map(|line| {
            line.as_str()
                .filter(|line| line.len() <= INCLUDE_LINE_MAX && admits(line))
                .map(str::to_owned)
                .ok_or_else(|| Refused::of("include", sentence))
        })
        .collect()
}

/// Whether something in `text` has the shape of a credential ([`shapes`]).
#[must_use]
pub fn is_credential(text: &str) -> bool {
    credential_shaped(text).is_some() || COMPILED.iter().any(|shape| shape.is_match(text))
}

/// Words in a key's name that say a secret stands under it.
const SECRET_WORDS: [&str; 5] = ["secret", "token", "password", "credential", "key"];

/// Whether the text of a document, one that was refused too, can be shown as it
/// stands: nothing in it has the shape of a credential, and what a key calls a
/// secret is a reference to one. In a text that is no TOML at all such a key
/// alone is reason enough.
#[must_use]
pub fn may_show(text: &str) -> bool {
    fn plain_secret(table: &Table) -> bool {
        table.iter().any(|(key, value)| {
            let named = names_a_secret(key);
            match value {
                Value::Table(table) => named || plain_secret(table),
                Value::String(text) => named && !is_reference(text),
                _ => named,
            }
        })
    }
    if is_credential(text) || crate::home::too_deep(text) {
        return false;
    }
    match toml::from_str::<Table>(text) {
        Ok(table) => !plain_secret(&table),
        Err(_) => !names_a_secret(text),
    }
}

fn names_a_secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    SECRET_WORDS.iter().any(|word| key.contains(word))
}

/// Whether any text in `value` has the shape of a credential.
fn looks_like_a_credential(value: &Value) -> bool {
    match value {
        Value::String(text) => is_credential(text),
        Value::Array(items) => items.iter().any(looks_like_a_credential),
        Value::Table(table) => table.values().any(looks_like_a_credential),
        _ => false,
    }
}

/// `op://<vault>/<item>`: two names of letters, digits, `.`, `_`, `-` and
/// inner spaces, as the program that reads them takes them.
fn is_reference(text: &str) -> bool {
    text.len() <= SECRET_MAX
        && text.strip_prefix("op://").is_some_and(|rest| {
            let parts: Vec<&str> = rest.split('/').collect();
            parts.len() == 2
                && parts.iter().all(|part| {
                    !part.is_empty()
                        && part.trim() == *part
                        && part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._- ".contains(&b))
                })
        })
}

fn words(text: &str, max: usize, more: &[u8]) -> bool {
    !text.is_empty()
        && text.len() <= max
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || more.contains(&b))
}

/// `<owner>/*`, or `<owner>/<repository>` with an optional `@<branch>`.
fn is_repository(line: &str) -> bool {
    let Some((owner, rest)) = line.split_once('/') else {
        return false;
    };
    if !words(owner, 100, b"-_") {
        return false;
    }
    if rest == "*" {
        return true;
    }
    let (name, branch) = match rest.split_once('@') {
        Some((name, branch)) => (name, Some(branch)),
        None => (rest, None),
    };
    words(name, 100, b"-_.") && !matches!(name, "." | "..") && branch.is_none_or(is_branch)
}

/// A branch's name as git admits one, in printable ASCII.
fn is_branch(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('-')
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"~^:?*[\\".contains(&b))
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

/// `file:<id>`, `folder:<id>`, `contacts` or `calendar:<id>`.
fn is_google(line: &str) -> bool {
    match line.split_once(':') {
        None => line == "contacts",
        Some(("file" | "folder", id)) => words(id, 128, b"-_"),
        // A calendar's id is an address, or one with a `#` in it.
        Some(("calendar", id)) => words(id, 256, b"-_.@#%+"),
        Some(_) => false,
    }
}

/// A folder of the drive: a plain relative path whose every name the drive
/// takes.
pub(crate) fn is_folder(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= TARGET_MAX
        && !text.contains('\0')
        && keeper_paths::plain_segments(text).is_ok()
        && text.split('/').all(|name| name.len() <= 255)
}
