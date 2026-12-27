//! The river journey's view models (RJ/AD-2, RJ/AD-3): one frame of the
//! map (`graph.river`) and the inspector's model of one node
//! (`graph.view_node`), both computed by `keeper-graph`'s `river` module
//! from the domain's local replica. Data only: every decision is
//! `keeper-graph`'s; the webview lays these out over the art.
//!
//! The bounds are the contract's (`syncular/limits.json`, [`RIVER_LIMITS`]):
//! no module writes their numbers again.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{GraphNodeTextVm, GraphValueKind};

/// The contract's bounds, `syncular/limits.json`, compiled in.
const LIMITS_JSON: &str = include_str!("../../../../syncular/limits.json");

/// The river journey's bounds of `syncular/limits.json`: `graphRiver*` and
/// `graphFindPage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiverLimits {
    /// The most stones one frame draws (`graphRiverMaxStones`).
    pub max_stones: u32,
    /// The most rows one stone lists (`graphRiverMaxRows`).
    pub max_rows: u32,
    /// The most hits one `graph.find` page answers (`graphFindPage`).
    pub find_page: u32,
}

/// The bounds this build was compiled with. A `limits.json` without one of
/// the keys fails the build.
pub const RIVER_LIMITS: RiverLimits = RiverLimits {
    max_stones: contract_number(LIMITS_JSON, b"\"graphRiverMaxStones\""),
    max_rows: contract_number(LIMITS_JSON, b"\"graphRiverMaxRows\""),
    find_page: contract_number(LIMITS_JSON, b"\"graphFindPage\""),
};

/// The whole number `key` (with its quotes) names in the JSON `text`, as a
/// `u32`.
const fn contract_number(text: &str, key: &[u8]) -> u32 {
    let text = text.as_bytes();
    let mut at = 0;
    while at + key.len() <= text.len() {
        let mut matched = 0;
        while matched < key.len() && text[at + matched] == key[matched] {
            matched += 1;
        }
        if matched == key.len() {
            let mut i = at + matched;
            while i < text.len() && matches!(text[i], b' ' | b'\t' | b'\r' | b'\n' | b':') {
                i += 1;
            }
            let mut value: u32 = 0;
            let mut digits = 0;
            while i < text.len() && text[i].is_ascii_digit() {
                value = value * 10 + (text[i] - b'0') as u32;
                i += 1;
                digits += 1;
            }
            assert!(digits > 0, "syncular/limits.json: the key holds no number");
            return value;
        }
        at += 1;
    }
    panic!("syncular/limits.json does not name the key")
}

/// How the frame is laid out (RJ/AD-2): one level at a time, or the chart
/// of up to [`RiverLimits::max_stones`] stones with unfolded branches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphRiverLayout {
    #[default]
    Journey,
    Chart,
}

/// A node's priority (D-54): its `keeper:priority` read as a band — high at
/// 33 or less, low at 67 or more, normal otherwise, absent or not a valid
/// priority.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
    TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphRiverPriority {
    Low,
    #[default]
    Normal,
    High,
}

/// What a stone shows of its members (RJ/AD-5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphStoneMode {
    /// The title and counts only; the selected row and the selected row's
    /// link sources are its only rows, so their edges can be drawn.
    Title,
    /// A few members' names, collections or entries.
    Names,
    /// Ordered rows of its entries (members that are not collections).
    Records,
}

/// Where a stone stands in the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphRiverRole {
    /// The framed collection, in the river.
    Current,
    /// The collection holding it, on the left bank.
    Parent,
    /// A member collection of the current stone or of an unfolded stone.
    Child,
    /// The collection of a source of the selected row's incoming links.
    Source,
}

/// Why a property is not a person's to change in the inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphLock {
    /// Set by the file or folder the node stands for.
    Source,
    /// Written with a model's description of the node; it changes with it.
    Derived,
    /// Kept by the server (an assertion's status, a definition, a reserved
    /// member).
    Server,
    /// Not locked.
    None,
}

/// A node as the river names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphRiverNodeVm {
    pub id: String,
    pub kind: String,
    pub title: String,
    /// `keeper://d/<domain>/node/<id>` (KD/AD-8), from [`node_link`].
    pub link: String,
    pub priority: GraphRiverPriority,
    /// Its `keeper:priority`, lower first, when that is valid (0 to 99).
    pub priority_number: Option<u8>,
    /// Always null: `keeper:priority` replaced `okf:importance` (D-54). An
    /// answer keeps its members (XR-6).
    pub importance: Option<u8>,
    /// A collection's `keeper:module`, when that is a valid module id.
    pub module: Option<String>,
    /// The tag a collection's `keeper:tag` defines, when it is a topic (D-58).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tag: Option<String>,
    /// Its `okf:extra.date`, as written.
    pub date: Option<String>,
    /// The kind of its `$locator` when it stands for something outside
    /// keeper (`https`, `git`, …), which opens by that kind (D-83).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    #[ts(optional)]
    pub source: Option<String>,
    /// What it stands for in its drive (D-109). Absent for what `source` says,
    /// and where that cannot be told here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "GraphStandsFor")]
    #[ts(optional)]
    pub stands_for: Option<GraphStandsFor>,
    /// Last update in ms since 1970 (D-126).
    // Later of the node and its drive entry, when known from their event ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "i64")]
    #[ts(optional, type = "number")]
    pub updated_ms: Option<i64>,
}

/// A stone's view (RJ/AD-5): its `okf:extra.keeper.view`, each field that
/// is absent or not valid read as the layout's default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphStoneViewVm {
    pub mode: GraphStoneMode,
    /// 1 to [`RiverLimits::max_rows`].
    pub rows: u32,
    /// `updated` (default, D-126), `date`, `title`, `order` or a property key, after priority.
    // `updated` (most recently updated first), `date` (newest first), `title`, `order` (the
    // drive's own order) or a property key (ascending), always after the members' priority.
    // Where nobody chose, `updated` (D-126).
    pub sort: String,
    /// Whether `sort` was chosen: stored on the node, or asked for.
    #[serde(default)]
    pub sort_chosen: bool,
    /// Whether the node carries a view of its own (`okf:extra.keeper.view`
    /// is an object).
    pub stored: bool,
}

/// One row of a stone: a member it lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphRiverRowVm {
    pub node: GraphRiverNodeVm,
    /// The module it lies in: the nearest collection above it that has a
    /// `keeper:module`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub module: Option<GraphRiverNodeVm>,
    /// How many active `okf:links_to` edges end on it.
    pub incoming: u32,
    /// How many files are a variant of it (`keeper:variant_of`): those that lie
    /// here too are no rows of their own. Absent without any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32")]
    #[ts(optional)]
    pub variants: Option<u32>,
    /// It is the frame's selected node.
    pub selected: bool,
}

/// One stone of the frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphRiverStoneVm {
    pub node: GraphRiverNodeVm,
    pub role: GraphRiverRole,
    /// The bank it is drawn in: the id of the bank's owner (a child stone).
    pub bank: Option<String>,
    /// It is in that bank by its tag alone: the topic does not contain it, and
    /// no edge joins the two.
    #[serde(default)]
    pub tagged: bool,
    /// What it is, in a sentence: its level 0, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "GraphNodeTextVm")]
    #[ts(optional)]
    pub sentence: Option<GraphNodeTextVm>,
    /// What is in it: the current stone's level 1, when somebody wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "GraphNodeTextVm")]
    #[ts(optional)]
    pub overview: Option<GraphNodeTextVm>,
    pub view: GraphStoneViewVm,
    /// Its member collections.
    pub collections: u32,
    /// Its other members (entries).
    pub entries: u32,
    pub rows: Vec<GraphRiverRowVm>,
    /// The members its mode lists that are not rows (all of them for a
    /// `title` stone without a selected row or link source).
    pub hidden_nodes: u32,
    /// Of those, the ones below the frame's shown priority.
    pub below_priority: u32,
    /// Active `okf:links_to` edges on it or its rows whose other end is not
    /// in the frame.
    pub hidden_edges: u32,
    /// Its member collections are drawn as a bank of their own (Chart).
    pub unfolded: bool,
}

/// One bank: an owner stone's member collections drawn as stones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphRiverBankVm {
    /// The stone whose members these are.
    pub owner: String,
    /// The stones drawn, in the bank's order.
    pub stones: Vec<String>,
    /// How many member collections the owner has.
    pub total: u32,
    /// The position of the first stone drawn, in the bank's order
    /// (Journey's page).
    pub first: u32,
    /// Member collections not drawn.
    pub hidden_nodes: u32,
    /// Of those, the ones below the frame's shown priority.
    pub below_priority: u32,
    /// Active `okf:links_to` edges on the members not drawn.
    pub hidden_edges: u32,
}

/// One edge drawn between stones or rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphRiverEdgeVm {
    pub id: String,
    /// `contains` or `okf:links_to`.
    pub relation: String,
    pub from: String,
    pub to: String,
    /// The stone `from` is (or is a row of).
    pub from_stone: String,
    /// The stone `to` is (or is a row of).
    pub to_stone: String,
}

/// One frame of the river map (`graph.river`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphRiverFrameVm {
    /// Always `true`: the graph module's documents say `ok` (keeper-cli's
    /// exit code and sentence read it), a refusal being an error instead.
    pub ok: bool,
    pub domain: String,
    /// The replica's revision the frame was read at (its rows counter).
    pub revision: String,
    pub layout: GraphRiverLayout,
    /// The most stones this frame could draw.
    pub budget: u32,
    /// Journey's page of the current stone's member collections.
    pub page: u32,
    pub min_priority: GraphRiverPriority,
    /// From the domain's root to the current stone.
    pub path: Vec<GraphRiverNodeVm>,
    /// The current stone's id.
    pub focus: String,
    /// The parent stone's id (`None` at the root).
    pub parent: Option<String>,
    /// The selected node: a row, never a stone of its own.
    pub selected: Option<GraphRiverNodeVm>,
    pub stones: Vec<GraphRiverStoneVm>,
    pub banks: Vec<GraphRiverBankVm>,
    pub edges: Vec<GraphRiverEdgeVm>,
    /// Collections not drawn as stones: every bank's, and the source
    /// collections past the three drawn (a stone's rows not listed are the
    /// stone's own count).
    pub hidden_nodes: u32,
    /// Edges on drawn stones and rows that are not drawn.
    pub hidden_edges: u32,
    /// Of the collections not drawn, the ones below `min_priority` (every
    /// bank's; a stone's rows below it are the stone's own count).
    pub below_priority: u32,
}

/// One property in the inspector.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphInspectorPropertyVm {
    pub key: String,
    #[ts(type = "unknown")]
    pub value: serde_json::Value,
    /// The value as the inspector shows it.
    pub display: String,
    pub kind: GraphValueKind,
    pub lock: GraphLock,
    /// Why it is locked or not editable here, when it is either.
    pub reason: Option<String>,
    /// Whether a person may change its value here.
    pub editable: bool,
    /// `setting` or `removing` while an edit of this device waits to sync.
    pub pending: Option<String>,
}

/// Whose a change was, by the history on this device: who gave a node the
/// address it has (D-89), and who made or last changed it (D-110).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphWriter {
    /// The person this device is of, by their own hand.
    Me,
    /// Another person.
    Person,
    Agent,
    /// A program: a tool of the domain, or one whose proposal was approved.
    Tool,
}

/// What a node stands for in its drive (D-109). The list is closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphStandsFor {
    /// A file of the drive.
    File,
    /// A folder of the drive.
    Folder,
    /// The drive's settings folder, what lies directly in it, or a node that
    /// says what it configures (`keeper:configures`).
    Setting,
    /// Nothing but itself: it is in the graph alone.
    Graph,
}

/// What a node stands for: a drive's file as its `$locator` names it, a
/// drive's folder (its `kind` and its `path` alone), or something outside
/// keeper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphLocatorVm {
    pub kind: Option<String>,
    pub management: Option<String>,
    /// The locator's text (`files:<domain>/<entry_id>` for a drive's file).
    pub locator: Option<String>,
    /// The entry it names, for a drive's file.
    pub entry_id: Option<String>,
    /// Where the file or folder is in its drive, without the drive's root, which
    /// is itself `""`. Absent when a row of the way there is not on this device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    #[ts(optional)]
    pub path: Option<String>,
    pub format: Option<String>,
    /// Who wrote the address of something outside keeper; absent when that is
    /// not known here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "GraphWriter")]
    #[ts(optional)]
    pub written_by: Option<GraphWriter>,
    /// The source needs a sign-in of its own. What that sign-in is kept under
    /// is told nowhere.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub needs_sign_in: bool,
}

/// When a node was made and last changed, and by whom, by the events on this
/// device (D-110). What is not known here is absent, never guessed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphNodeTimesVm {
    /// When it was made, in ms since 1970: the date its document says
    /// (`keeper:created_at`), else when the server took the first event of its
    /// file or folder and of the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "i64")]
    #[ts(optional, type = "number")]
    pub created_ms: Option<i64>,
    /// When the server took the last event of its file or folder and of the
    /// node, in ms since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "i64")]
    #[ts(optional, type = "number")]
    pub changed_ms: Option<i64>,
    /// Whose the first event was; absent where the date is the document's, or
    /// where that event is not on this device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "GraphWriter")]
    #[ts(optional)]
    pub created_by: Option<GraphWriter>,
    /// Whose the last event was; absent where that event is not on this device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "GraphWriter")]
    #[ts(optional)]
    pub changed_by: Option<GraphWriter>,
}

/// One link ending on the inspected node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphRiverLinkVm {
    pub edge_id: String,
    /// The edge's type (`okf:links_to`, …).
    pub relation: String,
    pub source: GraphRiverNodeVm,
    /// The collection holding the source, when one does.
    pub collection: Option<GraphRiverNodeVm>,
}

/// The inspector's model of one node (`graph.view_node`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphViewNodeVm {
    /// Always `true`: the graph module's documents say `ok` (keeper-cli's
    /// exit code and sentence read it), a refusal being an error instead.
    pub ok: bool,
    pub domain: String,
    pub revision: String,
    pub node: GraphRiverNodeVm,
    pub description: Option<String>,
    /// The description as its stone says it: whose text it is, and whether it
    /// still holds. None on a node only an edit waiting to sync creates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "GraphNodeTextVm")]
    #[ts(optional)]
    pub sentence: Option<GraphNodeTextVm>,
    /// `active` or `archived`.
    pub lifecycle: String,
    /// The node's accepted revision (`None` for a node only an edit waiting
    /// to sync creates).
    pub node_revision: Option<String>,
    /// When it was made and last changed. Absent from an older keeper, and on
    /// a node only an edit waiting to sync creates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "GraphNodeTimesVm")]
    #[ts(optional)]
    pub times: Option<GraphNodeTimesVm>,
    /// The collection holding it, when one does.
    pub parent: Option<GraphRiverNodeVm>,
    pub properties: Vec<GraphInspectorPropertyVm>,
    pub tags: Vec<String>,
    /// Those of `tags` that an edit of this device takes away and that is still
    /// waiting to sync.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub tags_removing: Vec<String>,
    pub locator: Option<GraphLocatorVm>,
    /// Its incoming links (`contains` aside), the first
    /// [`GraphViewNodeVm::incoming_total`] of them at most a page.
    pub incoming: Vec<GraphRiverLinkVm>,
    pub incoming_total: u32,
    /// The files kept beside it as variants, by title, at most a hundred.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<GraphRiverNodeVm>>")]
    pub variants: Vec<GraphRiverNodeVm>,
    /// The main file it is a variant of, while there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub variant_of: Option<GraphRiverNodeVm>,
    /// What it configures (`keeper:configures`), by title, at most a hundred.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<GraphRiverNodeVm>>")]
    pub configures: Vec<GraphRiverNodeVm>,
    /// Whether a variant of it can be made: it stands for a file, in a drive
    /// that knows variants.
    #[serde(default)]
    pub can_vary: bool,
    /// A collection's view (RJ/AD-5), as its stone reads it in Journey.
    pub view: Option<GraphStoneViewVm>,
    /// Whether a person may edit it here, and why not.
    pub editable: bool,
    pub read_only_reason: Option<String>,
    /// Why the collection holding it is not a person's to change here (a
    /// node standing for a drive's file or folder is held where the drive's
    /// path puts it), when it is not.
    pub parent_lock: Option<String>,
    /// Why this device's edits of the domain cannot be read now.
    pub queue_sentence: Option<String>,
}

/// A graph node's `keeper://` link (KD/AD-8, RJ/AD-6):
/// `keeper://d/<domain>/node/<id>`, written by the one grammar's builder
/// ([`keeper_link_api::node_link`]). Each segment is percent-encoded but for
/// RFC 3986's unreserved bytes, so a segment never carries a `/`, `?` or
/// `#`; a domain name and a ULID pass unchanged.
#[must_use]
pub fn node_link(domain: &str, id: &str) -> String {
    keeper_link_api::node_link(domain, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bounds are the contract's, read from `limits.json` at build.
    #[test]
    fn the_river_bounds_are_limits_json() {
        let limits: serde_json::Value = serde_json::from_str(LIMITS_JSON).expect("limits JSON");
        assert_eq!(
            limits["graphRiverMaxStones"].as_u64(),
            Some(u64::from(RIVER_LIMITS.max_stones))
        );
        assert_eq!(
            limits["graphRiverMaxRows"].as_u64(),
            Some(u64::from(RIVER_LIMITS.max_rows))
        );
        assert_eq!(
            limits["graphFindPage"].as_u64(),
            Some(u64::from(RIVER_LIMITS.find_page))
        );
    }

    /// KD/AD-8: `keeper://d/<domain>/node/<id>`, never the old
    /// `keeper://<domain>/node/<id>` (an `invalid_link` vector of story D1.3).
    #[test]
    fn a_node_link_is_namespaced_under_d_and_percent_encoded() {
        assert_eq!(
            node_link("tgdrive", "01JF0000000000000000000008"),
            "keeper://d/tgdrive/node/01JF0000000000000000000008"
        );
        assert_ne!(node_link("tgdrive", "x"), "keeper://tgdrive/node/x");
        assert_eq!(
            node_link("tgdrive", "a/b?c#d e%"),
            "keeper://d/tgdrive/node/a%2Fb%3Fc%23d%20e%25"
        );
        assert_eq!(
            node_link("tgdrive", "żx"),
            "keeper://d/tgdrive/node/%C5%BCx"
        );
    }

    #[test]
    fn priority_orders_low_below_high() {
        assert!(GraphRiverPriority::Low < GraphRiverPriority::Normal);
        assert!(GraphRiverPriority::Normal < GraphRiverPriority::High);
    }
}
