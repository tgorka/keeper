//! What the river's search answers (epic-journey-search, JS/AD-1 to
//! JS/AD-6): `graph.search`'s ranked hits, `graph.cypher`'s table or the
//! mistake in a query, `graph.vocabulary`'s names, and the port an index is
//! handed to the graph module through. Data only, and what the two sides of
//! that port count alike ([`near_enough`]).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{GraphRiverNodeVm, GraphSearchMode};

/// A node with where it sits, as a list draws it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphPlacedNodeVm {
    pub node: GraphRiverNodeVm,
    /// How many active `okf:links_to` edges from active nodes end on it.
    pub incoming: u32,
    /// Lowercase extension of its live file in this replica, when known.
    pub file_extension: Option<String>,
    /// The collection holding it.
    pub collection: Option<GraphRiverNodeVm>,
    /// From the domain's root to that collection, both included.
    pub path: Vec<GraphRiverNodeVm>,
}

/// A file of the drive with no node on the map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphSearchFileVm {
    /// Its `files_entries` id.
    pub entry: String,
    pub name: String,
    /// The folders above it, from the drive's root, joined by `/`; empty at
    /// the root.
    pub folder: String,
    /// The `keeper://` link that opens it.
    pub link: String,
}

/// Why a hit was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphSearchReason {
    /// Its title or file name has the words.
    Name,
    /// Its text, description, tags or properties have them.
    Words,
    /// A passage of it means the same.
    Meaning,
}

/// A run of a passage, and whether it is what matched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphSearchPartVm {
    pub text: String,
    pub hit: bool,
}

/// One hit: a node of the map, or a file that has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphSearchHitVm {
    /// Exactly one of `placed` and `file` is there.
    pub placed: Option<GraphPlacedNodeVm>,
    pub file: Option<GraphSearchFileVm>,
    /// 0 to 1000. A function of the words and the hit alone, so hits of
    /// several domains sort by it.
    pub score: u32,
    /// Strongest first, never empty.
    pub reasons: Vec<GraphSearchReason>,
    /// The title, cut where the words match.
    pub title: Vec<GraphSearchPartVm>,
    /// The passage that matched best, empty when only the name did.
    pub passage: Vec<GraphSearchPartVm>,
}

/// Whether one side of the index answers.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphSearchState {
    Ready,
    /// Being built: what is in it answers already.
    Building,
    /// Not on this device.
    #[default]
    Absent,
}

/// How much of the domain the index holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphSearchIndexVm {
    pub words: GraphSearchState,
    pub meaning: GraphSearchState,
    /// Files whose text is read into it, of `total`.
    pub indexed: u32,
    pub total: u32,
    /// Why the index cannot be read or kept up to date, in one sentence for
    /// the person who asks. Only when that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub problem: Option<String>,
}

/// One page of `graph.search`, best first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphSearchVm {
    pub ok: bool,
    pub domain: String,
    /// The replica's revision the page was read at (its rows counter).
    pub revision: String,
    pub hits: Vec<GraphSearchHitVm>,
    /// How many match, on every page: exact up to 1,000, and 1,001 when more
    /// do than are counted.
    pub count: u32,
    /// The next page's `after`, `None` on the last page.
    pub next: Option<String>,
    pub index: GraphSearchIndexVm,
}

/// What a cell of a query's answer holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphCypherCellKind {
    Null,
    Text,
    Number,
    Boolean,
    Node,
    Relation,
    Path,
    List,
    Map,
}

/// A relation in a cell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphCypherRelationVm {
    pub id: String,
    pub relation: String,
    pub from: String,
    pub to: String,
}

/// One cell of a query's answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphCypherCellVm {
    pub kind: GraphCypherCellKind,
    /// The cell in words, for reading and copying.
    pub text: String,
    /// The cell as JSON; a node, a relation or a path in it is its id.
    #[ts(type = "unknown")]
    pub value: serde_json::Value,
    /// The nodes in it, in order (a path's from its start), the first 20 when
    /// there are more, or fewer once its row has drawn 200: `text` then ends
    /// with how many there are, as in `Harbor, Pier, … (212 files)`, and
    /// `value` still has the id of each.
    pub nodes: Vec<GraphPlacedNodeVm>,
    /// The relations in it, the first 20 in the same way.
    pub relations: Vec<GraphCypherRelationVm>,
}

/// What is wrong with a query, where, and what was probably meant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphCypherProblemVm {
    /// One sentence for the person who wrote it.
    pub message: String,
    /// The words at fault, in UTF-16 units of `query`; an empty range at
    /// the end when something is missing there.
    pub start: u32,
    pub end: u32,
    /// The query so far is right and only goes on.
    pub unfinished: bool,
    /// What to put in place of those words.
    pub replacement: Option<String>,
}

/// `graph.cypher`'s answer: a table, or the `problem` with the query.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphCypherVm {
    pub ok: bool,
    pub domain: String,
    pub revision: String,
    /// At most 64.
    pub columns: Vec<String>,
    /// One cell a column in every row.
    pub rows: Vec<Vec<GraphCypherCellVm>>,
    /// There are more rows than `limit`, or than the 3 MB an answer comes to
    /// at most as it is sent and the 64 MB it takes meanwhile.
    pub truncated: bool,
    pub elapsed_ms: u32,
    pub problem: Option<GraphCypherProblemVm>,
    /// What to know of a table that is right as far as it goes: one sentence,
    /// when a search in the query asked an index that is still being built.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

/// A kind or a relation the graph uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphVocabularyNameVm {
    /// As a query writes it, in backticks when it needs them.
    pub name: String,
    /// In words: `folder`, `links to`.
    pub label: String,
    pub count: u32,
}

/// Which kinds a relation joins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphVocabularyJoinVm {
    pub relation: String,
    pub from: String,
    pub to: String,
    pub count: u32,
}

/// A property key the graph uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphVocabularyPropertyVm {
    /// As a query writes it, in backticks when it needs them.
    pub key: String,
    pub label: String,
    /// The kinds that have it; empty for a relation's property.
    pub kinds: Vec<String>,
    /// The relations that have it; empty for a node's property.
    pub relations: Vec<String>,
    /// `text`, `number`, `boolean`, `date`, `list` or `map`.
    pub value: String,
    pub count: u32,
    /// The most frequent values, at most 12, each as a query writes it.
    pub samples: Vec<String>,
}

/// A tag and how many nodes hold it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphVocabularyTagVm {
    pub text: String,
    pub count: u32,
}

/// A word of the language itself: a function or a procedure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphVocabularyFunctionVm {
    pub name: String,
    /// `toLower(text)`, `search.meaning(words, most) YIELD node, score`.
    pub signature: String,
    pub summary: String,
    /// `scalar`, `aggregate`, `list` or `procedure`.
    pub class: String,
}

/// `graph.vocabulary`'s answer, each list most used first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphVocabularyVm {
    pub ok: bool,
    pub domain: String,
    pub revision: String,
    pub kinds: Vec<GraphVocabularyNameVm>,
    pub relations: Vec<GraphVocabularyNameVm>,
    pub joins: Vec<GraphVocabularyJoinVm>,
    pub properties: Vec<GraphVocabularyPropertyVm>,
    /// At most 500.
    pub tags: Vec<GraphVocabularyTagVm>,
    pub functions: Vec<GraphVocabularyFunctionVm>,
}

// ── The port ──────────────────────────────────────────────────────────────

/// Until when an answer is wanted: a moment, or sooner when whoever asked
/// lets go of the call.
#[derive(Clone, Debug)]
pub struct Until {
    pub at: Instant,
    /// Set when nobody waits for the answer any more.
    pub off: Arc<AtomicBool>,
}

impl Until {
    #[must_use]
    pub fn over(&self) -> bool {
        self.off.load(Ordering::Relaxed) || Instant::now() >= self.at
    }
}

impl From<Instant> for Until {
    fn from(at: Instant) -> Self {
        Self {
            at,
            off: Arc::default(),
        }
    }
}

impl PartialEq for Until {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at && Arc::ptr_eq(&self.off, &other.off)
    }
}

impl Eq for Until {}

/// What the graph module asks an index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuestion {
    /// Trimmed, 1 to 512 characters.
    pub text: String,
    pub mode: GraphSearchMode,
    /// Only what is a node of the map: a file counts as its node, and one
    /// without a node is not ranked at all.
    pub nodes: bool,
    /// The most things ranked: the best of all there are, in the order they
    /// have among as many as there are.
    pub most: usize,
    /// How many different things may be ranked for what they mean alone
    /// ([`NEAREST`]). `None` ranks every one that is near at all: for who
    /// leaves some of the ranked out and then takes the nearest of the rest
    /// ([`near_enough`]).
    pub nearest: Option<usize>,
    /// When an answer is of no more use to who asks. The index then stops
    /// looking, and waits for no model, and answers `None`.
    pub until: Option<Until>,
}

/// One thing an index ranked: a node, a file, or a file's node (both).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRanked {
    pub node: Option<String>,
    pub entry: Option<String>,
    /// [`GraphSearchHitVm::score`].
    pub score: u32,
    pub reasons: Vec<GraphSearchReason>,
    pub title: Vec<GraphSearchPartVm>,
    pub passage: Vec<GraphSearchPartVm>,
    /// `None` where what it means is not near the question, or was not asked.
    pub near: Option<SearchNear>,
}

/// How near the question a ranked thing is by what it means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchNear {
    /// Two copies of one text are as near as one another.
    pub millionths: u32,
    /// It is ranked for this alone: it has none of the words, or lacks one
    /// that others have.
    pub alone: bool,
}

/// How many different things are found by what they mean alone. Something is
/// always a little like the question, so without a bound everything would be.
pub const NEAREST: usize = 30;

/// How near each of them is in [`GraphSearchMode::Best`] at least, as a part
/// of the nearest: where one thing answers the question, thirty more are only
/// noise.
const PART: u32 = 4;

/// How near one of the things that are as near as `near` says has to be, to be
/// found by that alone: as near as the last of the `most` nearest. Copies of
/// one text take one place together. Nothing that a thing scores hangs on it,
/// only whether it is listed.
#[must_use]
pub fn near_enough(mut near: Vec<u32>, most: usize, mode: GraphSearchMode) -> u32 {
    near.sort_unstable_by(|a, b| b.cmp(a));
    near.dedup();
    let last = most.checked_sub(1).and_then(|last| near.get(last));
    let part = match mode {
        GraphSearchMode::Best => near.first().map_or(0, |first| first / PART),
        GraphSearchMode::Words | GraphSearchMode::Meaning => 0,
    };
    last.map_or(part, |last| part.max(*last))
}

/// An index's answer, best first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchRanking {
    pub ranked: Vec<SearchRanked>,
    pub index: GraphSearchIndexVm,
    /// Meaning was asked for, and the model did not answer this question in
    /// time: the words alone did. `index.meaning` then says `building` as it
    /// does while passages wait to be embedded; this is never true for that.
    pub late: bool,
}

/// The search index of every domain this composition holds, kept by
/// `keeper-search` and handed to the graph module (JS/AD-2). It ranks; the
/// graph module reads the rows, applies the filters and pages.
pub trait SearchIndex: Send + Sync {
    /// The ranking of `question` in `domain` of `server`; `None` when this
    /// device keeps no index of it, or [`SearchQuestion::until`] came first.
    fn rank(&self, server: &str, domain: &str, question: &SearchQuestion) -> Option<SearchRanking>;

    /// Why the index of `domain` cannot be read or kept up to date
    /// ([`GraphSearchIndexVm::problem`]), also where it ranks nothing.
    fn problem(&self, server: &str, domain: &str) -> Option<String> {
        let _ = (server, domain);
        None
    }
}
