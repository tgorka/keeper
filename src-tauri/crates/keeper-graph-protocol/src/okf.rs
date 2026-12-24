//! The `okf` profile, version [`VERSION`] (story 117.1): what every domain's
//! graph starts with, held in `syncular/okf-profile.json` ([`PROFILE_JSON`])
//! and read by pure functions over it:
//!
//! - the grammar of every name the profile and the import write
//!   ([`is_name`], [`admits_name`]);
//! - the order key on a `contains` edge: its alphabet ([`is_order_key`]),
//!   the key between two neighbours ([`between`]) and the re-keying of the
//!   fewest neighbours when none fits ([`insert_at`]);
//! - the number rule — a member's leading number as its key, and the only
//!   prefix that leaves a folder's title ([`number_key`], [`seed_keys`],
//!   [`later_key`], [`title`]);
//! - `okf:importance`'s range ([`admits_importance`]);
//! - the `keeper:` names (version 3): their values ([`admits_priority`],
//!   [`admits_module`], [`admits_status`], [`admits_tag`],
//!   [`admits_source_kind`], [`admits_written`], [`admits_versions`]) and, over one node or one
//!   edge, their kinds too ([`Profile::check_node`], [`Profile::check_edge`])
//!   — called by whoever judges a change, never by the change rules
//!   themselves. When a text must carry [`SOURCE_KIND`] is
//!   [`crate::generated::admit_describe`]'s;
//! - who may set [`WRITTEN`] (version 4, D-59): [`admits_mark`];
//! - who may take a version's name away ([`VERSIONS`], D-76): [`admits_names`];
//! - what a page of OKF 0.3 says beside version 4's names (version 5, D-67):
//!   [`SUPERSEDED_BY`], [`STALE_AFTER`] and [`RESOURCE`], whose text the
//!   grammar of a `$locator` admits ([`admits_resource`]);
//! - structured file and node metadata beside version 5's names (version 6):
//!   [`MIME`], [`CREATED_AT`], [`MODIFIED_AT`], [`SIZE`], [`AUTHOR`] and
//!   [`META`] ([`admits_mime`], [`admits_timestamp`], [`admits_size`],
//!   [`admits_author`], [`admits_meta`]).
//!
//! `syncular/okf-profile.vectors.json` pins every rule here; keeper-hq's
//! server tests read the same two files. The profile writes nothing: a domain
//! receives it as `Vocabulary` nodes from keeper-hq's profile tool.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::value::RESERVED_MEMBERS;
use crate::vocabulary::{
    is_custom_name, is_structural_field, DEFINITION_MEMBER, RESERVED_KINDS, RESERVED_RELATIONS,
};
use crate::{file_ref, locator, tag, Refusal};

/// The profile file, as keeper's contract pins it.
pub const PROFILE_JSON: &str = include_str!("../../../../syncular/okf-profile.json");
/// The profile's version, recorded on a domain's root as `okf:profile_version`.
pub const VERSION: u32 = 6;
/// The profile's own namespace.
pub const NAMESPACE: &str = "okf";
/// The most bytes a profile name holds, inside KG1's 256.
pub const MAX_NAME_BYTES: usize = 64;
/// The order key's alphabet, in ASCII (and so key) order.
pub const ALPHABET: &[u8; 37] = b"-0123456789abcdefghijklmnopqrstuvwxyz";
/// The longest order key.
pub const MAX_KEY_LEN: usize = 64;
/// The width a member's number is padded to.
pub const NUMBER_WIDTH: usize = 8;
/// The digits of a rank among equal numbers (`-001`).
pub const RANK_DIGITS: usize = 3;
/// What an unnumbered member's seed key starts with.
pub const UNNUMBERED_PREFIX: char = 'z';
/// The digits of an unnumbered member's rank (`z00001`).
pub const UNNUMBERED_RANK_DIGITS: usize = 5;
/// The longest folder number that leaves the title (`10-notes` → `notes`).
pub const TITLE_PREFIX_MAX_DIGITS: usize = 3;
/// `okf:importance`'s range, both ends included.
pub const IMPORTANCE_MIN: i64 = 0;
/// See [`IMPORTANCE_MIN`].
pub const IMPORTANCE_MAX: i64 = 100;

/// The namespace of keeper's own names, reserved beside [`NAMESPACE`].
pub const KEEPER_NAMESPACE: &str = "keeper";
/// On a `Collection`, the module that draws it.
pub const MODULE: &str = "keeper:module";
/// On any node, its place among others, lower first.
pub const PRIORITY: &str = "keeper:priority";
/// The relation from an inbox item to where it is meant to go.
pub const TARGET: &str = "keeper:target";
/// The relation from a settings node to the module's node it belongs to.
pub const CONFIGURES: &str = "keeper:configures";
/// On a task, how far it is.
pub const STATUS: &str = "keeper:status";
/// On a `Collection`, the defined tag whose members it shows.
pub const TAG: &str = "keeper:tag";
/// On a `Resource`, the names given to revisions of its file.
pub const VERSIONS: &str = "keeper:versions";
/// The relation from a parallel version to the main file.
pub const VARIANT_OF: &str = "keeper:variant_of";
/// With a generated text, what it was made from when that is no document of
/// the domain's own; reserved for model text.
pub const SOURCE_KIND: &str = "keeper:source_kind";
/// On a `Resource`, whether its file's text was written in keeper's own editor
/// at the person's hand (D-59).
pub const WRITTEN: &str = "keeper:written";
/// The relation from a page to the one that replaces it (OKF 0.3).
pub const SUPERSEDED_BY: &str = "okf:superseded_by";
/// The text of a page's `stale_after` as written.
pub const STALE_AFTER: &str = "okf:stale_after";
/// The address of what a page describes.
pub const RESOURCE: &str = "okf:resource";
/// On a `Resource`, the canonical lowercase RFC 6838 media type (`type/subtype`).
pub const MIME: &str = "keeper:mime";
/// On any node, when its subject was created (strict RFC 3339).
pub const CREATED_AT: &str = "keeper:created_at";
/// On any node, when its subject was last modified (strict RFC 3339).
pub const MODIFIED_AT: &str = "keeper:modified_at";
/// On a `Resource`, the size of its file in bytes.
pub const SIZE: &str = "keeper:size";
/// On any node, the author or creator of its subject.
pub const AUTHOR: &str = "keeper:author";
/// On a `Resource` or `Collection`, structured extracted or inferred metadata.
pub const META: &str = "keeper:meta";
/// [`PRIORITY`]'s range, both ends included.
pub const PRIORITY_MIN: i64 = 0;
/// See [`PRIORITY_MIN`].
pub const PRIORITY_MAX: i64 = 99;
/// The most bytes of a [`MODULE`] id.
pub const MAX_MODULE_BYTES: usize = 64;
/// The values of [`STATUS`].
pub const STATUSES: [&str; 4] = ["open", "doing", "done", "dropped"];
/// The most names a file's versions may have ([`VERSIONS`]).
pub const MAX_VERSION_NAMES: usize = 50;
/// The most characters of such a name.
pub const MAX_VERSION_NAME_CHARS: usize = 60;
/// [`SOURCE_KIND`]'s one value: a recording's own transcript.
pub const CONVERSATION: &str = "conversation";
/// The most levels (`topic/subtopic`) of a [`TAG`].
pub const MAX_TAG_LEVELS: usize = 2;
/// The most bytes of a [`MIME`] media type.
pub const MAX_MIME_BYTES: usize = 128;
/// The most bytes of a [`CREATED_AT`] or [`MODIFIED_AT`] RFC 3339 timestamp.
pub const MAX_TIMESTAMP_BYTES: usize = 64;
/// [`SIZE`]'s lower bound.
pub const SIZE_MIN: u64 = 0;
/// [`SIZE`]'s upper bound (KG1 safe integer ceiling `2^53 - 1`).
pub const SIZE_MAX: u64 = 9_007_199_254_740_991;
/// The most UTF-8 bytes of an [`AUTHOR`] string.
pub const MAX_AUTHOR_BYTES: usize = 512;
/// The most canonical JSON bytes of a [`META`] object.
pub const MAX_META_BYTES: usize = 16_384;

const BASE: u32 = 37;

/// The profile file, read.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    pub profile: String,
    pub version: u32,
    pub namespace: String,
    pub reserved_namespaces: Vec<String>,
    pub grammar: Grammar,
    pub kg1: Kg1,
    pub order_key: OrderKey,
    pub importance: Importance,
    pub priority: Priority,
    pub module: Module,
    pub status: Status,
    pub source_kind: SourceKind,
    pub tag: Tag,
    pub written: Written,
    pub resource: Resource,
    pub versions: Versions,
    pub mime: Mime,
    pub created_at: Timestamp,
    pub modified_at: Timestamp,
    pub size: Size,
    pub author: Author,
    pub meta: Meta,
    pub names: Vec<ProfileName>,
    pub model_text: ModelText,
}

/// The name grammar as the file states it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Grammar {
    pub part: String,
    pub form: String,
    pub max_bytes: usize,
    /// KG1's un-namespaced names the grammar does not bind (`order_key`).
    pub exempt: Vec<String>,
}

/// KG1's reserved names, which the profile names and defines nothing in
/// place of.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Kg1 {
    pub kinds: Vec<String>,
    pub relations: Vec<String>,
    pub edge_properties: Vec<String>,
}

/// The order key's rules as the file states them.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrderKey {
    pub property: String,
    pub alphabet: String,
    pub min_length: usize,
    pub max_length: usize,
    pub never_ends_with: String,
    pub between: String,
    pub respace: String,
    pub number_width: usize,
    pub rank_digits: usize,
    pub unnumbered_prefix: String,
    pub unnumbered_rank_digits: usize,
    pub title_prefix_max_digits: usize,
}

/// `okf:importance`'s range.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Importance {
    pub property: String,
    pub min: i64,
    pub max: i64,
}

/// `keeper:priority`'s range.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Priority {
    pub property: String,
    pub min: i64,
    pub max: i64,
}

/// `keeper:module`'s grammar: an open set of one-word ids.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Module {
    pub property: String,
    pub pattern: String,
    pub max_bytes: usize,
}

/// `keeper:status`'s closed set.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Status {
    pub property: String,
    pub values: Vec<String>,
}

/// `keeper:source_kind`'s closed set.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceKind {
    pub property: String,
    pub values: Vec<String>,
}

/// `keeper:tag`'s bound; its text is [`tag::normalise`]'s.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tag {
    pub property: String,
    pub max_levels: usize,
}

/// `keeper:written`'s two values.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Written {
    pub property: String,
    pub values: Vec<bool>,
}

/// `okf:resource`'s text: what the grammar of a `$locator` admits
/// ([`crate::locator::check_text`]).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resource {
    pub property: String,
    pub grammar: String,
    pub max_bytes: usize,
}

/// `keeper:versions`' bounds: a list of `{revision, name}`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Versions {
    pub property: String,
    pub max_names: usize,
    pub max_name_chars: usize,
}

/// `keeper:mime`'s bound: a canonical lowercase RFC 6838 `type/subtype`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mime {
    pub property: String,
    pub max_bytes: usize,
}

/// `keeper:created_at` and `keeper:modified_at`: strict RFC 3339 timestamps.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Timestamp {
    pub property: String,
    pub max_bytes: usize,
}

/// `keeper:size`'s range in bytes.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Size {
    pub property: String,
    pub min: u64,
    pub max: u64,
}

/// `keeper:author`'s bound.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Author {
    pub property: String,
    pub max_bytes: usize,
}

/// `keeper:meta`'s bound in canonical JSON bytes.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Meta {
    pub property: String,
    pub max_bytes: usize,
}

/// What a name defines, as `$definition.of` states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Of {
    Kind,
    Relation,
    Property,
}

impl Of {
    /// The `$definition.of` value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kind => "kind",
            Self::Relation => "relation",
            Self::Property => "property",
        }
    }
}

/// Where a property sits: the profile's own distinction, which a
/// `$definition` does not carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum On {
    Node,
    Edge,
}

/// One name of the profile.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfileName {
    pub name: String,
    pub of: Of,
    #[serde(default)]
    pub on: Option<On>,
    /// The kinds that may carry a property; absent, any kind may. Not part
    /// of [`ProfileName::definition`]: the meaning says it in words.
    #[serde(default)]
    pub kinds: Option<Vec<String>>,
    #[serde(default)]
    pub from: Option<Vec<String>>,
    #[serde(default)]
    pub to: Option<Vec<String>>,
    /// `model_text` for the names reserved for text a model writes.
    #[serde(default)]
    pub reserved_for: Option<String>,
    pub meaning: String,
}

/// The places and rules reserved for text a model writes (J-1).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelText {
    pub summary: String,
    pub title: String,
    pub provenance: Vec<String>,
    /// Always null: a node's note is a content no reserved property names.
    pub note_property: Option<String>,
    pub note: String,
    pub rules: Vec<String>,
}

impl Profile {
    /// The pinned profile ([`PROFILE_JSON`]).
    pub fn pinned() -> Result<Self, serde_json::Error> {
        serde_json::from_str(PROFILE_JSON)
    }

    /// The profile name `name`, if the profile defines it.
    #[must_use]
    pub fn name(&self, name: &str) -> Option<&ProfileName> {
        self.names.iter().find(|entry| entry.name == name)
    }

    /// The `keeper:` name `name`, if the profile defines it as `of`.
    fn keeper_name(&self, name: &str, of: Of) -> Option<&ProfileName> {
        name.split_once(':')
            .filter(|(namespace, _)| *namespace == KEEPER_NAMESPACE)?;
        self.name(name).filter(|entry| entry.of == of)
    }

    /// Check the `keeper:` properties of one node of `kind`: each on a kind
    /// that carries it, with a value its rule admits; and the text of
    /// [`RESOURCE`]. Every other name passes, a `keeper:` one the profile does
    /// not define included: whether a name is declared is not judged here.
    pub fn check_node(&self, kind: &str, properties: &Value) -> Result<(), Refusal> {
        let members = properties.as_object().ok_or(Refusal::InvalidChange)?;
        for (key, value) in members {
            if key == RESOURCE && !admits_resource(value) {
                return Err(Refusal::InvalidChange);
            }
            let Some(entry) = self.keeper_name(key, Of::Property) else {
                continue;
            };
            let kind_ok = entry.kinds.as_deref().is_none_or(|kinds| has(kinds, kind));
            let value_ok = match key.as_str() {
                PRIORITY => admits_priority(value),
                MODULE => admits_module(value),
                STATUS => admits_status(value),
                TAG => admits_tag(value),
                SOURCE_KIND => admits_source_kind(value),
                WRITTEN => admits_written(value),
                VERSIONS => admits_versions(value),
                MIME => admits_mime(value),
                CREATED_AT | MODIFIED_AT => admits_timestamp(value),
                SIZE => admits_size(value),
                AUTHOR => admits_author(value),
                META => admits_meta(value),
                _ => true,
            };
            if !(kind_ok && value_ok) {
                return Err(Refusal::InvalidChange);
            }
        }
        Ok(())
    }

    /// Check one edge of a `keeper:` relation against the kinds of its two
    /// endpoints. Every other relation passes, as in [`Self::check_node`]:
    /// an `okf:` relation's `from` and `to` were never enforced.
    pub fn check_edge(
        &self,
        relation: &str,
        from_kind: &str,
        to_kind: &str,
    ) -> Result<(), Refusal> {
        let Some(entry) = self.keeper_name(relation, Of::Relation) else {
            return Ok(());
        };
        let admits = |kinds: &Option<Vec<String>>, kind| {
            kinds.as_deref().is_none_or(|kinds| has(kinds, kind))
        };
        if admits(&entry.from, from_kind) && admits(&entry.to, to_kind) {
            Ok(())
        } else {
            Err(Refusal::InvalidChange)
        }
    }
}

fn has(kinds: &[String], kind: &str) -> bool {
    kinds.iter().any(|k| k == kind)
}

impl ProfileName {
    /// The `$definition` of this name's `Vocabulary` node: `{defines, of,
    /// status: active, schema}`, the schema holding the meaning and the
    /// profile's own placement — stored data, never executed.
    #[must_use]
    pub fn definition(&self) -> Value {
        let mut schema =
            json!({ "meaning": self.meaning, "profile": NAMESPACE, "version": VERSION });
        if let Some(on) = self.on {
            schema["on"] = json!(match on {
                On::Node => "node",
                On::Edge => "edge",
            });
        }
        if let Some(from) = &self.from {
            schema["from"] = json!(from);
        }
        if let Some(to) = &self.to {
            schema["to"] = json!(to);
        }
        json!({
            "defines": self.name,
            "of": self.of.as_str(),
            "status": "active",
            "schema": schema,
        })
    }

    /// The `properties` of this name's `Vocabulary` node.
    #[must_use]
    pub fn vocabulary_properties(&self) -> Value {
        json!({ DEFINITION_MEMBER: self.definition() })
    }
}

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

fn is_part(part: &str) -> bool {
    let mut bytes = part.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The profile's grammar: `<namespace>:<name>`, each part `[a-z][a-z0-9_]*`,
/// at most [`MAX_NAME_BYTES`] in all.
#[must_use]
pub fn is_name(name: &str) -> bool {
    name.len() <= MAX_NAME_BYTES
        && name
            .split_once(':')
            .is_some_and(|(namespace, rest)| is_part(namespace) && is_part(rest))
}

/// Whether `name` would shadow a reserved name: a reserved kind or
/// relationship, a structural or assertion field, or a reserved member.
#[must_use]
pub fn shadows_reserved(name: &str) -> bool {
    RESERVED_KINDS.contains(&name)
        || RESERVED_RELATIONS.contains(&name)
        || is_structural_field(name)
        || RESERVED_MEMBERS.contains(&name)
}

/// A name the profile or the import may write: in the grammar, a KG1 custom
/// name, and shadowing nothing reserved.
#[must_use]
pub fn admits_name(name: &str) -> bool {
    is_name(name) && is_custom_name(name) && !shadows_reserved(name)
}

/// `okf:importance`: an integer from [`IMPORTANCE_MIN`] to
/// [`IMPORTANCE_MAX`].
#[must_use]
pub fn admits_importance(value: &Value) -> bool {
    value
        .as_i64()
        .is_some_and(|v| (IMPORTANCE_MIN..=IMPORTANCE_MAX).contains(&v))
}

/// `keeper:priority`: an integer from [`PRIORITY_MIN`] to [`PRIORITY_MAX`],
/// `50.0` being `50` ([`crate::value`]).
#[must_use]
pub fn admits_priority(value: &Value) -> bool {
    value.as_f64().is_some_and(|v| {
        v.fract() == 0.0 && (PRIORITY_MIN as f64..=PRIORITY_MAX as f64).contains(&v)
    })
}

/// `keeper:module`: one word `[a-z][a-z0-9]*` of at most
/// [`MAX_MODULE_BYTES`]. The set is open: an id no build knows is admitted.
#[must_use]
pub fn admits_module(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|id| id.len() <= MAX_MODULE_BYTES && is_part(id) && !id.contains('_'))
}

/// `keeper:status`: one of [`STATUSES`].
#[must_use]
pub fn admits_status(value: &Value) -> bool {
    value.as_str().is_some_and(|v| STATUSES.contains(&v))
}

/// `keeper:source_kind`: [`CONVERSATION`].
#[must_use]
pub fn admits_source_kind(value: &Value) -> bool {
    value.as_str() == Some(CONVERSATION)
}

/// `keeper:written`: a boolean.
#[must_use]
pub fn admits_written(value: &Value) -> bool {
    value.is_boolean()
}

/// `keeper:versions`: a list of at most [`MAX_VERSION_NAMES`] objects
/// `{revision, name}` and nothing beside them, each revision (the entry's, a
/// decimal text from `"1"`) and each name once. A name has 1 to
/// [`MAX_VERSION_NAME_CHARS`] characters, no white space at its ends and no
/// control character; two that differ in case alone are one.
#[must_use]
pub fn admits_versions(value: &Value) -> bool {
    let (mut revisions, mut names) = (BTreeSet::new(), BTreeSet::new());
    value.as_array().is_some_and(|list| {
        list.len() <= MAX_VERSION_NAMES
            && list.iter().all(|entry| {
                let text = |member| entry.get(member).and_then(Value::as_str);
                let (Some(revision), Some(name)) = (text("revision"), text("name")) else {
                    return false;
                };
                entry.as_object().is_some_and(|members| members.len() == 2)
                    && is_revision(revision)
                    && is_version_name(name)
                    && revisions.insert(revision)
                    && names.insert(lower(name))
            })
    })
}

/// A version's name as it is compared, each character put in lower case by
/// itself.
fn lower(name: &str) -> String {
    name.chars().flat_map(char::to_lowercase).collect()
}

fn is_revision(text: &str) -> bool {
    !text.starts_with('0')
        && text.bytes().all(|b| b.is_ascii_digit())
        && text.parse::<u64>().is_ok()
}

/// Whether a person may give a version this name.
#[must_use]
pub fn is_version_name(name: &str) -> bool {
    (1..=MAX_VERSION_NAME_CHARS).contains(&name.chars().count())
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

/// `okf:resource`: a text the grammar of a `$locator` admits, so an address
/// with a credential in it never reaches the graph as one.
#[must_use]
pub fn admits_resource(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        text.len() <= locator::MAX_LOCATOR_BYTES && locator::check_text(text).is_ok()
    })
}

/// `keeper:tag`: a tag already in its canonical text ([`tag::normalise`]),
/// of at most [`MAX_TAG_LEVELS`] levels.
#[must_use]
pub fn admits_tag(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        tag::normalise(text).as_deref() == Some(text) && text.split('/').count() <= MAX_TAG_LEVELS
    })
}

fn is_mime_part(part: &str) -> bool {
    let mut bytes = part.bytes();
    let first = bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    first
        && bytes.all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(
                    b,
                    b'!' | b'#' | b'$' | b'&' | b'^' | b'_' | b'.' | b'+' | b'-'
                )
        })
}

/// `keeper:mime`: a canonical lowercase RFC 6838 `type/subtype` without
/// parameters, of at most [`MAX_MIME_BYTES`] bytes.
#[must_use]
pub fn admits_mime(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        text.len() <= MAX_MIME_BYTES
            && text
                .split_once('/')
                .is_some_and(|(kind, subtype)| is_mime_part(kind) && is_mime_part(subtype))
    })
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_digits(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(bytes).ok()?.parse::<u32>().ok()
}

/// `keeper:created_at` and `keeper:modified_at`: a strict canonical RFC 3339
/// date-time string (`YYYY-MM-DDTHH:MM:SS(.frac)?(Z|[+-]HH:MM)`), uppercase
/// `T` and `Z`, valid calendar date, up to 9 fractional digits, of at most
/// [`MAX_TIMESTAMP_BYTES`] bytes.
#[must_use]
pub fn admits_timestamp(value: &Value) -> bool {
    let Some(text) = value.as_str() else {
        return false;
    };
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes.len() > MAX_TIMESTAMP_BYTES {
        return false;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return false;
    }
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        parse_digits(&bytes[0..4]),
        parse_digits(&bytes[5..7]),
        parse_digits(&bytes[8..10]),
        parse_digits(&bytes[11..13]),
        parse_digits(&bytes[14..16]),
        parse_digits(&bytes[17..19]),
    ) else {
        return false;
    };
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return false;
    }
    let mut rest = &bytes[19..];
    if let Some(after_dot) = rest.strip_prefix(b".") {
        let digits = after_dot.iter().take_while(|b| b.is_ascii_digit()).count();
        if !(1..=9).contains(&digits) {
            return false;
        }
        rest = &after_dot[digits..];
    }
    if rest == b"Z" {
        return true;
    }
    if rest.len() != 6 || !matches!(rest[0], b'+' | b'-') || rest[3] != b':' {
        return false;
    }
    let (Some(off_h), Some(off_m)) = (parse_digits(&rest[1..3]), parse_digits(&rest[4..6])) else {
        return false;
    };
    off_h <= 23 && off_m <= 59
}

/// `keeper:size`: a non-negative safe integer in [`SIZE_MIN`]..=[`SIZE_MAX`].
#[must_use]
pub fn admits_size(value: &Value) -> bool {
    if let Some(u) = value.as_u64() {
        (SIZE_MIN..=SIZE_MAX).contains(&u)
    } else if let Some(i) = value.as_i64() {
        i >= 0 && (SIZE_MIN..=SIZE_MAX).contains(&(i as u64))
    } else if let Some(f) = value.as_f64() {
        f.is_finite() && f.fract() == 0.0 && (SIZE_MIN as f64..=SIZE_MAX as f64).contains(&f)
    } else {
        false
    }
}

/// `keeper:author`: a non-empty trimmed UTF-8 string of at most
/// [`MAX_AUTHOR_BYTES`] bytes with no control, BOM (`U+FEFF`), or
/// line/paragraph separator (`U+2028`/`U+2029`) characters.
#[must_use]
pub fn admits_author(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        !text.is_empty()
            && text.len() <= MAX_AUTHOR_BYTES
            && text.trim() == text
            && !text
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{FEFF}' | '\u{2028}' | '\u{2029}'))
    })
}

/// `keeper:meta`: a KG1-valid JSON object (never a top-level `$ref` wrapper,
/// which would claim an owned content row) of at most [`MAX_META_BYTES`]
/// canonical bytes.
#[must_use]
pub fn admits_meta(value: &Value) -> bool {
    value.is_object()
        && crate::value::typed_ref(value).is_ok_and(|r| r.is_none())
        && crate::value::check_properties(&json!({ META: value })).is_ok()
        && crate::value::canonical(value).is_ok_and(|bytes| bytes.len() <= MAX_META_BYTES)
}

// ---------------------------------------------------------------------------
// The mark `keeper:written`
// ---------------------------------------------------------------------------

/// Who sends a graph change: what its event records of them, and the kind and
/// the own person of the domain, from the accounts map.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sender {
    pub origin_class: String,
    /// `approval_basis.basis`.
    pub basis: String,
    pub actor_id: String,
    /// `general`, `personal` or `group`.
    pub domain_kind: String,
    /// The person a personal domain belongs to.
    pub domain_person: Option<String>,
}

impl Sender {
    /// Whether this is a person's own direct change; in a personal domain,
    /// its own person's. Anything else, an unknown word included, is not.
    fn is_the_person(&self) -> bool {
        self.basis == "direct" && self.is_a_persons_act()
    }

    /// Whether a person sent the change, directly or as the decision on a
    /// proposal; in a personal domain, its own person.
    fn is_a_persons_act(&self) -> bool {
        self.origin_class == "human"
            && matches!(self.basis.as_str(), "direct" | "proposal")
            && match self.domain_kind.as_str() {
                "personal" => self.domain_person.as_deref() == Some(self.actor_id.as_str()),
                "group" | "general" => true,
                _ => false,
            }
    }
}

/// The value of [`WRITTEN`] on a node image.
fn marked(node: &Map<String, Value>) -> Option<&Value> {
    node.get("properties")?.get(WRITTEN)
}

/// Whether a change that takes a node from the image `before` (none when it
/// creates it) to `after` sets [`WRITTEN`]: it writes the mark, or it makes a
/// mark that stands count for a file it did not count for — the node is
/// pointed at another file, or an archived one is active again.
#[must_use]
pub fn sets_mark(before: Option<&Map<String, Value>>, after: &Map<String, Value>) -> bool {
    let active = |node: &Map<String, Value>| node.get("lifecycle") == Some(&json!("active"));
    let Some(value) = marked(after) else {
        return false;
    };
    let Some(before) = before.filter(|node| marked(node) == Some(value)) else {
        return true;
    };
    value != &json!(false)
        && (file_ref::named(before) != file_ref::named(after) || (active(after) && !active(before)))
}

/// Whether `sender` may bring a node from `before` to `after` as far as
/// [`WRITTEN`] goes; a server refuses `forbidden` what this does not admit.
///
/// Setting it ([`sets_mark`]) is a person's own direct change alone, and `true`
/// is set only with the node it is made with: whoever adds it to a node that
/// stands, or points a marked node at another file, would vouch for a text that
/// may have come from anywhere, the undoing of a mark's removal included. An
/// archived marked node may come back for the file it had. Leaving the mark as
/// it is and taking it away are anyone's who may change the node.
#[must_use]
pub fn admits_mark(
    before: Option<&Map<String, Value>>,
    after: &Map<String, Value>,
    sender: &Sender,
) -> bool {
    if !sets_mark(before, after) {
        return true;
    }
    let comes_back = |before: &Map<String, Value>| {
        marked(before) == marked(after) && file_ref::named(before) == file_ref::named(after)
    };
    sender.is_the_person()
        && (marked(after) == Some(&json!(false)) || before.is_none_or(comes_back))
}

// ---------------------------------------------------------------------------
// The names of versions
// ---------------------------------------------------------------------------

/// The value of [`VERSIONS`] on a node image.
fn versions(node: &Map<String, Value>) -> Option<&Value> {
    node.get("properties")?.get(VERSIONS)
}

/// The names of a [`VERSIONS`] value, each with its revision, in the one form
/// they are compared in; `None` for a value of another shape.
fn names(value: &Value) -> Option<BTreeSet<(&str, String)>> {
    let list = value.as_array().filter(|_| admits_versions(value))?.iter();
    list.map(|entry| Some((entry["revision"].as_str()?, lower(entry["name"].as_str()?))))
        .collect()
}

/// Whether a change that takes a node from the image `before` (none when it
/// creates it) to `after` takes the name of a version away: a name is gone, or
/// stands at another revision, or the node with its names points at another
/// file. So does any change of a value whose names nobody can read: while it
/// stands it keeps every version of the file.
#[must_use]
pub fn takes_name(before: Option<&Map<String, Value>>, after: &Map<String, Value>) -> bool {
    let Some((before, value)) = before.and_then(|node| Some((node, versions(node)?))) else {
        return false;
    };
    let same_file = file_ref::named(before) == file_ref::named(after);
    if same_file && versions(after) == Some(value) {
        return false;
    }
    let Some(names_before) = names(value) else {
        return true;
    };
    let names_after = versions(after).and_then(names).unwrap_or_default();
    !names_before.is_empty() && !(same_file && names_before.is_subset(&names_after))
}

/// Whether `sender` may bring a node from `before` to `after` as far as the
/// names of [`VERSIONS`] go; a server refuses `forbidden` what this does not
/// admit.
///
/// A name keeps its version for ever, so taking one away ([`takes_name`]) is a
/// person's act alone, in a personal domain its own person's: their own direct
/// change, or their approval of what an agent, a tool or a job proposed. Giving
/// a name is anyone's who may change the node.
#[must_use]
pub fn admits_names(
    before: Option<&Map<String, Value>>,
    after: &Map<String, Value>,
    sender: &Sender,
) -> bool {
    !takes_name(before, after) || sender.is_a_persons_act()
}

// ---------------------------------------------------------------------------
// Order keys
// ---------------------------------------------------------------------------

fn digit(byte: u8) -> Option<u32> {
    ALPHABET.iter().position(|&a| a == byte).map(|i| i as u32)
}

/// An order key: 1–[`MAX_KEY_LEN`] characters of [`ALPHABET`], never ending
/// in `-`.
#[must_use]
pub fn is_order_key(key: &str) -> bool {
    (1..=MAX_KEY_LEN).contains(&key.len())
        && key.bytes().all(|b| digit(b).is_some())
        && !key.ends_with('-')
}

/// A fixed-length base-37 number, most significant digit first, with one
/// extra leading digit of headroom.
type Num = Vec<u32>;

fn num_of(key: &[u8], len: usize) -> Num {
    let mut n = vec![0; len + 1];
    for (i, &b) in key.iter().take(len).enumerate() {
        n[i + 1] = digit(b).unwrap_or(0);
    }
    n
}

fn add_one(n: &mut Num) {
    for d in n.iter_mut().rev() {
        *d += 1;
        if *d < BASE {
            return;
        }
        *d = 0;
    }
}

fn sub_one(n: &mut Num) {
    for d in n.iter_mut().rev() {
        if *d > 0 {
            *d -= 1;
            return;
        }
        *d = BASE - 1;
    }
}

fn power(len: usize) -> Num {
    let mut n = vec![0; len + 1];
    n[0] = 1;
    n
}

/// `floor((a + b) / 2)`, `a` and `b` of the same length.
fn middle(a: &Num, b: &Num) -> Num {
    let mut sum = vec![0; a.len()];
    let mut carry = 0;
    for i in (0..a.len()).rev() {
        let s = a[i] + b[i] + carry;
        sum[i] = s % BASE;
        carry = s / BASE;
    }
    // carry is 0: both are below 37^(len) with headroom.
    let mut rem = 0;
    for d in &mut sum {
        let cur = rem * BASE + *d;
        *d = cur / 2;
        rem = cur % 2;
    }
    sum
}

fn last_digit(n: &Num) -> u32 {
    n.last().copied().unwrap_or(0)
}

fn text_of(n: &Num) -> String {
    n[1..]
        .iter()
        .map(|&d| ALPHABET[d as usize] as char)
        .collect()
}

/// The key strictly between two neighbours (`None` for an open end: before
/// the first, after the last). At the shortest length at which a key between
/// them exists, the middle of the keys of that length between them, rounded
/// down; a middle ending in `-` moves one down (to a key ending in `z`), or
/// one up when that would reach the lower neighbour. `None` when no key of
/// at most [`MAX_KEY_LEN`] fits, or the neighbours are not in order — two
/// equal keys included.
#[must_use]
pub fn between(lo: Option<&str>, hi: Option<&str>) -> Option<String> {
    if lo.is_some_and(|k| !is_order_key(k)) || hi.is_some_and(|k| !is_order_key(k)) {
        return None;
    }
    if let (Some(lo), Some(hi)) = (lo, hi) {
        if lo >= hi {
            return None;
        }
    }
    for len in 1..=MAX_KEY_LEN {
        // `first` is the smallest key of this length above `lo`; `end` is
        // the first one that is not below `hi`.
        let first = match lo {
            None => vec![0; len + 1],
            Some(lo) if lo.len() >= len => {
                let mut n = num_of(lo.as_bytes(), len);
                add_one(&mut n);
                n
            }
            Some(lo) => num_of(lo.as_bytes(), len),
        };
        let end = match hi {
            None => power(len),
            Some(hi) if hi.len() > len => {
                let mut n = num_of(hi.as_bytes(), len);
                add_one(&mut n);
                n
            }
            Some(hi) => num_of(hi.as_bytes(), len),
        };
        if first >= end {
            continue;
        }
        let mut second = first.clone();
        add_one(&mut second);
        let exists = last_digit(&first) != 0 || second < end;
        if !exists {
            continue;
        }
        let mut last = end.clone();
        sub_one(&mut last);
        let mut key = middle(&first, &last);
        if last_digit(&key) == 0 {
            if key > first {
                sub_one(&mut key);
            } else {
                add_one(&mut key);
            }
        }
        return Some(text_of(&key));
    }
    None
}

/// `n` keys in order strictly between `lo` and `hi`, the middle placed first.
fn spread(lo: Option<&str>, hi: Option<&str>, n: usize) -> Option<Vec<String>> {
    if n == 0 {
        return Some(Vec::new());
    }
    let mid = between(lo, hi)?;
    let k = n / 2;
    let mut keys = spread(lo, Some(&mid), k)?;
    let right = spread(Some(&mid), hi, n - k - 1)?;
    keys.push(mid);
    keys.extend(right);
    Some(keys)
}

/// A new member's key, and the neighbours re-keyed to make room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Insertion {
    /// The new member's key.
    pub key: String,
    /// `(index in the siblings, new key)` for each neighbour re-keyed, in
    /// index order; empty when [`between`] found a key.
    pub rekeyed: Vec<(usize, String)>,
}

/// Insert a member at position `at` among `siblings` (their keys, in order;
/// equal keys allowed). The key between the neighbours when one fits;
/// otherwise the fewest neighbours around `at` are re-keyed in the same
/// change, the window balanced around `at` with its left side first, so the
/// order holds and no other member changes. `None` only when the whole
/// collection could not be keyed.
#[must_use]
pub fn insert_at(siblings: &[&str], at: usize) -> Option<Insertion> {
    if at > siblings.len() {
        return None;
    }
    let left_of = |i: usize| (i > 0).then(|| siblings[i - 1]);
    if let Some(key) = between(left_of(at), siblings.get(at).copied()) {
        return Some(Insertion {
            key,
            rekeyed: Vec::new(),
        });
    }
    for width in 1..=siblings.len() {
        let mut splits: Vec<(usize, usize)> = (0..=width)
            .map(|left| (left, width - left))
            .filter(|&(left, right)| left <= at && right <= siblings.len() - at)
            .collect();
        splits.sort_by_key(|&(left, right)| (left.abs_diff(right), std::cmp::Reverse(left)));
        for (left, right) in splits {
            let lo = left_of(at - left);
            let hi = siblings.get(at + right).copied();
            let Some(keys) = spread(lo, hi, width + 1) else {
                continue;
            };
            let mut rekeyed = Vec::new();
            for (offset, key) in keys.iter().enumerate() {
                let index = match offset.cmp(&left) {
                    std::cmp::Ordering::Less => at - left + offset,
                    std::cmp::Ordering::Equal => continue,
                    std::cmp::Ordering::Greater => at + offset - left - 1,
                };
                if siblings[index] != key {
                    rekeyed.push((index, key.clone()));
                }
            }
            return Some(Insertion {
                key: keys[left].clone(),
                rekeyed,
            });
        }
    }
    None
}

// ---------------------------------------------------------------------------
// The number rule
// ---------------------------------------------------------------------------

/// A member's number as an order key, whichever siblings exist: a leading
/// date `yyyy-mm-dd` (separators `-`, `_` or `.`, no digit after it) as its
/// eight digits joined; else the first run of digits, at most
/// [`NUMBER_WIDTH`], left-padded with `0`. `None` for a name that does not
/// start with a digit, or whose run is longer.
#[must_use]
pub fn number_key(name: &str) -> Option<String> {
    let b = name.as_bytes();
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|s| s.iter().all(u8::is_ascii_digit));
    let sep = |i: usize| b.get(i).is_some_and(|c| matches!(c, b'-' | b'_' | b'.'));
    if digits(0..4)
        && sep(4)
        && digits(5..7)
        && sep(7)
        && digits(8..10)
        && !b.get(10).is_some_and(u8::is_ascii_digit)
    {
        return Some(format!("{}{}{}", &name[0..4], &name[5..7], &name[8..10]));
    }
    let run = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if run == 0 || run > NUMBER_WIDTH {
        return None;
    }
    Some(format!("{:0>width$}", &name[..run], width = NUMBER_WIDTH))
}

fn ranked(base: &str, rank: usize) -> Option<String> {
    (rank < 10_usize.pow(RANK_DIGITS as u32))
        .then(|| format!("{base}-{rank:0width$}", width = RANK_DIGITS))
}

/// The seed keys of one collection's members, in `names`' order: a number
/// only one member has is its key; members sharing one take it with `-` and
/// their rank in name order (`-001`, `-002`, …); members with no number take
/// [`UNNUMBERED_PREFIX`] and their rank among them in name order (`z00001`),
/// after every numbered one. `None` where a rank outgrows its digits.
#[must_use]
pub fn seed_keys(names: &[&str]) -> Vec<Option<String>> {
    let numbers: Vec<Option<String>> = names.iter().map(|name| number_key(name)).collect();
    names
        .iter()
        .zip(&numbers)
        .map(|(name, number)| {
            let rank = |same: &dyn Fn(&Option<String>) -> bool| {
                names
                    .iter()
                    .zip(&numbers)
                    .filter(|(other, n)| same(n) && *other < name)
                    .count()
                    + 1
            };
            match number {
                Some(key) => {
                    let sharing = numbers.iter().filter(|n| n.as_ref() == Some(key)).count();
                    if sharing == 1 {
                        Some(key.clone())
                    } else {
                        ranked(key, rank(&|n| n.as_ref() == Some(key)))
                    }
                }
                None => {
                    let rank = rank(&|n| n.is_none());
                    (rank < 10_usize.pow(UNNUMBERED_RANK_DIGITS as u32)).then(|| {
                        format!(
                            "{UNNUMBERED_PREFIX}{rank:0width$}",
                            width = UNNUMBERED_RANK_DIGITS
                        )
                    })
                }
            }
        })
        .collect()
}

/// The key of a member that arrives after the seed, among its siblings'
/// keys; no existing key changes. With a number no sibling holds, that
/// number; with one a sibling holds, the next rank after the highest that
/// number holds (a lone number counts as rank 0). With no number, the key
/// after the last sibling, or the first unnumbered seed key when the
/// collection has none.
#[must_use]
pub fn later_key(name: &str, siblings: &[&str]) -> Option<String> {
    match number_key(name) {
        Some(base) => {
            let highest = siblings
                .iter()
                .filter_map(|key| {
                    if *key == base {
                        return Some(0);
                    }
                    let rank = key.strip_prefix(base.as_str())?.strip_prefix('-')?;
                    (rank.len() == RANK_DIGITS && rank.bytes().all(|b| b.is_ascii_digit()))
                        .then(|| rank.parse::<usize>().ok())
                        .flatten()
                })
                .max();
            match highest {
                None => Some(base),
                Some(rank) => ranked(&base, rank + 1),
            }
        }
        None => match siblings.iter().max() {
            None => seed_keys(&[name]).pop().flatten(),
            Some(last) => between(Some(last), None),
        },
    }
}

/// What a member is, for its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Member {
    Folder,
    Document,
}

/// A member's title: the drive config's title when it gives one (a bundle or
/// a listed zone); a folder's name less a number of 1–
/// [`TITLE_PREFIX_MAX_DIGITS`] digits followed by `-` and at least one more
/// character; otherwise the name as it is. A document's title is never
/// touched.
#[must_use]
pub fn title<'a>(name: &'a str, member: Member, config_title: Option<&'a str>) -> &'a str {
    if let Some(config) = config_title {
        return config;
    }
    if member == Member::Document {
        return name;
    }
    let run = name.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=TITLE_PREFIX_MAX_DIGITS).contains(&run)
        && name.as_bytes().get(run) == Some(&b'-')
        && name.len() > run + 1
    {
        return &name[run + 1..];
    }
    name
}
