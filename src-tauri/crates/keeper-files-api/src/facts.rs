//! What a file says about itself (story 122.6): the extractors' data file
//! (`syncular/files-facts.json`), the generic facts type every extractor's
//! keys are read through, the `files_facts` row, and the reference rule of
//! `files.record_facts` (`syncular/README.md`, *What a file says about
//! itself*).
//!
//! A fact is a derived row per content and extractor version, in no ledger
//! (G-26). The data file is the only place an extractor, a media type or a
//! key is named: a new one is a new entry of the file and needs no Rust type
//! here (J-4). An extractor or version this build's file does not know is
//! skipped by a reader, never refused.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ids;
use crate::rows::{Kind, Lifecycle};
use crate::rules::{canonical, Manifest};

/// The data file as this build ships it.
pub const FACTS_JSON: &str = include_str!("../../../../syncular/files-facts.json");

/// The command that writes `files_facts`.
pub const DESCRIPTOR: &str = "files.record_facts";

/// The scope variable of `files_facts` (column `facts_key`).
pub const VARIABLE: &str = "files_facts";

/// The extractor whose row is a "nothing to extract" marker.
pub const MARKER: &str = "sniff";

/// The `files_facts` value of every row a reader may hold: `<domain>`.
#[must_use]
pub fn facts_key(domain: &str) -> String {
    domain.to_owned()
}

/// The `files_facts` value of a "nothing to extract" marker:
/// `<domain>/none`. No device subscribes it (M-12).
#[must_use]
pub fn marker_key(domain: &str) -> String {
    format!("{domain}/none")
}

/// The data file's bounds.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    /// How many leading bytes the signature is read from.
    pub sniff_bytes: u64,
    /// The most UTF-8 bytes one text value holds.
    pub text_max_bytes: usize,
    /// The most bytes of canonical JSON one row's `facts` holds.
    pub facts_max_bytes: usize,
    /// The most rows (upserts and deletes) one `files.record_facts` names.
    pub rows_per_call: usize,
    /// The most milliseconds one file may take, transfer included.
    pub time_budget_ms: u64,
    pub concurrency: Concurrency,
}

/// A pass's concurrency bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Concurrency {
    pub min: u32,
    pub max: u32,
    pub default: u32,
}

/// The marker's name, version and reason.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkerSpec {
    pub extractor: String,
    pub version: u32,
    pub reason: Reason,
}

/// One key of an extractor: its type and bound.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum KeySpec {
    Integer { min: i64, max: i64 },
    Text,
    Boolean,
}

/// One extractor at one version.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extractor {
    pub name: String,
    pub version: u32,
    /// The budget family (`budgets`' key).
    pub budget: String,
    /// The media types it reads, as the signature decides them.
    pub media_types: Vec<String>,
    pub keys: BTreeMap<String, KeySpec>,
}

/// The extractors' data file, read.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalogue {
    #[serde(default, rename = "about")]
    _about: Option<String>,
    pub version: u32,
    pub descriptor: String,
    pub bounds: Bounds,
    /// The byte budget of each family.
    pub budgets: BTreeMap<String, u64>,
    pub statuses: Vec<Status>,
    pub reasons: Vec<Reason>,
    pub marker: MarkerSpec,
    pub extractors: Vec<Extractor>,
}

/// An overlay: extractor entries and budget families added to a catalogue
/// (a test build's fixture extractor stands in for a contract rung this way,
/// 122.6-AC13).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Overlay {
    #[serde(default, rename = "about")]
    _about: Option<String>,
    #[serde(default)]
    budgets: BTreeMap<String, u64>,
    extractors: Vec<Extractor>,
}

/// Why a data file or an overlay cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CatalogueError {
    #[error("the extractors' data file is not valid: {0}")]
    Syntax(String),
    #[error("extractor `{0}` is not a name the data file admits")]
    BadName(String),
    #[error("extractor `{name}` holds version {version} twice")]
    Duplicate { name: String, version: u32 },
    #[error("extractor `{name}` {version} names budget family `{budget}`, which has no budget")]
    UnknownBudget {
        name: String,
        version: u32,
        budget: String,
    },
    #[error("extractor `{name}` {version} has a key `{key}` the data file does not admit")]
    BadKey {
        name: String,
        version: u32,
        key: String,
    },
    #[error("an overlay may not name the marker `{0}`")]
    Marker(String),
    #[error("an overlay may not change budget family `{0}`")]
    Budget(String),
}

fn is_word(text: &str) -> bool {
    let mut bytes = text.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
        && text.len() <= 64
}

impl Catalogue {
    /// Read and check a data file's text.
    pub fn parse(text: &str) -> Result<Self, CatalogueError> {
        let catalogue: Self = serde_json::from_str(text)
            .map_err(|error| CatalogueError::Syntax(error.to_string()))?;
        catalogue.check()?;
        Ok(catalogue)
    }

    /// The data file this build ships, read once. `Err` only if the
    /// shipped file is broken, which its tests refuse.
    pub fn contract() -> Result<&'static Self, &'static CatalogueError> {
        static PARSED: LazyLock<Result<Catalogue, CatalogueError>> =
            LazyLock::new(|| Catalogue::parse(FACTS_JSON));
        PARSED.as_ref()
    }

    /// This catalogue with `overlay`'s extractors and budget families
    /// added. An entry that names an `(extractor, version)` already present,
    /// the marker, or a budget family already present is refused: nothing
    /// is ever edited (J-4).
    pub fn with_overlay(&self, overlay: &str) -> Result<Self, CatalogueError> {
        let overlay: Overlay = serde_json::from_str(overlay)
            .map_err(|error| CatalogueError::Syntax(error.to_string()))?;
        let mut out = self.clone();
        for (family, bytes) in overlay.budgets {
            if out.budgets.contains_key(&family) {
                return Err(CatalogueError::Budget(family));
            }
            out.budgets.insert(family, bytes);
        }
        for extractor in overlay.extractors {
            if extractor.name == self.marker.extractor {
                return Err(CatalogueError::Marker(extractor.name));
            }
            out.extractors.push(extractor);
        }
        out.check()?;
        Ok(out)
    }

    fn check(&self) -> Result<(), CatalogueError> {
        let mut seen = BTreeSet::new();
        for extractor in &self.extractors {
            if !is_word(&extractor.name) || extractor.version == 0 {
                return Err(CatalogueError::BadName(extractor.name.clone()));
            }
            if extractor.name == self.marker.extractor {
                return Err(CatalogueError::Marker(extractor.name.clone()));
            }
            if !seen.insert((extractor.name.as_str(), extractor.version)) {
                return Err(CatalogueError::Duplicate {
                    name: extractor.name.clone(),
                    version: extractor.version,
                });
            }
            if !self.budgets.contains_key(&extractor.budget) {
                return Err(CatalogueError::UnknownBudget {
                    name: extractor.name.clone(),
                    version: extractor.version,
                    budget: extractor.budget.clone(),
                });
            }
            if let Some(key) = extractor.keys.keys().find(|key| !is_word(key)) {
                return Err(CatalogueError::BadKey {
                    name: extractor.name.clone(),
                    version: extractor.version,
                    key: key.clone(),
                });
            }
        }
        if !is_word(&self.marker.extractor) {
            return Err(CatalogueError::BadName(self.marker.extractor.clone()));
        }
        Ok(())
    }

    /// The extractor `name` at `version`, if this catalogue knows it.
    #[must_use]
    pub fn extractor(&self, name: &str, version: u32) -> Option<&Extractor> {
        self.extractors
            .iter()
            .find(|extractor| extractor.name == name && extractor.version == version)
    }

    /// `name`'s highest version.
    #[must_use]
    pub fn current(&self, name: &str) -> Option<&Extractor> {
        self.extractors
            .iter()
            .filter(|extractor| extractor.name == name)
            .max_by_key(|extractor| extractor.version)
    }

    /// The current version of each extractor whose media types hold
    /// `media_type`, by name. Empty: the content gets the marker.
    #[must_use]
    pub fn selecting(&self, media_type: &str) -> Vec<&Extractor> {
        let names: BTreeSet<&str> = self
            .extractors
            .iter()
            .filter(|extractor| extractor.media_types.iter().any(|mt| mt == media_type))
            .map(|extractor| extractor.name.as_str())
            .collect();
        names
            .into_iter()
            .filter_map(|name| self.current(name))
            .collect()
    }

    /// The byte budget of `extractor`'s family.
    #[must_use]
    pub fn budget(&self, extractor: &Extractor) -> Option<u64> {
        self.budgets.get(&extractor.budget).copied()
    }

    /// `facts` read as `name` at `version` reads them: every key in its
    /// closed set, of its type, within its bound; a text value at most
    /// `text_max_bytes` (or cut there, marked); the whole at most
    /// `facts_max_bytes` of canonical JSON.
    pub fn read_facts(
        &self,
        name: &str,
        version: u32,
        facts: &Value,
    ) -> Result<BTreeMap<String, FactValue>, FactsFault> {
        let extractor = self
            .extractor(name, version)
            .ok_or(FactsFault::UnknownExtractor)?;
        let Value::Object(map) = facts else {
            return Err(FactsFault::NotAnObject);
        };
        if canonical(facts).len() > self.bounds.facts_max_bytes {
            return Err(FactsFault::TooLarge);
        }
        let mut out = BTreeMap::new();
        for (key, value) in map {
            let spec = extractor
                .keys
                .get(key)
                .ok_or_else(|| FactsFault::UnknownKey(key.clone()))?;
            let value =
                FactValue::deserialize(value).map_err(|_| FactsFault::WrongType(key.clone()))?;
            match (spec, &value) {
                (KeySpec::Integer { min, max }, FactValue::Integer(n)) => {
                    if n < min || n > max {
                        return Err(FactsFault::OutOfRange(key.clone()));
                    }
                }
                (KeySpec::Boolean, FactValue::Boolean(_)) => {}
                (KeySpec::Text, FactValue::Text(text)) => {
                    if text.len() > self.bounds.text_max_bytes {
                        return Err(FactsFault::TextTooLong(key.clone()));
                    }
                }
                (KeySpec::Text, FactValue::Cut(cut)) => {
                    if !cut.cut
                        || cut.text.len() > self.bounds.text_max_bytes
                        || cut.text.len() + 4 <= self.bounds.text_max_bytes
                    {
                        return Err(FactsFault::BadCut(key.clone()));
                    }
                }
                _ => return Err(FactsFault::WrongType(key.clone())),
            }
            out.insert(key.clone(), value);
        }
        Ok(out)
    }
}

/// Why a row's `facts` is not what its extractor's version admits.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FactsFault {
    #[error("the extractor or its version is not in the data file")]
    UnknownExtractor,
    #[error("facts is not an object")]
    NotAnObject,
    #[error("`{0}` is not a key of this extractor's version")]
    UnknownKey(String),
    #[error("`{0}` is not of its key's type")]
    WrongType(String),
    #[error("`{0}` is outside its key's bound")]
    OutOfRange(String),
    #[error("`{0}` is longer than a text value may be")]
    TextTooLong(String),
    #[error("`{0}` is marked cut but is not a value cut at the bound")]
    BadCut(String),
    #[error("facts is longer than a row's facts may be")]
    TooLarge,
}

impl FactsFault {
    /// The stable word a refusal's detail names.
    #[must_use]
    pub fn word(&self) -> &'static str {
        match self {
            Self::UnknownExtractor => "unknown_extractor",
            Self::NotAnObject => "not_an_object",
            Self::UnknownKey(_) => "unknown_key",
            Self::WrongType(_) => "wrong_type",
            Self::OutOfRange(_) => "out_of_range",
            Self::TextTooLong(_) => "text_too_long",
            Self::BadCut(_) => "bad_cut",
            Self::TooLarge => "too_large",
        }
    }

    fn key(&self) -> Option<&str> {
        match self {
            Self::UnknownKey(key)
            | Self::WrongType(key)
            | Self::OutOfRange(key)
            | Self::TextTooLong(key)
            | Self::BadCut(key) => Some(key),
            _ => None,
        }
    }
}

/// A text value cut at the bound: its first bytes, at a character
/// boundary, marked cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CutText {
    pub text: String,
    pub cut: bool,
}

/// One fact's value, typed by its key in the data file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FactValue {
    Boolean(bool),
    Integer(i64),
    Text(String),
    Cut(CutText),
}

/// `text` as a text value: itself when at most `max` bytes, else its
/// longest prefix of at most `max` bytes ending at a character boundary,
/// marked cut.
#[must_use]
pub fn text_value(text: &str, max: usize) -> FactValue {
    if text.len() <= max {
        return FactValue::Text(text.to_owned());
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    FactValue::Cut(CutText {
        text: text[..end].to_owned(),
        cut: true,
    })
}

/// One extractor version's facts about one content: the generic type every
/// extractor is read through (J-4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub extractor: String,
    pub version: u32,
    pub values: BTreeMap<String, FactValue>,
}

/// One listed entry's facts: each extractor's highest version first, and
/// whether they are outside content, decided by the entry's path against
/// the drive's untrusted globs, never stored on the row (H-11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryFacts {
    /// `true` when the entry's path is untrusted, or when the drive's list
    /// is unknown. `false` never makes a value safe to read as
    /// instructions: every value is the file's content, data
    /// (`FILE_CONTENT_IS_DATA`).
    pub outside_content: bool,
    pub sets: Vec<Facts>,
}

/// A row's `status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Extracted,
    NotExtracted,
}

/// Why a row is `not_extracted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    UnsupportedType,
    ByteBudget,
    TimeBudget,
    Unreadable,
}

/// A `files_facts` row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactsRow {
    /// `<content_id>/<extractor>/<extractor_version>` ([`ids::facts_id`]).
    pub id: String,
    pub domain: String,
    /// `<domain>`, or `<domain>/none` for a marker.
    pub facts_key: String,
    pub content_id: String,
    pub extractor: String,
    pub extractor_version: u32,
    pub media_type: String,
    pub status: Status,
    pub reason: Option<Reason>,
    pub facts: Option<Value>,
    pub bytes_read: u64,
    pub extracted_at_ms: i64,
    pub job_id: String,
}

/// One row a `files.record_facts` call writes; the server adds `id`,
/// `domain`, `facts_key`, `extracted_at_ms` and `job_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactsUpsert {
    pub content_id: String,
    pub extractor: String,
    pub extractor_version: u32,
    pub media_type: String,
    pub status: Status,
    #[serde(default)]
    pub reason: Option<Reason>,
    #[serde(default)]
    pub facts: Option<Value>,
    pub bytes_read: u64,
}

/// `files.record_facts`' payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordFactsPayload {
    pub job_id: String,
    pub attempt_id: String,
    pub upserts: Vec<FactsUpsert>,
    /// Row ids whose content no live entry of the domain holds any more,
    /// or only a labelled one does.
    pub deletes: Vec<String>,
}

/// The closed set of codes a `files.record_facts` call is refused with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// The envelope's `version` is not 1.
    UnsupportedVersion,
    /// A non-null `context_id`, `approval_id` or `job`.
    ReservedField,
    /// A malformed payload, an unknown extractor or version, a key outside
    /// its set, a value past its bound, two upserts of one content and
    /// extractor, a marker beside a content's facts in one call, or a delete
    /// of a held content.
    InvalidChange,
    /// Not the current attempt of a `files.extract` job of this domain
    /// (keeper-hq answers `hq.job.stale_attempt`).
    StaleAttempt,
    /// More than `rows_per_call` rows.
    ChangeLimit,
    /// No live entry of the domain holds the content.
    ContentAbsent,
    /// A live labelled entry holds the content (H-11).
    ContentLabelled,
    /// A newer version of the same extractor already holds the content, or
    /// a marker is written for a content that already has facts.
    Conflict,
}

impl Code {
    /// Every code.
    pub const ALL: [Self; 8] = [
        Self::UnsupportedVersion,
        Self::ReservedField,
        Self::InvalidChange,
        Self::StaleAttempt,
        Self::ChangeLimit,
        Self::ContentAbsent,
        Self::ContentLabelled,
        Self::Conflict,
    ];
}

/// A refused call: its code and a bounded detail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactsRefusal {
    pub code: Code,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl FactsRefusal {
    fn new(code: Code) -> Self {
        Self { code, detail: None }
    }

    fn with(code: Code, detail: Value) -> Self {
        Self {
            code,
            detail: Some(detail),
        }
    }
}

/// The job attempt the server's registration point judged current for the
/// caller: a `files.extract` job of this domain and the attempt its claim
/// holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub job_id: String,
    pub attempt_id: String,
}

/// What a `files.record_facts` call is judged against.
#[derive(Debug, Clone, Copy)]
pub struct FactsState<'a> {
    /// The domain's manifest: its live entries hold the contents.
    pub manifest: &'a Manifest,
    /// The entry ids whose `sources` are set (120.2's labelled entries).
    pub labelled: &'a BTreeSet<String>,
    /// The domain's `files_facts` rows, by id.
    pub rows: &'a BTreeMap<String, FactsRow>,
}

/// An accepted call's effect: the rows written (a row identical to the
/// stored one is not written again) and the ids deleted, in one
/// transaction with no event, no head and no graph table.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Recorded {
    pub writes: Vec<FactsRow>,
    pub deletes: Vec<String>,
}

impl FactsState<'_> {
    /// The live file entries of the domain holding `content_id`.
    fn holders<'s>(&'s self, content_id: &'s str) -> impl Iterator<Item = &'s str> + 's {
        let domain = self.manifest.domain.as_str();
        self.manifest
            .entries
            .values()
            .filter(move |entry| {
                entry.domain == domain
                    && entry.kind == Kind::File
                    && entry.lifecycle == Lifecycle::Live
                    && entry.content_id.as_deref() == Some(content_id)
            })
            .map(|entry| entry.id.as_str())
    }

    fn labelled_holder(&self, content_id: &str) -> bool {
        self.holders(content_id)
            .any(|id| self.labelled.contains(id))
    }
}

fn is_media_type(text: &str) -> bool {
    let mut parts = text.split('/');
    let word = |part: Option<&str>| {
        part.is_some_and(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+-.".contains(&b))
        })
    };
    text.len() <= 127 && word(parts.next()) && word(parts.next()) && parts.next().is_none()
}

fn invalid(reason: &str) -> FactsRefusal {
    FactsRefusal::with(Code::InvalidChange, json!({ "reason": reason }))
}

fn invalid_row(index: usize, reason: &str, key: Option<&str>) -> FactsRefusal {
    let mut detail = json!({ "row": index, "reason": reason });
    if let Some(key) = key {
        detail["key"] = json!(key);
    }
    FactsRefusal::with(Code::InvalidChange, detail)
}

/// Judge one upsert's own shape against the catalogue.
fn check_upsert(
    catalogue: &Catalogue,
    index: usize,
    upsert: &FactsUpsert,
) -> Result<(), FactsRefusal> {
    if !ids::is_content_id(&upsert.content_id) {
        return Err(invalid_row(index, "content_id", None));
    }
    if !is_media_type(&upsert.media_type) {
        return Err(invalid_row(index, "media_type", None));
    }
    if upsert.extractor == catalogue.marker.extractor {
        let marker = upsert.extractor_version == catalogue.marker.version
            && upsert.status == Status::NotExtracted
            && upsert.reason == Some(catalogue.marker.reason)
            && upsert.facts.is_none();
        return if marker {
            Ok(())
        } else {
            Err(invalid_row(index, "marker", None))
        };
    }
    let extractor = catalogue
        .extractor(&upsert.extractor, upsert.extractor_version)
        .ok_or_else(|| invalid_row(index, FactsFault::UnknownExtractor.word(), None))?;
    if !extractor.media_types.contains(&upsert.media_type) {
        return Err(invalid_row(index, "media_type", None));
    }
    match (upsert.status, upsert.reason, &upsert.facts) {
        (Status::Extracted, None, Some(facts)) => catalogue
            .read_facts(&upsert.extractor, upsert.extractor_version, facts)
            .map(|_| ())
            .map_err(|fault| invalid_row(index, fault.word(), fault.key())),
        (
            Status::NotExtracted,
            Some(Reason::ByteBudget | Reason::TimeBudget | Reason::Unreadable),
            None,
        ) => Ok(()),
        _ => Err(invalid_row(index, "status", None)),
    }
}

/// `files.record_facts`, judged as the server must judge it: the first
/// failing step decides.
///
/// 1. `version` ≠ 1 → `unsupported_version`.
/// 2. Non-null `context_id`, `approval_id` or `job` → `reserved_field`.
/// 3. Payload shape → `invalid_change`.
/// 4. `job_id` and `attempt_id` not `current` → `stale_attempt`.
/// 5. No row, or more than `rows_per_call` → `invalid_change` /
///    `change_limit`.
/// 6. Each upsert's shape, extractor, version, media type, status and
///    facts → `invalid_change`; two upserts of one content and extractor
///    (any versions) → `invalid_change` `duplicate`; a marker and a row of
///    a real extractor for one content → `invalid_change`
///    `marker_beside_facts` (J-9: a content holds its marker or its facts,
///    never both, and one version of each extractor).
/// 7. Each upsert's content: no live entry of the domain holds it →
///    `content_absent`; a live labelled entry holds it → `content_labelled`;
///    a newer version of its extractor holds it → `conflict`
///    (`precondition: version`); a marker for a content a real extractor's
///    row holds → `conflict` (`precondition: facts`).
/// 8. Each delete: a row of the domain whose content a live unlabelled
///    entry still holds → `invalid_change`; an id with no row is a no-op.
/// 9. Accept: each upsert written unless identical to its stored row; a
///    content's marker and its extractor's older versions deleted with it.
pub fn record(
    catalogue: &Catalogue,
    state: &FactsState<'_>,
    current: Option<&Attempt>,
    params: &Value,
    now_ms: i64,
) -> Result<Recorded, FactsRefusal> {
    if params.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(FactsRefusal::new(Code::UnsupportedVersion));
    }
    let envelope = crate::wire::Envelope::deserialize(params).map_err(|_| invalid("envelope"))?;
    if envelope.context_id.is_some() || envelope.approval_id.is_some() || envelope.job.is_some() {
        return Err(FactsRefusal::new(Code::ReservedField));
    }
    if !ids::is_ulid(&envelope.request_id) {
        return Err(invalid("request_id"));
    }
    let payload =
        RecordFactsPayload::deserialize(&envelope.payload).map_err(|_| invalid("payload"))?;
    let is_current = current.is_some_and(|attempt| {
        attempt.job_id == payload.job_id && attempt.attempt_id == payload.attempt_id
    });
    if !is_current {
        return Err(FactsRefusal::new(Code::StaleAttempt));
    }
    let count = payload.upserts.len() + payload.deletes.len();
    if count == 0 {
        return Err(invalid("empty"));
    }
    if count > catalogue.bounds.rows_per_call {
        return Err(FactsRefusal::new(Code::ChangeLimit));
    }

    // One row per (content, extractor) and never a marker beside facts:
    // judged across the call's own upserts here, against stored rows below.
    let mut extractors_seen: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut contents_seen: BTreeMap<&str, bool> = BTreeMap::new();
    for (index, upsert) in payload.upserts.iter().enumerate() {
        check_upsert(catalogue, index, upsert)?;
        if !extractors_seen.insert((&upsert.content_id, &upsert.extractor)) {
            return Err(invalid_row(index, "duplicate", None));
        }
        let marker = upsert.extractor == catalogue.marker.extractor;
        let other = contents_seen.insert(&upsert.content_id, marker);
        if other.is_some_and(|seen_marker| seen_marker != marker) {
            return Err(invalid_row(index, "marker_beside_facts", None));
        }
    }

    let domain = state.manifest.domain.as_str();
    let of_domain = |row: &&FactsRow| row.domain == domain;
    for (index, upsert) in payload.upserts.iter().enumerate() {
        if state.holders(&upsert.content_id).next().is_none() {
            return Err(FactsRefusal::with(
                Code::ContentAbsent,
                json!({ "row": index, "content_id": upsert.content_id }),
            ));
        }
        if state.labelled_holder(&upsert.content_id) {
            return Err(FactsRefusal::with(
                Code::ContentLabelled,
                json!({ "row": index, "content_id": upsert.content_id }),
            ));
        }
        let newer = state.rows.values().filter(of_domain).find(|row| {
            row.content_id == upsert.content_id
                && row.extractor == upsert.extractor
                && row.extractor_version > upsert.extractor_version
        });
        if let Some(newer) = newer {
            return Err(FactsRefusal::with(
                Code::Conflict,
                json!({ "row": index, "entity_id": newer.id, "precondition": "version" }),
            ));
        }
        if upsert.extractor == catalogue.marker.extractor {
            let facts = state.rows.values().filter(of_domain).find(|row| {
                row.content_id == upsert.content_id && row.extractor != catalogue.marker.extractor
            });
            if let Some(facts) = facts {
                return Err(FactsRefusal::with(
                    Code::Conflict,
                    json!({ "row": index, "entity_id": facts.id, "precondition": "facts" }),
                ));
            }
        }
    }
    for (index, id) in payload.deletes.iter().enumerate() {
        let Some(row) = state.rows.get(id).filter(|row| row.domain == domain) else {
            continue;
        };
        let held = state.holders(&row.content_id).next().is_some();
        if held && !state.labelled_holder(&row.content_id) {
            return Err(FactsRefusal::with(
                Code::InvalidChange,
                json!({ "delete": index, "reason": "held" }),
            ));
        }
    }

    let mut recorded = Recorded::default();
    let mut deleted = BTreeSet::new();
    for id in &payload.deletes {
        if state.rows.get(id).is_some_and(|row| row.domain == domain) && deleted.insert(id.clone())
        {
            recorded.deletes.push(id.clone());
        }
    }
    for upsert in payload.upserts {
        let id = ids::facts_id(
            &upsert.content_id,
            &upsert.extractor,
            &upsert.extractor_version.to_string(),
        );
        let marker = upsert.extractor == catalogue.marker.extractor;
        for row in state.rows.values().filter(of_domain) {
            let replaced = row.content_id == upsert.content_id
                && row.id != id
                && ((!marker && row.extractor == catalogue.marker.extractor)
                    || (row.extractor == upsert.extractor
                        && row.extractor_version < upsert.extractor_version));
            if replaced && deleted.insert(row.id.clone()) {
                recorded.deletes.push(row.id.clone());
            }
        }
        let unchanged = state.rows.get(&id).is_some_and(|row| {
            row.domain == domain
                && row.media_type == upsert.media_type
                && row.status == upsert.status
                && row.reason == upsert.reason
                && row.facts == upsert.facts
                && row.bytes_read == upsert.bytes_read
        });
        if unchanged {
            continue;
        }
        recorded.writes.push(FactsRow {
            id,
            domain: domain.to_owned(),
            facts_key: if marker {
                marker_key(domain)
            } else {
                facts_key(domain)
            },
            content_id: upsert.content_id,
            extractor: upsert.extractor,
            extractor_version: upsert.extractor_version,
            media_type: upsert.media_type,
            status: upsert.status,
            reason: upsert.reason,
            facts: upsert.facts,
            bytes_read: upsert.bytes_read,
            extracted_at_ms: now_ms,
            job_id: payload.job_id.clone(),
        });
    }
    Ok(recorded)
}

/// What a listing reads of one `files_facts` row: `(extractor, version,
/// status, facts)`.
pub type StoredFacts = (String, u32, Status, Option<Value>);

/// A content's facts as a listing shows them, from its `files_facts` rows:
/// only `extracted` rows of an extractor and version `catalogue` knows whose
/// facts it can read, each extractor's highest version first. A row it
/// cannot read is skipped and nothing fails (an older keeper skips a newer
/// extractor).
#[must_use]
pub fn readable(catalogue: &Catalogue, rows: impl IntoIterator<Item = StoredFacts>) -> Vec<Facts> {
    let mut sets: Vec<Facts> = rows
        .into_iter()
        .filter(|(_, _, status, _)| *status == Status::Extracted)
        .filter_map(|(extractor, version, _, facts)| {
            let values = catalogue.read_facts(&extractor, version, &facts?).ok()?;
            Some(Facts {
                extractor,
                version,
                values,
            })
        })
        .collect();
    sets.sort_by(|a, b| {
        a.extractor
            .cmp(&b.extractor)
            .then(b.version.cmp(&a.version))
    });
    sets
}
