//! The graph operations' inputs. Every one names the `(server, domain)`
//! pair it addresses at `/target`.

use schemars::JsonSchema;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::{
    GraphEditVm, GraphRiverLayout, GraphRiverPriority, GraphStoneMode, GraphVersionEditVm,
    LEVEL_LIMITS, RIVER_LIMITS,
};

/// The domain an operation addresses: the agents server's address and the
/// database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub server: String,
    pub domain: String,
}

/// A payload operation's input: the contract's payload object, with
/// `target` beside its own keys (the payload's keys are read by the
/// protocol's hand-written rules, `change::parse` and `proposal::parse`).
#[derive(Clone, Debug, PartialEq)]
pub struct Targeted {
    pub target: Target,
    pub payload: Map<String, Value>,
}

impl Serialize for Targeted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = self.payload.clone();
        let target = serde_json::to_value(&self.target).map_err(serde::ser::Error::custom)?;
        map.insert("target".into(), target);
        map.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Targeted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut payload = Map::deserialize(deserializer)?;
        let target = payload
            .remove("target")
            .ok_or_else(|| D::Error::missing_field("target"))?;
        let target = Target::deserialize(target).map_err(D::Error::custom)?;
        Ok(Self { target, payload })
    }
}

/// `graph.annotate` (116.5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Annotate {
    pub target: Target,
    pub entry_id: String,
    #[serde(default)]
    pub note: Option<String>,
    /// One `--tag` per tag on the command line (`x-cli-flag`, story 123.5).
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "tag"))]
    pub tags: Vec<String>,
}

/// `graph.pending`, `graph.resume`, `graph.status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TargetOnly {
    pub target: Target,
}

/// `graph.discard`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Discard {
    pub target: Target,
    pub request_id: String,
}

fn sixty() -> u64 {
    60
}

/// `graph.sync`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sync {
    pub target: Target,
    /// How long to wait for the domain's graph, in seconds.
    #[serde(default = "sixty")]
    pub wait_secs: u64,
}

fn empty_params() -> String {
    "{}".into()
}

/// `graph.query`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub target: Target,
    /// One `KG-Cypher/1` query.
    pub source: String,
    /// The query's parameters, as JSON text.
    #[serde(default = "empty_params")]
    pub params: String,
    #[serde(default)]
    pub allow_stale: bool,
}

/// What `graph.inspect` looks up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Entity {
    Node,
    Edge,
    Content,
}

/// `graph.inspect`. `entity` is read as text so that another word keeps the
/// command line's own answer (`query_unsupported`); its schema is the enum.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Inspect {
    pub target: Target,
    #[schemars(with = "Entity")]
    pub entity: String,
    pub id: String,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default)]
    pub allow_stale: bool,
}

fn zero() -> String {
    "0".into()
}

fn hundred() -> u32 {
    100
}

/// `graph.history`, `graph.unreviewed`: one page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub target: Target,
    #[serde(default = "zero")]
    pub after: String,
    #[serde(default = "hundred")]
    pub limit: u32,
}

fn two() -> u32 {
    2
}

fn fifty() -> u32 {
    50
}

/// `graph.outline` (117.5): a collection's members in order to `depth`;
/// with no `collection`, from the domain's root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Outline {
    pub target: Target,
    #[serde(default)]
    pub collection: Option<String>,
    /// 1 to 8.
    #[serde(default = "two")]
    pub depth: u32,
    /// The page cursor the previous page answered.
    #[serde(default)]
    pub after: Option<String>,
    /// 1 to 500.
    #[serde(default = "hundred")]
    pub limit: u32,
}

/// Which edges of the subject `graph.neighbours` follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    In,
    Out,
    #[default]
    Both,
}

/// `graph.neighbours` (117.5): a node's neighbours, or the nodes carrying
/// a tag — exactly one of `node` and `tag`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Neighbours {
    pub target: Target,
    #[serde(default)]
    pub node: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub direction: Direction,
    /// Edge types to follow (`HAS_TAG` for tags); every type when empty.
    /// One `--type` per type on the command line (`x-cli-flag`, story 123.5).
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "type"))]
    pub types: Vec<String>,
    #[serde(default)]
    pub after: Option<String>,
    /// 1 to 200.
    #[serde(default = "fifty")]
    pub limit: u32,
}

fn nine() -> u32 {
    9
}

/// One frame of the river map.
// What stands in `///` here is told to every agent that asks for the operation, within 6,000 bytes (B3 in
// keeper-cli's `mcp.rs`): RJ/AD-3, from the replica; the page's five are the bridge's right-bank slots
// (E02-REQ-47), and the mode is what Chart's zoom sets (E02-REQ-19).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct River {
    pub target: Target,
    /// Collection to frame (member: its collection); else root.
    #[serde(default)]
    pub focus: Option<String>,
    /// Row whose incoming links are drawn.
    #[serde(default)]
    pub selected: Option<String>,
    /// `journey` (one level) or `chart` (unfolded).
    #[serde(default)]
    pub layout: GraphRiverLayout,
    /// Max stones: 1 to `graphRiverMaxStones`.
    #[serde(default = "nine")]
    pub budget: u32,
    /// Journey page, from 0.
    #[serde(default)]
    pub page: u32,
    /// Child stones per page: 1 to 5 (default 4).
    #[serde(default)]
    pub page_size: Option<u32>,
    /// Chart: unfolded collections.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "unfold"))]
    pub unfold: Vec<String>,
    /// Lowest priority drawn.
    #[serde(default)]
    pub min_priority: GraphRiverPriority,
    /// Rows per stone: 1 to `graphRiverMaxRows`.
    #[serde(default)]
    pub rows_per_stone: Option<u32>,
    /// Sort after priority: `updated`, `date`, `title`, `order` or property.
    #[serde(default)]
    pub sort: Option<String>,
    /// Display mode for every stone, over stored view.
    #[serde(default)]
    pub mode: Option<GraphStoneMode>,
}

/// `graph.view_node` (RJ/AD-3): the inspector's model of one node, from
/// the domain's local replica only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewNode {
    pub target: Target,
    pub node: String,
}

fn find_page() -> u32 {
    RIVER_LIMITS.find_page
}

/// `graph.find` (RJ/AD-3): a search over the domain's local replica, or a
/// collection's members in order, one page of hits grouped by collection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Find {
    pub target: Target,
    /// Words to find in a node's title, description or text properties
    /// (case-insensitive for ASCII letters), 1 to 200 characters once
    /// trimmed. Without it, `collection`'s members are listed.
    #[serde(default)]
    pub text: Option<String>,
    /// Search under this collection only (its members, theirs and so on);
    /// without `text`, its own members. A topic's members (`keeper:tag`) are
    /// what it contains and what carries its tag or one below it.
    #[serde(default)]
    pub collection: Option<String>,
    /// When `collection` is set, restrict matches to its own members
    /// (`true`) or search all that lies under it (`false`): its members,
    /// theirs and so on. Omitted keeps the default: its own members when
    /// `text` is absent, all under it when `text` is present.
    #[serde(default)]
    pub direct: Option<bool>,
    /// Only nodes of this kind.
    #[serde(default)]
    pub kind: Option<String>,
    /// Only nodes that carry every one of these tags, or a tag below it:
    /// `product` finds `product/benchmarks`, never `products`. One `--tag`
    /// per tag on the command line (`x-cli-flag`).
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "tag"))]
    pub tags: Vec<String>,
    /// Only nodes that carry none of these tags, nor a tag below them. One
    /// `--exclude-tag` per tag.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "exclude-tag"))]
    pub excluded_tags: Vec<String>,
    /// Only nodes in one of these priority bands. One `--priority` per band.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "priority"))]
    pub priorities: Vec<GraphRiverPriority>,
    /// Only nodes an active edge of each of these types ends on. One
    /// `--incoming` per type.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "incoming"))]
    pub incoming: Vec<String>,
    /// Only nodes an active edge of each of these types starts from. One
    /// `--outgoing` per type.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "outgoing"))]
    pub outgoing: Vec<String>,
    /// Only nodes whose property `key` reads `value` as text, each written
    /// `key=value`. One `--property` per pair.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "property"))]
    pub properties: Vec<String>,
    /// `updated` (default, D-126), `date`, `title`, `order` or a property key, after priority.
    // `updated` (most recently updated first), `date` (newest first), `title`, `order` (the
    // drive's own order) or a property key (ascending), always after priority: lower first, and
    // what has none last. When absent, `updated` in a search; a collection's own members stand as
    // `graph.river` lists them: by the sort saved on it, else `updated` (D-126).
    #[serde(default)]
    pub sort: Option<String>,
    /// 1 to `graphFindPage`.
    #[serde(default = "find_page")]
    pub limit: u32,
    /// The page cursor the previous page answered (`next`).
    #[serde(default)]
    pub after: Option<String>,
}

/// How `graph.search` looks for words.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphSearchMode {
    /// By words and by meaning, both rankings merged.
    #[default]
    Best,
    /// By the words alone.
    Words,
    /// By meaning alone (the embedding model's vectors).
    Meaning,
}

fn search_page() -> u32 {
    30
}

/// `graph.search` (JS/AD-1): the domain's nodes and files that say or mean
/// some words, best first, from the search index this device keeps beside
/// the replica.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub target: Target,
    /// 1 to 512 characters once trimmed. `"two words"` is a phrase and
    /// `-word` leaves a word out; case and diacritics never matter.
    pub text: String,
    #[serde(default)]
    pub mode: GraphSearchMode,
    /// Only what is under this collection, at any depth.
    #[serde(default)]
    pub collection: Option<String>,
    /// Only nodes of this kind.
    #[serde(default)]
    pub kind: Option<String>,
    /// Only nodes that carry every one of these tags, or a tag below it. One
    /// `--tag` per tag.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "tag"))]
    pub tags: Vec<String>,
    /// Exclude nodes that carry any of these tags, or a tag below them. One
    /// `--exclude-tag` per tag.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "exclude-tag"))]
    pub excluded_tags: Vec<String>,
    /// Only nodes in one of these priority bands. One `--priority` per band.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "priority"))]
    pub priorities: Vec<GraphRiverPriority>,
    /// Only nodes whose property `key` reads `value` as text, each written
    /// `key=value`. One `--property` per pair.
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "property"))]
    pub properties: Vec<String>,
    /// 1 to `graphFindPage`.
    #[serde(default = "search_page")]
    pub limit: u32,
    /// The page cursor the previous page answered (`next`).
    #[serde(default)]
    pub after: Option<String>,
}

fn cypher_rows() -> u32 {
    200
}

/// `graph.cypher` (JS/AD-4): one openCypher query that only reads, over the
/// domain's graph on this device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cypher {
    pub target: Target,
    /// The query, at most 16 KiB. Clauses that write are refused.
    pub query: String,
    /// The values of its `$parameters`, as one JSON object in text, at most
    /// 256 KiB.
    #[serde(default = "empty_params")]
    pub params: String,
    /// The most rows answered: 1 to 1000.
    #[serde(default = "cypher_rows")]
    pub limit: u32,
    /// Only check the query: `problem` or nothing, and never a row.
    #[serde(default)]
    pub check: bool,
}

/// `graph.vocabulary` (JS/AD-6): the names the domain's graph uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Vocabulary {
    pub target: Target,
}

fn twenty() -> u32 {
    20
}

fn short_text() -> u32 {
    LEVEL_LIMITS.short
}

/// `graph.level`: one node at the level its caller names, with its members
/// beside it, from this device's rows as they are now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Level {
    pub target: Target,
    /// The node; the domain's root when absent.
    #[serde(default)]
    pub node: Option<String>,
    /// 0: one sentence, what it is. 1: an overview, what is in it. 2: the
    /// thing itself, a file's text or the notes written on it.
    pub level: u32,
    /// The most members of a page: 0 (none) to 50.
    #[serde(default = "twenty")]
    pub limit: u32,
    /// The page cursor the previous page answered (`next`).
    #[serde(default)]
    pub after: Option<String>,
    /// The most characters of text of a page: 1 to 32000.
    #[serde(default = "short_text")]
    pub chars: u32,
}

fn thousand() -> u32 {
    1000
}

/// `graph.notes`: what the map says of the Markdown files in one folder of a
/// drive and below it, from this device's rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Notes {
    pub target: Target,
    pub drive: String,
    /// The folder's path in the drive; the drive itself when empty.
    #[serde(default)]
    pub folder: String,
    /// The `mark` of an answer held already: where nothing moved since, only
    /// that is said.
    #[serde(default)]
    pub known: Option<String>,
    /// The page cursor the previous page answered (`next`).
    #[serde(default)]
    pub after: Option<String>,
    /// The most files of a page: 1 to 2000.
    #[serde(default = "thousand")]
    pub limit: u32,
}

/// `graph.watch` (RJ/AD-3, KD/AD-9): a tick after each replica commit that
/// changes the domain's graph rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    pub target: Target,
}

/// One edit, kept in this device's queue, or proposed from a door that
/// writes only proposals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub target: Target,
    /// The edit, as JSON on the command line (`--edit`).
    #[serde(deserialize_with = "strict_edit")]
    #[schemars(extend("x-cli-flag" = "edit"))]
    pub edit: GraphEditVm,
}

fn strict_edit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<GraphEditVm, D::Error> {
    GraphEditVm::strict(&Value::deserialize(deserializer)?).map_err(D::Error::custom)
}

/// One word on a version of a file, or on a file made from another: kept as an
/// edit of `graph.edit` is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditVersion {
    pub target: Target,
    /// What is said, as JSON on the command line (`--edit`). Only the person at
    /// keeper's own window takes a name away or puts another in its place, and no
    /// program on the socket says of what a file is a variant.
    #[serde(deserialize_with = "strict_version_edit")]
    #[schemars(extend("x-cli-flag" = "edit"))]
    pub edit: GraphVersionEditVm,
}

fn strict_version_edit<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<GraphVersionEditVm, D::Error> {
    GraphVersionEditVm::strict(&Value::deserialize(deserializer)?).map_err(D::Error::custom)
}

/// `graph.proposal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProposalRead {
    pub target: Target,
    pub proposal_id: String,
}

/// `graph.proposals` (117.3): one page of the open revisions waiting for
/// the caller, after the revision id `after`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Proposals {
    pub target: Target,
    /// The page cursor the previous page answered (`next`).
    #[serde(default)]
    pub after: Option<String>,
    /// 1 to 100.
    #[serde(default = "fifty")]
    pub limit: u32,
}

/// `graph.acknowledge`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Acknowledge {
    pub target: Target,
    pub event_id: String,
    pub delta_digest: String,
}

/// `graph.preview_reversal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventId {
    pub target: Target,
    pub event_id: String,
}

/// `graph.reverse`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reverse {
    pub target: Target,
    pub event_id: String,
    /// The per-call approval an agent's reversal needs.
    #[serde(default)]
    pub approval_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_targeted_input_is_the_payload_beside_its_target() {
        let wire = json!({"ops": [], "target": {"server": "s", "domain": "d"}});
        let input: Targeted = serde_json::from_value(wire.clone()).expect("targeted");
        assert_eq!(input.target.domain, "d");
        assert_eq!(Value::Object(input.payload.clone()), json!({"ops": []}));
        assert_eq!(serde_json::to_value(&input).expect("json"), wire);
        let missing = serde_json::from_value::<Targeted>(json!({"ops": []}));
        assert!(missing
            .expect_err("no target")
            .to_string()
            .contains("target"));
        let extra = serde_json::from_value::<Targeted>(
            json!({"target": {"server": "s", "domain": "d", "x": 1}}),
        );
        assert!(extra.is_err());
    }
}
