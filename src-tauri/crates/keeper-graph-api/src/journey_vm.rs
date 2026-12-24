//! The river journey's search, freshness and save answers (RJ/AD-3):
//! `graph.find`'s page of hits grouped by collection, `graph.watch`'s change
//! ticks and `graph.edit`'s answer. Data only: every decision is
//! `keeper-graph`'s, read from the domain's local replica.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::GraphRiverNodeVm;

/// One hit of a search: a node and how many links end on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphFindHitVm {
    pub node: GraphRiverNodeVm,
    /// The module it lies in, as a row of `graph.river` says it; in a topic's
    /// list alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub module: Option<GraphRiverNodeVm>,
    /// It is a member of the topic listed by its tag alone: the topic does not
    /// contain it.
    #[serde(default)]
    pub tagged: bool,
    /// How many active `okf:links_to` edges from active nodes end on it.
    pub incoming: u32,
    /// How many files are a variant of it, as a row of `graph.river` says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32")]
    #[ts(optional)]
    pub variants: Option<u32>,
    // Lowercase extension of a live file in this replica, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_extension: Option<String>,
}

/// The hits one collection holds, in the page's order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphFindGroupVm {
    /// The collection holding the hits (`None` for hits no collection
    /// holds, such as the domain's root).
    pub collection: Option<GraphRiverNodeVm>,
    /// From the domain's root to the collection, both included (empty
    /// without a collection).
    pub path: Vec<GraphRiverNodeVm>,
    pub hits: Vec<GraphFindHitVm>,
}

/// One page of `graph.find`: hits grouped by the collection holding them,
/// in the order of each group's first hit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphFindVm {
    /// Always `true`: the graph module's documents say `ok` (keeper-cli's
    /// exit code and sentence read it), a refusal being an error instead.
    pub ok: bool,
    pub domain: String,
    /// The replica's revision the page was read at (its rows counter).
    pub revision: String,
    pub groups: Vec<GraphFindGroupVm>,
    /// How many nodes match, on every page.
    pub count: u32,
    /// The next page's `after`, `None` on the last page.
    pub next: Option<String>,
}

/// One tick of `graph.watch`: the replica moved and these nodes changed.
/// With `more`, the tick does not name every node that changed — it may
/// name none (`changed` empty, on a domain too large to compare row by
/// row): read every frame again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphWatchEventVm {
    pub domain: String,
    /// The replica's revision the change was read at (its rows counter).
    pub revision: String,
    /// The ids of the nodes whose rows, edges, contents or tags changed,
    /// sorted, at most a thousand.
    pub changed: Vec<String>,
    /// More nodes changed than `changed` lists, which may be empty: read
    /// every frame again.
    pub more: bool,
}

/// What `graph.edit` came to: kept in this device's queue (or proposed) and,
/// while the server can be reached, accepted by it; or refused, by this
/// device or by the server, with the sentence that says so.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphEditAnswerVm {
    /// `true` when the edit was kept, or the graph already is as it asks: it
    /// was so, or the edit took back one never sent (then `kept` is `false` and
    /// `sentence` says so).
    pub ok: bool,
    pub kept: bool,
    /// The queue entry that holds it, when kept.
    pub request_id: Option<String>,
    pub sentence: String,
    /// The node the edit created, when it made one. Where `kept` is `false`
    /// because its place has the address already, the one that stands there.
    pub created_node: Option<String>,
    /// What a person should know of an item filed or taken back though it was
    /// kept: that the map follows later, or what could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    /// The filed item's text, or the drive's list of what is outside content,
    /// could not be read: `file_entry` asked again reads them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unread: Option<bool>,
    /// What filing an item changed: `unfile_entry` takes it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "serde_json::Value")]
    #[ts(optional)]
    pub filed: Option<crate::GraphFiledVm>,
}
