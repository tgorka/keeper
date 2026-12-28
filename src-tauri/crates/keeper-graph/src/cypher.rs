//! `graph.cypher` (JS/AD-4): one openCypher query that only reads, over the
//! domain's rows on this device, evaluated by `keeper-cypher`.
//!
//! **The replica only** (INV-18): no `remote_*` call, no wait for the link.
//!
//! **What a query reads.** The domain's active nodes that are not merged
//! away, but for the `Vocabulary` definitions, which name the graph's words
//! and are nothing in it (`graph.vocabulary` leaves them out too); the
//! active edges between two of them; and each tag one of them holds, as a
//! node of kind `Tag` joined by `HAS_TAG`. A node has its row's fields, its
//! stored properties but for the reserved ones (`$…`), and what the river
//! shows of it: `name`, `path`, `extension`, `priority`, `date`, `tags`. A
//! field wins over a stored key spelt as it is.
//!
//! **`n.priority` is the band's word** (D-54): `high`, `normal` or `low`, as
//! it always was, now of `keeper:priority`. The number is that property's,
//! asked for by its whole name: ``n.`keeper:priority` ``.
//!
//! **Names nothing uses yet are known.** The contract's kinds, relations and
//! fields and the `okf` profile's names can always be asked for, so a
//! question about links in a drive that has none answers no rows, not a
//! mistake.
//!
//! **Once per revision.** The rows are read into memory when the replica's
//! rows have changed since the last query, and kept for the next.
//!
//! **Placed as the river places it.** The holder, the path from the root and
//! the incoming links of every node are worked out with the graph, by
//! [`Reader`]'s rules, so a table of nodes asks the replica nothing.
//!
//! **A query can start from what the search finds** (JS/AD-5): `CALL
//! search.words(…)`, `search.meaning(…)` and `search.best(…)` ask the index
//! `graph.search` asks. The index ranks, the graph decides: what it no longer
//! shows, and a file with no node, is passed over ([`Searches`]).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

use keeper_cypher::{
    Budget, Cause, Column, Graph, NoRoom, NodeId, Params, Problem, Procedure, Procedures, Refusal,
    Room, Share, Table, Unanswered, Value,
};
use keeper_graph_api::{
    Cypher, GraphCypherCellKind, GraphCypherCellVm, GraphCypherProblemVm, GraphCypherRelationVm,
    GraphCypherVm, GraphPlacedNodeVm, GraphRiverNodeVm, GraphRiverPriority, GraphSearchMode,
    GraphSearchState, SearchIndex, SearchQuestion, SearchRanked, SearchRanking, Until, NEAREST,
};
use keeper_ports::{LinkState, Replica, Source};
use keeper_runtime_api::OpError;
use serde_json::{json, Map, Value as Json};

use crate::find::extension_of;
use crate::module::river_error;
use crate::protocol::okf::{Of, On, Profile, ProfileName};
use crate::protocol::vocabulary::{
    EDGE_FIELDS, NODE_FIELDS, RESERVED_KINDS, RESERVED_RELATIONS, TAG_FIELDS,
};
use crate::river::{self, text, Item, Reader, RiverError, ACTIVE, LINKS_TO};
use crate::ui::{Graph as Rows, ReadError};

mod answer;
pub(crate) mod asked;

pub(crate) use asked::asked;
use asked::nothing;
pub use asked::Call;

/// The most rows one query answers.
const MAX_ROWS: u32 = 1000;
/// JS/AD-4's bounds.
const SECONDS: u64 = 5;
const STEPS: u64 = 5_000_000;
const KEPT_ROWS: usize = 50_000;
const HOPS: u32 = 15;
/// What a query may hold, and what its answer may come to before it is
/// drawn. With the graph itself a query stays under E05-REQ-10's 256 MB.
const BYTES: usize = 160 << 20;
const PRINTED: usize = 16 << 20;
/// The longest text of parameters.
const PARAMS: usize = 256 << 10;

/// The kind a tag is read as, and the relation that joins a node to it.
const TAG: &str = "Tag";
const HAS_TAG: &str = "HAS_TAG";
/// What the river knows of a node beside its row's fields.
const SHOWN: [&str; 6] = ["name", "path", "extension", "priority", "date", "tags"];
/// A node row's fields a query can name, that say nothing of the node.
const BOOKKEEPING: [&str; 5] = [
    "description_source_id",
    "lifecycle",
    "lifecycle_revision",
    "revision",
    "merged_into_id",
];

/// The answer to `input` over `source`.
///
/// # Errors
///
/// An input out of its bounds, or rows not on this device. A mistake in the
/// query is an answer (`problem`), not an error.
pub fn cypher(
    source: &Source,
    call: &Call,
    input: &Cypher,
    index: Option<&dyn SearchIndex>,
) -> Result<GraphCypherVm, OpError> {
    let begun = call.begun;
    let entered = Instant::now();
    let params = params(&input.params)?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.unwrap_or_default();
    let clock = || begun.elapsed();
    let budget = Budget {
        steps: STEPS,
        rows: KEPT_ROWS,
        bytes: BYTES,
        answers: usize::try_from(input.limit).unwrap_or(usize::MAX),
        printed: PRINTED,
        hops: HOPS,
        deadline: Duration::from_secs(SECONDS),
        clock: &clock,
        cancelled: Some(&call.off),
        now_ms: i64::try_from(now.as_millis()).unwrap_or(i64::MAX),
        seed: now.as_secs() ^ u64::from(now.subsec_nanos()),
    };
    // Read before the rows: rows that change meanwhile are read again.
    let revision = source.replica.state().rows;
    let mut vm = nothing(source, revision);
    let drawn = drawn(source, revision);
    let ready = Instant::now();
    let drawn = drawn.map_err(|error| {
        asked::tell_if_slow(source, input, [begun, entered, ready]);
        river_error(error)
    })?;
    let procedures = Searches {
        index,
        server: &input.target.server,
        source,
        drawn: &drawn,
        until: Until {
            at: begun + budget.deadline,
            off: Arc::clone(&call.off),
        },
        building: Cell::new(false),
        at: OnceCell::new(),
        answered: RefCell::default(),
    };
    let answer = if input.check {
        let checked =
            keeper_cypher::check_within(&input.query, &drawn.graph, &params, &procedures, &budget);
        checked.map(|()| None)
    } else {
        keeper_cypher::run(&input.query, &drawn.graph, &params, &procedures, &budget).map(Some)
    };
    match answer {
        Ok(None) => {}
        Ok(Some(table)) => drawn.print(table, &input.query, &mut vm),
        Err(problem) => vm.problem = Some(mistake(&problem, &input.query)),
    }
    if vm.problem.is_none() && procedures.building.get() {
        vm.note = Some(STILL_BUILT.to_owned());
    }
    vm.elapsed_ms = elapsed(begun);
    asked::tell_if_slow(source, input, [begun, entered, ready]);
    Ok(vm)
}

fn elapsed(begun: Instant) -> u32 {
    u32::try_from(begun.elapsed().as_millis()).unwrap_or(u32::MAX)
}

/// The query's `$parameters`: one JSON object in text.
fn params(text: &str) -> Result<Params, OpError> {
    match serde_json::from_str(text) {
        Ok(Json::Object(members)) => Ok(members
            .iter()
            .map(|(name, value)| (name.clone(), Value::from_json(value)))
            .collect()),
        _ => Err(OpError::invalid_argument("/params", "one JSON object")),
    }
}

fn mistake(problem: &Problem, query: &str) -> GraphCypherProblemVm {
    let (start, end) = problem.utf16(query);
    GraphCypherProblemVm {
        message: problem.message.clone(),
        start,
        end,
        unfinished: problem.cause == Cause::Unfinished,
        replacement: problem.replacement.clone(),
    }
}

// ── what the search finds ──────────────────────────────────────────────

/// What `CALL` can start from. `graph.vocabulary` lists them in these words.
pub(crate) const SEARCHES: [Procedure; 3] = [
    searches(
        "search.words",
        "search.words(text[, most]) YIELD node, score, passage",
        "What has these words, best first, each with a score from 0 to 1.",
    ),
    searches(
        MEANING,
        "search.meaning(text[, most]) YIELD node, score, passage",
        "What means the same, best first, each with a score from 0 to 1.",
    ),
    searches(
        "search.best",
        "search.best(text[, most]) YIELD node, score, passage",
        "By words and by meaning, best first, each with a score from 0 to 1.",
    ),
];
const MEANING: &str = "search.meaning";
const FOUND: [Column; 3] = [
    Column {
        name: "node",
        node: true,
    },
    Column {
        name: "score",
        node: false,
    },
    Column {
        name: "passage",
        node: false,
    },
];

const fn searches(name: &'static str, signature: &'static str, summary: &'static str) -> Procedure {
    Procedure {
        name,
        takes: &["text", "most"],
        least: 1,
        yields: &FOUND,
        signature,
        summary,
    }
}

/// How many nodes a search yields when the query does not say, and the most
/// it can say.
const YIELDED: usize = 50;
const MOST_YIELDED: usize = 500;
/// About the most that one thing takes while it is ranked: some 280 characters
/// of a passage, each a part of its own where every other one matches, a title
/// cut the same way, and what was read to rank it.
const RANKED: usize = 40 << 10;
/// Said beside a table whose rows cannot say it.
const STILL_BUILT: &str =
    "The index is still being built, so a search in this query may miss some.";
/// What the answers kept for one query come to at most.
const ANSWERS: usize = 16 << 20;

/// `search.*` over a domain's index, for one query.
struct Searches<'a> {
    index: Option<&'a dyn SearchIndex>,
    server: &'a str,
    source: &'a Source,
    /// The graph the query reads.
    drawn: &'a Drawn,
    /// A search is part of the query's time, and ends with it.
    until: Until,
    /// An index that is still being built was asked.
    building: Cell<bool>,
    /// Where each node is, by its id, once a search was made.
    at: OnceCell<HashMap<&'a str, usize>>,
    answered: RefCell<Answered>,
}

/// What was found, by what was asked: a call after a `MATCH` asks the same
/// for every row.
#[derive(Default)]
struct Answered {
    /// Each with its share of what the query may hold.
    rows: HashMap<Asked, (Vec<Vec<Value>>, Share)>,
    bytes: usize,
}

/// How, for which words, and how many nodes.
type Asked = (GraphSearchMode, String, usize);

/// A call that is not answered: the value at fault, or the name.
fn refused(value: Option<usize>, message: String, instead: Option<&str>) -> Refusal {
    Refusal {
        value,
        message,
        replacement: instead.map(str::to_owned),
    }
}

/// Meaning is never told by the words alone, as an index does that has no
/// model, or whose model did not answer in time: a table has no place to say
/// so. `search.best` without a model is by words, as everywhere.
fn by_meaning(mode: GraphSearchMode, ranking: &SearchRanking) -> Result<(), Refusal> {
    let absent = ranking.index.meaning == GraphSearchState::Absent;
    let says = if ranking.late {
        "The meaning model did not answer in time: try again in a moment."
    } else if mode == GraphSearchMode::Meaning && absent {
        "This device has no meaning model."
    } else {
        return Ok(());
    };
    Err(refused(None, says.to_owned(), Some("search.words")))
}

impl Searches<'_> {
    fn no_index(&self) -> Refusal {
        let domain = &self.source.database;
        let problem = self
            .index
            .and_then(|index| index.problem(self.server, domain));
        refused(
            None,
            problem.unwrap_or_else(|| format!("This device keeps no search index of {domain}.")),
            None,
        )
    }

    /// The nodes the index ranks best, `most` of them where it has as many.
    fn find(
        &self,
        index: &dyn SearchIndex,
        asked: &Asked,
        room: &Room<'_>,
    ) -> Result<Vec<Vec<Value>>, Unanswered> {
        let (mode, text, wanted) = asked;
        let mut most = *wanted;
        loop {
            let _ranking = room.take(most.saturating_mul(RANKED))?;
            let question = SearchQuestion {
                text: text.clone(),
                mode: *mode,
                nodes: true,
                nearest: Some(NEAREST),
                most,
                until: Some(self.until.clone()),
            };
            // None too when the time is up; the query then says that instead.
            let ranking = index
                .rank(self.server, &self.source.database, &question)
                .ok_or_else(|| self.no_index())?;
            by_meaning(*mode, &ranking)?;
            let of_meaning = *mode != GraphSearchMode::Words
                && ranking.index.meaning == GraphSearchState::Building;
            if of_meaning || ranking.index.words == GraphSearchState::Building {
                self.building.set(true);
            }
            // A few that are missing are not the end: an index leaves out what
            // went while it looked.
            let all = ranking.ranked.len() < most - most / 10;
            let found = self.shown(ranking.ranked, *wanted);
            if all || found.len() >= *wanted {
                return Ok(found);
            }
            // Nodes the index still holds and the graph no longer shows took
            // places of others.
            most = most.saturating_mul(2);
        }
    }

    /// The node `thing` is, and whether its words are of what is still there.
    fn place(&self, thing: &SearchRanked) -> Option<(NodeId, bool)> {
        let at = self.at.get_or_init(|| {
            (self.drawn.places.iter().enumerate())
                .map(|(i, place)| (place.node.id.as_str(), i))
                .collect()
        });
        // It was found by a file that is gone, and may be shown by its words:
        // nothing of it is, until the index has read the node again.
        let file = match &thing.entry {
            Some(entry) => Some(self.drawn.files.get(entry)?),
            None => None,
        };
        let node = thing.node.as_deref().and_then(|id| at.get(id));
        let place = u32::try_from(*node.or(file)?).ok()?;
        Some((NodeId(place), node.is_some() || thing.node.is_none()))
    }

    /// The first `most` nodes of `ranked` that the graph shows, each once.
    fn shown(&self, ranked: Vec<SearchRanked>, most: usize) -> Vec<Vec<Value>> {
        let mut once = HashSet::new();
        ranked
            .into_iter()
            .filter_map(|thing| {
                let (node, its_own) = self.place(&thing)?;
                let passage = thing.passage.iter().filter(|_| its_own);
                let passage: String = passage.map(|part| part.text.as_str()).collect();
                once.insert(node).then(|| {
                    vec![
                        Value::Node(node),
                        Value::Float(f64::from(thing.score.min(1000)) / 1000.0),
                        // Only its name matched.
                        if passage.is_empty() {
                            Value::Null
                        } else {
                            Value::from(passage)
                        },
                    ]
                })
            })
            .take(most)
            .collect()
    }
}

/// The words to look for, or that there are none.
fn words(value: &Value) -> Result<Option<String>, Refusal> {
    let refusal = |message: String| Err(refused(Some(0), message, None));
    let longest = crate::search::MAX_TEXT;
    match value {
        Value::Null => Ok(None),
        Value::Text(text) => match text.trim() {
            "" => refusal("There are no words here to search for.".to_owned()),
            words if words.chars().count() > longest => refusal(format!(
                "A search takes at most {longest} characters: `left(…, {longest})` takes the first."
            )),
            words => Ok(Some(words.to_owned())),
        },
        _ => refusal("The words to search for are a text.".to_owned()),
    }
}

/// How many nodes are wanted.
fn most(value: &Value) -> Result<usize, Refusal> {
    let nearest = match value {
        Value::Int(n) => {
            let nearest = usize::try_from(*n).unwrap_or(0).clamp(1, MOST_YIELDED);
            if i64::try_from(nearest) == Ok(*n) {
                return Ok(nearest);
            }
            Some(nearest.to_string())
        }
        _ => None,
    };
    Err(refused(
        Some(1),
        format!("`most` is a whole number from 1 to {MOST_YIELDED}."),
        nearest.as_deref(),
    ))
}

impl Procedures for Searches<'_> {
    fn list(&self) -> &[Procedure] {
        &SEARCHES
    }

    /// Whether the index is there for this domain, and has a model, only a
    /// search tells.
    ///
    /// Asked before every query that runs too, so words that are wrong as they
    /// are written never come to a call.
    fn check(&self, _: &str, values: &[Option<&Value>]) -> Result<(), Refusal> {
        if self.index.is_none() {
            return Err(self.no_index());
        }
        if let Some(Some(value)) = values.first() {
            words(value)?;
        }
        if let Some(Some(value)) = values.get(1) {
            most(value)?;
        }
        Ok(())
    }

    fn call(
        &self,
        name: &str,
        values: &[Value],
        _: &Graph,
        room: &Room<'_>,
    ) -> Result<Vec<Vec<Value>>, Unanswered> {
        let index = self.index.ok_or_else(|| self.no_index())?;
        let most = values.get(1).map_or(Ok(YIELDED), most)?;
        // A row's own text may be blank or as long as a page: like a row with
        // none, it finds nothing.
        let text = match values.first().unwrap_or(&Value::Null) {
            text @ Value::Text(_) => words(text).unwrap_or_default(),
            value => words(value)?,
        };
        let Some(text) = text else {
            return Ok(Vec::new());
        };
        // A device the server refused finds nothing (JS/AD-2).
        let link = self.source.replica.state().link;
        if matches!(link, LinkState::Refused | LinkState::Closed) {
            return Ok(Vec::new());
        }
        let mode = match name {
            "search.words" => GraphSearchMode::Words,
            MEANING => GraphSearchMode::Meaning,
            _ => GraphSearchMode::Best,
        };
        let asked = (mode, text, most);
        if let Some((rows, _)) = self.answered.borrow().rows.get(&asked) {
            return Ok(rows.clone());
        }
        let rows = self.find(index, &asked, room)?;
        let mut answered = self.answered.borrow_mut();
        answered.keep(asked, &rows, |bytes| room.take(bytes));
        Ok(rows)
    }
}

impl Answered {
    /// Keeps what was found, where the query has room for it.
    fn keep(
        &mut self,
        asked: Asked,
        rows: &[Vec<Value>],
        room: impl FnOnce(usize) -> Result<Share, NoRoom>,
    ) {
        // A row is its three values and a passage, each with what holds it.
        let row = |row: &Vec<Value>| match row.last() {
            Some(Value::Text(passage)) => 256 + passage.len(),
            _ => 128,
        };
        let bytes = 256 + asked.1.len() + rows.iter().map(row).sum::<usize>();
        if self.bytes + bytes > ANSWERS {
            *self = Self::default();
        }
        if let Ok(share) = room(bytes) {
            self.bytes += bytes;
            self.rows.insert(asked, (rows.to_vec(), share));
        }
    }
}

// ── the last graph ─────────────────────────────────────────────────────

/// A domain's graph, and the rows it was drawn from. The replica is told
/// apart by its allocation, which a held `Weak` keeps from being reused: the
/// same domain of another server or person is another replica.
struct Kept {
    replica: Weak<dyn Replica>,
    domain: String,
    revision: u64,
    drawn: Arc<Drawn>,
}

impl Kept {
    fn of(&self, source: &Source) -> bool {
        self.domain == source.database && self.replica.ptr_eq(&Arc::downgrade(&source.replica))
    }
}

/// One graph per replica and domain, the process's: a query is handed
/// nothing but its source.
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
/// Held while a graph is drawn, so those who ask for one meanwhile find it
/// done instead of drawing it again beside.
static DRAWING: Mutex<()> = Mutex::new(());

/// `source`'s graph at `revision` when it is kept. A graph whose replica is
/// closed is let go of, whichever is asked for.
fn kept(source: &Source, revision: u64) -> Option<Arc<Drawn>> {
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    kept.retain(|kept| kept.replica.strong_count() > 0);
    kept.iter()
        .find(|kept| kept.revision == revision && kept.of(source))
        .map(|kept| Arc::clone(&kept.drawn))
}

/// `source`'s graph at `revision`: the one kept, or drawn now and kept. No
/// kept graph waits for a read, and an error is never kept.
fn drawn(source: &Source, revision: u64) -> Result<Arc<Drawn>, RiverError> {
    if let Some(drawn) = kept(source, revision) {
        return Ok(drawn);
    }
    let _drawing = DRAWING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(drawn) = kept(source, revision) {
        return Ok(drawn);
    }
    let begun = Instant::now();
    let read = Drawn::read(source);
    asked::tell_if_slowly_read(&source.database, begun.elapsed(), read.is_ok());
    let drawn = Arc::new(read?);
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    kept.retain(|kept| !kept.of(source));
    kept.push(Kept {
        replica: Arc::downgrade(&source.replica),
        domain: source.database.clone(),
        revision,
        drawn: Arc::clone(&drawn),
    });
    Ok(drawn)
}

// ── drawing it ─────────────────────────────────────────────────────────

/// A node as the river shows it.
struct Place {
    node: GraphRiverNodeVm,
    incoming: u32,
    extension: Option<String>,
    /// The collection holding it, by its place here.
    holder: Option<usize>,
}

/// A domain's graph in memory: what a query reads, and where each of its
/// nodes stands. A node has the same place in both.
struct Drawn {
    graph: Graph,
    places: Vec<Place>,
    /// From the root to each collection, both included, by their places.
    paths: HashMap<usize, Vec<usize>>,
    /// The node of each live file that has one, by the file's entry id.
    files: HashMap<String, usize>,
}

/// One node's row, taken apart.
struct Row {
    item: Item,
    description: Option<String>,
    properties: Map<String, Json>,
    fields: Map<String, Json>,
}

struct Edge {
    relation: String,
    from: usize,
    to: usize,
    row: Map<String, Json>,
}

/// The members of a JSON column, which the replica hands over as an object
/// or as its text.
fn object(column: Option<&Json>) -> Map<String, Json> {
    match column {
        Some(Json::Object(members)) => members.clone(),
        Some(Json::String(raw)) => serde_json::from_str(raw).unwrap_or_default(),
        _ => Map::new(),
    }
}

/// A graph that knows every name the contract and the profile give, before
/// any row is read. No field of a relation is a property of a node, nor the
/// other way: `n.type` can only mean `okf:type`. `graph.vocabulary` writes
/// its names by them.
///
/// A `keeper:` name (profile version 3) is known only once a row holds it,
/// as a custom one is: until then it takes no short name (`status` from
/// `okf:status`, `module` from a custom name) from a domain's queries.
pub(crate) fn vocabulary() -> keeper_cypher::GraphBuilder {
    // The profile is part of the build: it always reads.
    let profile = Profile::pinned().map_or_else(|_| Vec::new(), |profile| profile.names);
    let mut graph = Graph::builder();
    for kind in RESERVED_KINDS {
        graph = graph.knows_kind(kind);
    }
    for relation in RESERVED_RELATIONS {
        graph = graph.knows_relation(relation);
    }
    for field in BOOKKEEPING {
        graph = graph.quiet_node_key(field);
    }
    for field in NODE_FIELDS.into_iter().chain(TAG_FIELDS).chain(SHOWN) {
        graph = graph.knows_node_key(field);
    }
    for field in EDGE_FIELDS {
        graph = graph.quiet_relation_key(field);
    }
    graph = graph.knows_relation_key("order_key");
    let okf = |name: &&ProfileName| !name.name.starts_with("keeper:");
    for name in profile.iter().filter(okf) {
        graph = match (name.of, name.on) {
            (Of::Kind, _) => graph.knows_kind(&name.name),
            (Of::Relation, _) => graph.knows_relation(&name.name),
            (Of::Property, Some(On::Edge)) => graph.knows_relation_key(&name.name),
            (Of::Property, _) => graph.knows_node_key(&name.name),
        };
    }
    graph
        .also_kind("Folder", "Collection")
        .also_kind("File", "Resource")
}

impl Drawn {
    fn read(source: &Source) -> Result<Self, RiverError> {
        let rows = Rows::new(source.replica.as_ref(), &source.database);
        let node_sql = river::node_sql(rows.updated_schema()?);
        let domain = [json!(source.database)];
        let nodes = rows.query(
            &format!(
                "SELECT {node_sql}, n.description AS description, n.properties AS properties, \
                   n.description_source_id AS description_source_id, n.lifecycle AS lifecycle, \
                   n.lifecycle_revision AS lifecycle_revision, n.revision AS revision \
                 FROM kg_nodes n WHERE n.graph = ?1 AND {ACTIVE} AND n.kind <> 'Vocabulary' \
                 ORDER BY n.id"
            ),
            &domain,
        )?;
        // Asked only when nothing was found: rows that cannot be read are an
        // error of their own.
        if nodes.is_empty() && !rows.ready() {
            return Err(RiverError::NotHere);
        }
        let nodes: Vec<Row> = nodes
            .into_iter()
            .filter_map(|row| {
                Some(Row {
                    item: Item::of(&row, &source.database)?,
                    description: text(&row, "description"),
                    properties: object(row.get("properties")),
                    fields: row,
                })
            })
            .collect();
        let at: HashMap<String, usize> = (nodes.iter().enumerate())
            .map(|(i, row)| (row.item.id().to_owned(), i))
            .collect();
        let edges: Vec<Edge> = rows
            .query(
                "SELECT id, type, from_id, to_id, properties, lifecycle, revision \
                 FROM kg_edges WHERE graph = ?1 AND lifecycle = 'active' ORDER BY id",
                &domain,
            )?
            .into_iter()
            .filter_map(|row| {
                Some(Edge {
                    relation: text(&row, "type")?,
                    from: *at.get(row.get("from_id")?.as_str()?)?,
                    to: *at.get(row.get("to_id")?.as_str()?)?,
                    row,
                })
            })
            .collect();
        let held = rows.query(
            "SELECT h.id AS id, h.node_id AS node, h.tag_id AS tag, t.text AS text \
             FROM kg_node_tags h JOIN kg_tags t ON t.graph = h.graph AND t.id = h.tag_id \
             WHERE h.graph = ?1 ORDER BY t.text, h.tag_id, h.id",
            &domain,
        )?;
        let reader = Reader {
            graph: &rows,
            domain: &source.database,
        };
        let root = reader.root()?.and_then(|root| at.get(root.id()).copied());
        let bound = files(&rows, &domain)?;
        let files = (bound.iter())
            .filter_map(|row| Some((text(row, "entry")?, *at.get(&text(row, "node")?)?)))
            .collect();
        let mut shape = Shape::of(&nodes, &edges, root);
        // A definition is no part of the graph a query reads, but a link it
        // makes is one the river counts.
        let defined = rows.query(
            &format!(
                "SELECT e.to_id AS id, COUNT(*) AS links FROM kg_edges e \
                   JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.from_id \
                 WHERE e.graph = ?1 AND e.type = ?2 AND e.lifecycle = 'active' \
                 AND {ACTIVE} AND n.kind = 'Vocabulary' GROUP BY e.to_id"
            ),
            &[json!(source.database), json!(LINKS_TO)],
        )?;
        for row in &defined {
            if let Some(i) = text(row, "id").and_then(|id| at.get(&id).copied()) {
                shape.incoming[i] += river::count(row, "links");
            }
        }
        let extensions = extensions(bound);
        Ok(Self {
            files,
            ..Self::draw(source, nodes, &at, &edges, &held, extensions, shape)
        })
    }

    #[allow(clippy::too_many_arguments)] // The rows as they were read, each once.
    fn draw(
        source: &Source,
        nodes: Vec<Row>,
        at: &HashMap<String, usize>,
        edges: &[Edge],
        held: &[Map<String, Json>],
        mut extensions: HashMap<String, String>,
        shape: Shape,
    ) -> Self {
        // A tag is one by its text, whatever rows hold it.
        let mut tags: BTreeMap<String, (String, Vec<(usize, String)>)> = BTreeMap::new();
        let mut of_node: HashMap<usize, Vec<&str>> = HashMap::new();
        let mut once = HashSet::new();
        for row in held {
            let field = |name| row.get(name).and_then(Json::as_str);
            let (Some(id), Some(node), Some(tag), Some(text)) =
                (field("id"), field("node"), field("tag"), field("text"))
            else {
                continue;
            };
            let Some(node) = at.get(node).copied() else {
                continue;
            };
            if once.insert((node, text)) {
                of_node.entry(node).or_default().push(text);
                let (_, nodes) = tags
                    .entry(text.to_owned())
                    .or_insert_with(|| (tag.to_owned(), Vec::new()));
                nodes.push((node, id.to_owned()));
            }
        }

        let mut graph = vocabulary();
        let mut places: Vec<Place> = Vec::with_capacity(nodes.len() + tags.len());
        for (i, row) in nodes.iter().enumerate() {
            let node = &row.item.node;
            let extension = extensions.remove(&node.id);
            let priority = match node.priority {
                GraphRiverPriority::High => "high",
                GraphRiverPriority::Normal => "normal",
                GraphRiverPriority::Low => "low",
            };
            let mut props: BTreeMap<&str, Value> = row
                .properties
                .iter()
                .filter(|(key, _)| !key.starts_with('$'))
                .map(|(key, value)| (key.as_str(), Value::from_json(value)))
                .collect();
            for field in BOOKKEEPING {
                props.insert(
                    field,
                    row.fields.get(field).map_or(Value::Null, Value::from_json),
                );
            }
            let words = |text: Option<&str>| text.map_or(Value::Null, Value::from);
            props.extend([
                ("id", Value::from(node.id.as_str())),
                ("kind", Value::from(node.kind.as_str())),
                ("title", Value::from(node.title.as_str())),
                ("name", Value::from(node.title.as_str())),
                ("description", words(row.description.as_deref())),
                ("path", Value::from(shape.path_text(i, &nodes))),
                ("extension", words(extension.as_deref())),
                ("priority", Value::from(priority)),
                ("date", words(node.date.as_deref())),
                // None is an empty list: `NOT 'sea' IN n.tags` is true of it.
                (
                    "tags",
                    of_node
                        .get(&i)
                        .into_iter()
                        .flatten()
                        .map(|tag| Value::from(*tag))
                        .collect::<Vec<_>>()
                        .into(),
                ),
            ]);
            graph.node(&node.kind, props);
            places.push(Place {
                node: node.clone(),
                incoming: shape.incoming[i],
                extension,
                holder: shape.holders[i],
            });
        }
        let place = |i: usize| NodeId(u32::try_from(i).unwrap_or(u32::MAX));
        for edge in edges {
            let properties = object(edge.row.get("properties"));
            let mut props: BTreeMap<&str, Value> = properties
                .iter()
                .filter(|(key, _)| !key.starts_with('$'))
                .map(|(key, value)| (key.as_str(), Value::from_json(value)))
                .collect();
            for field in EDGE_FIELDS {
                props.insert(
                    field,
                    edge.row.get(field).map_or(Value::Null, Value::from_json),
                );
            }
            graph.relation(&edge.relation, place(edge.from), place(edge.to), props);
        }
        for (text, (id, nodes)) in &tags {
            let words = [
                ("id", Value::from(id.as_str())),
                ("text", Value::from(text.as_str())),
            ];
            let tag = graph.node(TAG, words);
            for (node, membership) in nodes {
                let props = [
                    ("id", Value::from(membership.as_str())),
                    ("type", Value::from(HAS_TAG)),
                ];
                graph.relation(HAS_TAG, place(*node), tag, props);
            }
            // A tag stands nowhere on the map; what links to it are the
            // nodes that hold it.
            places.push(Place {
                node: GraphRiverNodeVm {
                    link: keeper_graph_api::node_link(&source.database, id),
                    id: id.clone(),
                    kind: TAG.to_owned(),
                    title: text.clone(),
                    priority: GraphRiverPriority::Normal,
                    priority_number: None,
                    importance: None,
                    module: None,
                    tag: None,
                    date: None,
                    source: None,
                    stands_for: None,
                    updated_ms: None,
                },
                incoming: river::len(nodes.len()),
                extension: None,
                holder: None,
            });
        }
        Self {
            graph: graph.build(),
            places,
            paths: shape.paths,
            files: HashMap::new(),
        }
    }
}

/// Every `Resource`'s live files, by the node, then by entry id. A replica of
/// the graph alone holds no files and has none. The join is `CROSS` so that
/// SQLite walks the graph's few bindings and looks each file up, never the
/// drive's many files.
fn files(rows: &Rows<'_>, domain: &[Json]) -> Result<Vec<Map<String, Json>>, RiverError> {
    match rows.query(
        "SELECT r.node_id AS node, r.entry_id AS entry, f.name AS name \
         FROM kg_file_refs r CROSS JOIN files_entries f \
         WHERE r.graph = ?1 AND r.node_kind = 'Resource' \
           AND f.id = r.entry_id AND f.domain = r.graph \
           AND f.kind = 'file' AND f.lifecycle = 'live' \
         ORDER BY r.node_id, r.entry_id",
        domain,
    ) {
        Ok(files) => Ok(files),
        Err(ReadError::NotHere) => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// The extension of every node's first file, by the node (`find.rs`'s
/// `file_extensions`, over the whole domain).
fn extensions(mut files: Vec<Map<String, Json>>) -> HashMap<String, String> {
    // The first file decides, even when it has no suffix.
    files.dedup_by(|a, b| a.get("node") == b.get("node"));
    files
        .iter()
        .filter_map(|row| {
            Some((
                text(row, "node")?,
                extension_of(row.get("name")?.as_str()?)?,
            ))
        })
        .collect()
}

// ── where each node stands ─────────────────────────────────────────────

/// [`Reader`]'s `holders`, `path` and `links_in` for every node at once.
struct Shape {
    incoming: Vec<u32>,
    holders: Vec<Option<usize>>,
    paths: HashMap<usize, Vec<usize>>,
    root: Option<usize>,
}

/// As far as [`Reader::path`] goes up, how many nodes it goes on from at
/// once, and how many of them one read of it asks about.
const MAX_DEPTH: usize = 64;
const MAX_MEMBERS: usize = 500;
const CHUNK: usize = 200;

impl Shape {
    fn of(nodes: &[Row], edges: &[Edge], root: Option<usize>) -> Self {
        let mut incoming = vec![0; nodes.len()];
        // Each node's collections, by their title, then id.
        let mut parents: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
        for edge in edges {
            if edge.relation == LINKS_TO {
                incoming[edge.to] += 1;
            } else if edge.relation == "contains" && nodes[edge.from].item.collection() {
                parents[edge.to].push(edge.from);
            }
        }
        let named = |i: &usize| (nodes[*i].item.node.title.as_str(), nodes[*i].item.id());
        for parents in &mut parents {
            parents.sort_by(|a, b| named(a).cmp(&named(b)));
        }
        let holders: Vec<Option<usize>> = parents.iter().map(|p| p.first().copied()).collect();
        let paths = holders
            .iter()
            .flatten()
            .collect::<HashSet<_>>()
            .into_iter()
            .map(|holder| (*holder, path(&parents, root, *holder, nodes)))
            .collect();
        Self {
            incoming,
            holders,
            paths,
            root,
        }
    }

    /// A node's place in words: the titles from below the root down to it,
    /// joined by `/`. The root is its own title.
    fn path_text(&self, i: usize, nodes: &[Row]) -> String {
        let title = |i: &usize| nodes[*i].item.node.title.as_str();
        let above = self.holders[i].and_then(|holder| self.paths.get(&holder));
        let above = above.map_or(&[][..], Vec::as_slice);
        let above = above.iter().filter(|at| Some(**at) != self.root);
        let mut titles: Vec<&str> = above.map(title).collect();
        titles.push(title(&i));
        titles.join("/")
    }
}

/// From `root` to `focus` the shortest way, as [`Reader::path`] finds it; a
/// focus not under the root has the chain of its first collections.
fn path(parents: &[Vec<usize>], root: Option<usize>, focus: usize, nodes: &[Row]) -> Vec<usize> {
    if let Some(root) = root {
        if root == focus {
            return vec![focus];
        }
        // Each collection reached, with the member it was reached from.
        let mut toward: HashMap<usize, usize> = HashMap::new();
        let mut frontier = vec![focus];
        for _ in 0..MAX_DEPTH {
            let mut next = Vec::new();
            for chunk in frontier.chunks_mut(CHUNK) {
                chunk.sort_by(|a, b| nodes[*a].item.id().cmp(nodes[*b].item.id()));
                for child in chunk {
                    for parent in &parents[*child] {
                        if *parent == focus || toward.contains_key(parent) {
                            continue;
                        }
                        toward.insert(*parent, *child);
                        if *parent == root {
                            let mut out = vec![root];
                            let mut at = root;
                            while let Some(child) = toward.get(&at) {
                                out.push(*child);
                                at = *child;
                            }
                            return out;
                        }
                        next.push(*parent);
                    }
                }
            }
            next.truncate(MAX_MEMBERS);
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
    }
    let mut chain = vec![focus];
    while let Some(parent) = parents[chain[chain.len() - 1]].first() {
        if chain.contains(parent) || chain.len() > MAX_DEPTH {
            break;
        }
        chain.push(*parent);
    }
    chain.reverse();
    chain
}

#[cfg(test)]
#[path = "cypher_tests.rs"]
mod tests;
