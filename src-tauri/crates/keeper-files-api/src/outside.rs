//! Whose text a file in `inbox` is (D-59; `syncular/README.md`, *Whose text in
//! `inbox` an agent may read*): the person's own, or outside content.
//!
//! [`judge`] is asked of a file in one of [`INBOX_ZONES`], which are outside
//! content by their folder alone. It answers [`Verdict::Own`] only when all
//! four conditions hold:
//!
//! 1. the domain is a personal one, and the person meant is its own person;
//! 2. the file is `text/markdown` or `text/plain`;
//! 3. its active node carries `keeper:written` with the value `true`;
//! 4. every accepted operation that ever gave it bytes was that person's own.
//!
//! It fails closed: a fact that is absent, null or of a value this build does
//! not know is a condition that does not hold. A caller that cannot read a
//! fact leaves it out, and never guesses it. The function reads and writes
//! nothing; `syncular/outside-content.vectors.json` pins its answers, and
//! keeper-hq's server reproduces them. [`outside_for_an_agent`] is the same for
//! a file anywhere in a drive, as a download grant answers it.
//!
//! One rule comes before all of that: a saved panel ([`is_a_saved_panel`]) is
//! outside content by its name, in every folder and whoever saved it. Every
//! place that judges a file asks it first.

use keeper_accounts_api::DomainKind;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::drive_file::{in_a_zone, is_untrusted, untrusted_globs, INBOX_ZONES};
use crate::names::fold;
use crate::rows::OriginClass;

/// The media types of a note, exactly as the manifest writes them.
pub const TEXT_TYPES: [&str; 2] = ["text/markdown", "text/plain"];

/// The `approval_basis.basis` of a change its sender made themselves.
pub const DIRECT: &str = "direct";

/// The member a download grant that names an agent's context answers with.
pub const GRANT_MEMBER: &str = "outside_content";

/// The endings of a saved panel's files, folded: one saved state of an agent's
/// panel, and the page keeper writes about that panel.
pub const SAVED_PANEL_ENDINGS: [&str; 2] = [".panel.json", ".panel.md"];

/// Whether the file at `path` is a saved panel's (`*.panel.json`,
/// `*.panel.md`), by its own name alone and by its fold, as the drive compares
/// names. A person saved it and an agent wrote what is in it, so the author of
/// the file says nothing of its text: it is outside content for every agent,
/// wherever it lies.
#[must_use]
pub fn is_a_saved_panel(path: &str) -> bool {
    let name = fold(path.rsplit('/').next().unwrap_or(path));
    SAVED_PANEL_ENDINGS
        .iter()
        .any(|ending| name.ends_with(ending))
}

/// Whose text a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The person's own text: an agent reads it like a note elsewhere.
    Own,
    /// Outside content.
    Outside,
}

/// What is known of one file. Every member may be missing, and one that is
/// leaves the file outside content.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "Map<String, Value>")]
pub struct Facts {
    /// The file's path in its drive, now; `None` unless it was read up to the
    /// drive's root.
    pub path: Option<String>,
    /// The globs of the drive's own `[integrity]`, with or without the zones
    /// every drive has: empty when it adds none, `None` when its `_drive.toml`
    /// cannot be read.
    pub untrusted: Option<Vec<String>>,
    pub domain: Option<Domain>,
    /// The manifest's `media_type`.
    pub media_type: Option<String>,
    /// The node that names the file, `None` when none does.
    pub node: Option<Node>,
    /// Every accepted `create` and `replace` of the file since it exists,
    /// whichever command brought it; `None` when any of them, the first
    /// `create` among them, cannot be read.
    pub writes: Option<Vec<Write>>,
}

/// The file's domain, as the accounts map has it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "Map<String, Value>")]
pub struct Domain {
    pub kind: Option<DomainKind>,
    /// The actor id of the person a personal domain belongs to.
    pub person: Option<String>,
}

/// The file's node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "Map<String, Value>")]
pub struct Node {
    /// `active` or `archived`: `kg_file_refs` keeps naming an archived node.
    pub lifecycle: Option<String>,
    /// The node's `keeper:written`.
    pub written: Option<bool>,
}

/// One accepted operation that gave the file its bytes, as its event says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "Map<String, Value>")]
pub struct Write {
    pub origin_class: Option<OriginClass>,
    /// `approval_basis.basis`.
    pub basis: Option<String>,
    pub actor_id: Option<String>,
}

/// A member read as a fact: null, a value of another shape and an unknown word
/// are no fact, and never a fault of the whole.
pub(crate) fn fact<T: DeserializeOwned>(of: &Map<String, Value>, member: &str) -> Option<T> {
    serde_json::from_value(of.get(member)?.clone()).ok()
}

impl From<Map<String, Value>> for Facts {
    fn from(of: Map<String, Value>) -> Self {
        Self {
            path: fact(&of, "path"),
            untrusted: fact(&of, "untrusted"),
            domain: fact(&of, "domain"),
            media_type: fact(&of, "media_type"),
            node: fact(&of, "node"),
            writes: fact(&of, "writes"),
        }
    }
}

impl From<Map<String, Value>> for Domain {
    fn from(of: Map<String, Value>) -> Self {
        Self {
            kind: fact(&of, "kind"),
            person: fact(&of, "person"),
        }
    }
}

impl From<Map<String, Value>> for Node {
    fn from(of: Map<String, Value>) -> Self {
        Self {
            lifecycle: fact(&of, "lifecycle"),
            written: fact(&of, "written"),
        }
    }
}

impl From<Map<String, Value>> for Write {
    fn from(of: Map<String, Value>) -> Self {
        Self {
            origin_class: fact(&of, "origin_class"),
            basis: fact(&of, "basis"),
            actor_id: fact(&of, "actor_id"),
        }
    }
}

/// Whose text the file is that `facts` describe. A file in no inbox zone is
/// [`Verdict::Outside`] here: the drive's globs alone judge it, and this
/// function never vouches for what it was not made to judge.
#[must_use]
pub fn judge(facts: &Facts) -> Verdict {
    if persons_own(facts) == Some(true) {
        Verdict::Own
    } else {
        Verdict::Outside
    }
}

/// `None` where a fact is missing.
fn persons_own(facts: &Facts) -> Option<bool> {
    let domain = facts.domain.as_ref()?;
    let person = domain.person.as_deref()?;
    let node = facts.node.as_ref()?;
    let writes = facts.writes.as_deref()?;
    let path = facts.path.as_deref()?;
    Some(
        !is_a_saved_panel(path)
            && outside_by_inbox_alone(path, facts.untrusted.as_deref()?)
            && domain.kind? == DomainKind::Personal
            && !person.is_empty()
            && TEXT_TYPES.contains(&facts.media_type.as_deref()?)
            && node.lifecycle.as_deref()? == "active"
            && node.written?
            && !writes.is_empty()
            && writes.iter().all(|write| {
                write.origin_class == Some(OriginClass::Human)
                    && write.basis.as_deref() == Some(DIRECT)
                    && write.actor_id.as_deref() == Some(person)
            }),
    )
}

/// Whether `path` is outside content for no other reason than that it lies in
/// an inbox zone. A glob of the drive written exactly as one of the zones is
/// the zone; any other that matches the path is the drive's own word, which
/// nothing here lifts.
fn outside_by_inbox_alone(path: &str, own: &[String]) -> bool {
    let zones = INBOX_ZONES.map(str::to_owned);
    let others: Vec<String> = untrusted_globs(own)
        .into_iter()
        .filter(|glob| !zones.contains(glob))
        .collect();
    is_untrusted(&zones, path) && !is_untrusted(&others, path)
}

/// Whether a file anywhere in a drive is outside content for an agent: what a
/// download grant that names an agent's context answers as [`GRANT_MEMBER`].
/// A saved panel is ([`is_a_saved_panel`]), before anything else is asked. In a
/// zone or under a glob of the drive it is [`judge`]'s word, elsewhere none is
/// needed. A path or a list that could not be read is outside content.
/// What a connection says of its folder is not known here
/// (`keeper-settings-api`, `connections::untrusted`).
#[must_use]
pub fn outside_for_an_agent(facts: &Facts) -> bool {
    let (Some(path), Some(own)) = (&facts.path, &facts.untrusted) else {
        return true;
    };
    is_a_saved_panel(path)
        || ((in_a_zone(path) || is_untrusted(own, path)) && judge(facts) == Verdict::Outside)
}

/// Whether a file in a zone ([`in_a_zone`]) is outside content, for a reader of
/// a download grant's `answer`: only [`GRANT_MEMBER`] `false` says it is not.
/// Absent (an older server's answer), null or anything else says that it is.
/// In any other folder a reader without an answer goes by the drive's globs.
#[must_use]
pub fn granted_outside(answer: &Value) -> bool {
    answer.get(GRANT_MEMBER) != Some(&Value::Bool(false))
}
