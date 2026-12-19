//! The graph operations' inputs. Every one names the `(server, domain)`
//! pair it addresses at `/target`.

use schemars::JsonSchema;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::{GraphRiverLayout, GraphRiverPriority};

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

/// `graph.river` (RJ/AD-3): one frame of the river map, from the domain's
/// local replica only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct River {
    pub target: Target,
    /// The collection to frame; a member that is no collection frames its
    /// collection with it selected. The domain's root when none is named.
    #[serde(default)]
    pub focus: Option<String>,
    /// A row whose incoming `okf:links_to` edges the frame draws, with
    /// their sources' collections as stones.
    #[serde(default)]
    pub selected: Option<String>,
    #[serde(default)]
    pub layout: GraphRiverLayout,
    /// The most stones to draw: 1 to `graphRiverMaxStones` (9 with both
    /// panels open, 16 with both folded).
    #[serde(default = "nine")]
    pub budget: u32,
    /// Journey's page of the current stone's member collections, from 0.
    #[serde(default)]
    pub page: u32,
    /// Chart: member collections of the current stone whose own members
    /// are drawn as the next bank. One `--unfold` per stone on the command
    /// line (`x-cli-flag`).
    #[serde(default)]
    #[schemars(extend("x-cli-flag" = "unfold"))]
    pub unfold: Vec<String>,
    /// The lowest priority shown; lower stones and rows are counted, not
    /// drawn.
    #[serde(default)]
    pub min_priority: GraphRiverPriority,
    /// Rows per stone for every stone, over each stone's own view: 1 to
    /// `graphRiverMaxRows`.
    #[serde(default)]
    pub rows_per_stone: Option<u32>,
    /// A sort for every stone, over each stone's own view (`order`,
    /// `title`, `date` or a property key).
    #[serde(default)]
    pub sort: Option<String>,
}

/// `graph.view_node` (RJ/AD-3): the inspector's model of one node, from
/// the domain's local replica only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewNode {
    pub target: Target,
    pub node: String,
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
