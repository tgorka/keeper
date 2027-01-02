//! The river journey's two reads (RJ/AD-3; feature `module`): one frame of
//! the river map (`graph.river`) and the inspector's model of one node
//! (`graph.view_node`).
//!
//! **The replica only** (INV-18). Both read the domain's local replica
//! (`kg_*` rows, [`Graph`]): no `remote_*` call, no wait for the link, no
//! fence. The order is SQLite's (`json_extract` over the node's
//! properties), so a page of a 97-entry collection is never read whole.
//!
//! **Priority** (D-54, D-126) is `keeper:priority`, a whole number 0–99, lower
//! first. A bank's stones and a stone's rows are ordered by it, those without
//! one last, then by the owner stone's sort, then title, then id. Where nobody
//! chose a sort it is `updated` (most recently updated first, by the later of
//! the node's and its drive entry's `updated_event_id`, with missing times
//! last). Its band is high at [`HIGH_AT`] or less, low at [`LOW_AT`] or more,
//! normal otherwise, absent or not a valid priority. Anything below the frame's
//! `min_priority`, or beyond the budget, is counted, never dropped silently.
//!
//! **A topic** (D-58) is a collection whose `keeper:tag` is a tag of one or
//! two levels. Its members are what it contains and every node that carries
//! that tag or one below it ([`held`]), each once; the counts, the bands and
//! the pages are over them all. Neither the topic nor what contains it is one:
//! that is drawn as its parent. Nothing else about such a node changes: its
//! path stays that of the collection containing it, and a child stone that is
//! only tagged says so (`tagged`), for no edge joins it to the topic.
//!
//! **A row says the module it lies in** (D-63, [`Reader::modules`]): the
//! nearest collection above it, by `contains`, that has a `keeper:module`.
//!
//! **A stone says what it is** (D-72): its level 0, and the current stone its
//! level 1, each with whose text it is, as [`crate::level`] reads them. A stone
//! without a text has none, and no other level stands in for it.
//!
//! **A stone's view** (RJ/AD-5) is its `okf:extra.keeper.view`: `mode`
//! (`title`, `names`, `records`), `rows` (clamped to 1..=`graphRiverMaxRows`)
//! and `sort` (`updated`, `order`, `title`, `date` or a property key); each
//! field absent or not valid reads as the layout's default (Journey `names`
//! with 2 rows, Chart `title`; no sort chosen, which sorts by `updated`).
//!
//! **Unknown is unknown** (E01-REQ-13): a focus, selected or inspected node
//! that is not here answers [`RiverError::Unknown`], which the module words
//! exactly as the wire words a domain out of reach.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::Instant;

use keeper_graph_api::live::SETTINGS;
use keeper_graph_api::{
    GraphInspectorPropertyVm, GraphLocatorVm, GraphLock, GraphPropertyVm, GraphRiverBankVm,
    GraphRiverEdgeVm, GraphRiverFrameVm, GraphRiverLayout, GraphRiverLinkVm, GraphRiverNodeVm,
    GraphRiverPriority, GraphRiverRole, GraphRiverRowVm, GraphRiverStoneVm, GraphStandsFor,
    GraphStoneMode, GraphStoneViewVm, GraphValueKind, GraphViewNodeVm, GraphWriter, River, Until,
    RIVER_LIMITS,
};
use keeper_ports::server::ServerUrl;
use keeper_ports::Source;
use serde_json::{json, Map, Value};
use tracing::field::Empty;

use crate::level;
use crate::paths;
use crate::protocol::file_ref::{self, PROFILE_VERSION};
use crate::protocol::locator;
use crate::protocol::okf::{
    admits_module, admits_priority, CONFIGURES, MAX_TAG_LEVELS, MODULE, PRIORITY, PRIORITY_MAX,
    TAG, VARIANT_OF,
};
use crate::protocol::tag::normalise;
use crate::protocol::value::property_key;
use crate::queue::{Binding, GraphQueue};
use crate::ui::{self, Graph, Overlay, ReadError, UpdatedSchema, NOT_HERE};
use crate::{times, writer};

/// The relation a document's link is (`okf-profile.json`).
pub const LINKS_TO: &str = "okf:links_to";
/// The child stones Journey draws on one page of its bank when the frame
/// names no `page_size`: the bend's and the falls' right-bank slots.
pub const JOURNEY_PAGE: usize = 4;
/// The most child stones a Journey page may hold: the bridge's right-bank
/// slots (E02-REQ-47).
pub const JOURNEY_MAX_PAGE: u32 = 5;
/// The most source stones drawn for the selected row's incoming links.
pub const MAX_SOURCES: usize = 3;
/// The most incoming links `graph.view_node` lists.
pub const MAX_LINKS: usize = 100;
/// `keeper:priority` at or below this is high priority.
pub const HIGH_AT: u8 = 33;
/// `keeper:priority` at or above this is low priority.
pub const LOW_AT: u8 = 67;
/// The `keeper:priority` a band writes: one number per band, inside it.
pub const WRITES: [(GraphRiverPriority, u8); 3] = [
    (GraphRiverPriority::High, 20),
    (GraphRiverPriority::Normal, 50),
    (GraphRiverPriority::Low, 80),
];
/// The rows a stone without a stored `rows` lists.
const DEFAULT_ROWS: u32 = 2;
/// The most member collections one bank considers (a hub is never read
/// whole).
const MAX_MEMBERS: usize = 500;
/// The most incoming links of the selected row read for its sources.
const MAX_INCOMING: usize = 200;
/// The most `okf:links_to` edges one frame draws.
const MAX_EDGES: usize = 256;
/// The deepest path from the root read.
const MAX_DEPTH: usize = 64;
/// Ids bound per SQL `IN (…)` while walking up.
const CHUNK: usize = 200;

/// Why a journey read has no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RiverError {
    /// The node named is not here (or not active), or the domain has no
    /// root: answered exactly as a domain out of reach.
    #[error("unknown_domain")]
    Unknown,
    /// The domain's graph rows are not on this device.
    #[error("{NOT_HERE}")]
    NotHere,
    #[error("this domain's graph could not be read here: {0}")]
    Replica(String),
}

impl From<ReadError> for RiverError {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::NotHere => Self::NotHere,
            ReadError::Replica(detail) => Self::Replica(detail),
        }
    }
}

type Rows = Vec<Map<String, Value>>;
/// An edge as `(id, from, to)`.
type Ends = (String, String, String);

// ── SQL ────────────────────────────────────────────────────────────────

/// The priority of node `n`: [`number`]'s rule in SQL.
macro_rules! number_sql {
    () => {
        "(CASE WHEN (instr(n.properties, 'keeper:priority') > 0 OR instr(n.properties, '\\u') > 0) \
           AND json_type(n.properties, '$.\"keeper:priority\"') IN ('integer', 'real') \
           AND json_extract(n.properties, '$.\"keeper:priority\"') BETWEEN 0 AND 99 \
           AND json_extract(n.properties, '$.\"keeper:priority\"') \
             = CAST(json_extract(n.properties, '$.\"keeper:priority\"') AS INTEGER) \
         THEN CAST(json_extract(n.properties, '$.\"keeper:priority\"') AS INTEGER) END)"
    };
}
pub(crate) const NUMBER: &str = number_sql!();

/// The `files_entries.id` named by node `n` in the same domain (`file_ref::named`).
/// Matches the expression indexed by `_keeper_kg_nodes_active_id` and
/// `_keeper_kg_nodes_active_order` in `keeper-replica`.
macro_rules! entry_id_sql {
    () => {
        "(CASE WHEN n.kind = 'Resource' \
           AND json_extract(n.properties, '$.\"$locator\".kind') = 'internal' \
           AND json_type(n.properties, '$.\"$locator\".locator') = 'text' \
           AND substr(json_extract(n.properties, '$.\"$locator\".locator'), 1, length(n.graph) + 7) = 'files:' || n.graph || '/' \
           AND length(json_extract(n.properties, '$.\"$locator\".locator')) = length(n.graph) + 33 \
           THEN substr(json_extract(n.properties, '$.\"$locator\".locator'), length(n.graph) + 8) \
         WHEN n.kind = 'Collection' \
           AND json_type(n.properties, '$.\"okf:directory\"') = 'text' \
           AND substr(json_extract(n.properties, '$.\"okf:directory\"'), 1, length(n.graph) + 7) = 'files:' || n.graph || '/' \
           AND length(json_extract(n.properties, '$.\"okf:directory\"')) = length(n.graph) + 33 \
           THEN substr(json_extract(n.properties, '$.\"okf:directory\"'), length(n.graph) + 8) \
         END)"
    };
}
pub(crate) const ENTRY_ID: &str = entry_id_sql!();

/// What node `n`'s edges say of what it stands for ([`stands_for`]): `configures`
/// where it configures something, `settings` where it lies directly in a folder of
/// the module [`SETTINGS`].
macro_rules! place_sql {
    () => {
        "(CASE WHEN EXISTS (SELECT 1 FROM kg_edges sc WHERE sc.graph = n.graph \
           AND sc.from_id = n.id AND sc.type = 'keeper:configures' \
           AND sc.lifecycle = 'active') THEN 'configures' \
         WHEN EXISTS (SELECT 1 FROM kg_edges sh CROSS JOIN kg_nodes sf \
           ON sf.graph = sh.graph AND sf.id = sh.from_id \
           WHERE sh.graph = n.graph AND sh.to_id = n.id AND sh.type = 'contains' \
           AND sh.lifecycle = 'active' AND sf.kind = 'Collection' \
           AND sf.lifecycle = 'active' AND sf.merged_into_id IS NULL \
           AND json_extract(sf.properties, '$.\"keeper:module\"') = 'settings') \
         THEN 'settings' END)"
    };
}

/// The 10-character Crockford Base32 millisecond timestamp prefix of a valid
/// 26-character ULID in SQL column `$col`, or `NULL` when absent or not a ULID.
/// Lexicographic ASCII order over these 10 uppercase characters matches the
/// 48-bit millisecond timestamp exactly, including exact millisecond ties.
macro_rules! ulid_ts_sql {
    ($col:expr) => {
        concat!(
            "(CASE WHEN length(",
            $col,
            ") = 26 AND substr(upper(",
            $col,
            "), 1, 1) BETWEEN '0' AND '7' \
             AND upper(",
            $col,
            ") NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*' \
             THEN substr(upper(",
            $col,
            "), 1, 10) END)"
        )
    };
}

pub(crate) const ULID_TS_NODE: &str = ulid_ts_sql!("n.updated_event_id");
pub(crate) const ULID_TS_FILE: &str = ulid_ts_sql!("f.updated_event_id");

/// The 10-character ULID timestamp prefix of the `files_entries` row named by
/// node `n` in the same domain (`file_ref::named`), looked up by primary key
/// `files_entries.id`.
macro_rules! file_updated_ts_sql {
    () => {
        concat!(
            "(SELECT ",
            ulid_ts_sql!("f.updated_event_id"),
            " FROM files_entries f WHERE f.domain = n.graph AND f.id = ",
            entry_id_sql!(),
            ")"
        )
    };
}

/// A node's columns as the river reads them (`n`): its number only when it
/// is a valid priority, its module and its tag only when they are a
/// collection's text, its date only when it is text or a number, its source
/// only when that has a kind, its view only when it is an object. `names` is the
/// text that would name an entry of the drive (`file_ref`), `place` what its edges
/// say of it.
const NODE: &str = concat!(
    "n.id AS id, n.kind AS kind, n.title AS title, ",
    number_sql!(),
    " AS number, \
     CASE WHEN n.kind = 'Collection' \
       AND json_type(n.properties, '$.\"keeper:module\"') = 'text' \
       THEN json_extract(n.properties, '$.\"keeper:module\"') END AS module, \
     CASE WHEN n.kind = 'Collection' \
       AND json_type(n.properties, '$.\"keeper:tag\"') = 'text' \
       THEN json_extract(n.properties, '$.\"keeper:tag\"') END AS tag, \
     CASE WHEN json_type(n.properties, '$.\"okf:extra\".date') IN ('text', 'integer', 'real') \
       THEN CAST(json_extract(n.properties, '$.\"okf:extra\".date') AS TEXT) END AS date, \
     CASE WHEN json_type(n.properties, '$.\"$locator\".kind') = 'text' \
       THEN json_extract(n.properties, '$.\"$locator\".kind') END AS source, \
     CASE WHEN n.kind = 'Resource' \
       AND json_extract(n.properties, '$.\"$locator\".kind') = 'internal' \
       THEN json_extract(n.properties, '$.\"$locator\".locator') \
       ELSE json_extract(n.properties, '$.\"okf:directory\"') END AS names, ",
    place_sql!(),
    " AS place, \
     CASE WHEN json_type(n.properties, '$.\"okf:extra\".keeper.view') = 'object' \
       THEN json_extract(n.properties, '$.\"okf:extra\".keeper.view') END AS view"
);

/// The SQL expression for `updated_ts` given which tables expose
/// `updated_event_id` on this replica (D-126).
pub(crate) fn updated_ts_sql(schema: UpdatedSchema) -> &'static str {
    match (schema.nodes, schema.files) {
        (true, true) => concat!(
            "NULLIF(MAX(COALESCE(",
            ulid_ts_sql!("n.updated_event_id"),
            ", ''), COALESCE(",
            file_updated_ts_sql!(),
            ", '')), '')"
        ),
        (true, false) => ulid_ts_sql!("n.updated_event_id"),
        (false, true) => file_updated_ts_sql!(),
        (false, false) => "NULL",
    }
}

/// [`NODE`] extended with `updated_ts` for `schema`.
pub(crate) fn node_sql(schema: UpdatedSchema) -> String {
    format!("{NODE}, {} AS updated_ts", updated_ts_sql(schema))
}

/// Milliseconds since 1970 decoded from a valid 26-character Crockford Base32
/// ULID event id, matching [`ulid_ts_sql`]'s validation rule.
pub(crate) fn ulid_event_ms(event_id: &str) -> Option<i64> {
    let bytes = event_id.as_bytes();
    if bytes.len() != 26 {
        return None;
    }
    let first = bytes[0].to_ascii_uppercase();
    if !matches!(first, b'0'..=b'7') {
        return None;
    }
    if !bytes.iter().all(|b| {
        let u = b.to_ascii_uppercase();
        matches!(u, b'0'..=b'9' | b'A'..=b'H' | b'J' | b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z')
    }) {
        return None;
    }
    let prefix: String = event_id[..10].to_ascii_uppercase();
    ulid_prefix_ms(&prefix)
}

/// The `files_entries.id` named by node `kind` + `properties` for `updated_ts`
/// lookup, matching [`file_updated_ts_sql`]'s exact contract.
pub(crate) fn file_updated_entry_id(
    domain: &str,
    kind: &str,
    properties: &Map<String, Value>,
) -> Option<String> {
    let raw = if kind == "Resource" {
        let loc = properties.get(locator::MEMBER).and_then(Value::as_object)?;
        if loc.get("kind").and_then(Value::as_str) != Some("internal") {
            return None;
        }
        loc.get("locator").and_then(Value::as_str)?
    } else if kind == "Collection" {
        properties
            .get(file_ref::DIRECTORY)
            .and_then(Value::as_str)?
    } else {
        return None;
    };
    let expected_len = domain.len() + 33;
    if raw.len() != expected_len {
        return None;
    }
    let rest = raw
        .strip_prefix("files:")?
        .strip_prefix(domain)?
        .strip_prefix('/')?;
    (rest.len() == 26).then(|| rest.to_owned())
}

/// Milliseconds since 1970 decoded from a 10-character Crockford Base32 ULID
/// timestamp prefix produced by [`updated_ts_sql`].
fn ulid_prefix_ms(prefix: &str) -> Option<i64> {
    if prefix.len() != 10 {
        return None;
    }
    let mut full = String::with_capacity(26);
    full.push_str(prefix);
    full.push_str("0000000000000000");
    ui::notes::written_at(&full)
}

/// The first keys of every order over [`NODE`]'s columns: lower first, and
/// what has no priority after what has one.
pub(crate) const BY_NUMBER: &str = "number IS NULL, number";

/// Node `n` is active and not merged away.
pub(crate) const ACTIVE: &str = "n.lifecycle = 'active' AND n.merged_into_id IS NULL";

/// The band of node `n` as a rank: 0 high, 1 normal, 2 low — [`priority`]'s
/// rule in SQL, over the same [`HIGH_AT`] and [`LOW_AT`]: the one band rule
/// a journey read filters by (story 1.2's search reuses it).
pub(crate) fn band_sql() -> String {
    format!("(CASE WHEN {NUMBER} <= {HIGH_AT} THEN 0 WHEN {NUMBER} >= {LOW_AT} THEN 2 ELSE 1 END)")
}

/// Tag `t` is `tag` or lies below it: `a/b` lies below `a`, `ab` does not.
/// `escaped` is the same tag as [`ui::like`] writes it. The one rule of a
/// journey read.
pub(crate) fn lies_under(tag: &str, escaped: &str) -> String {
    format!("(t.text = {tag} OR t.text LIKE {escaped} || '/%' ESCAPE '\\')")
}

/// The memberships `nt` in `domain` of every node that carries `tag` or one
/// below it, as a `FROM … WHERE …`, with what it binds.
pub(crate) fn carrying(domain: &str, tag: &str) -> (String, [Value; 3]) {
    let sql = format!(
        "FROM kg_tags t JOIN kg_node_tags nt ON nt.graph = t.graph AND nt.tag_id = t.id \
         WHERE t.graph = ? AND {}",
        lies_under("?", "?")
    );
    (sql, [json!(domain), json!(tag), json!(ui::like(tag))])
}

/// The node of the membership `nt` may be a member of the topic `owner` by its
/// tag: it is not the topic, and does not contain it.
pub(crate) fn may_join(owner: &str) -> String {
    format!(
        "nt.node_id <> {owner} AND nt.node_id NOT IN (SELECT u.from_id FROM kg_edges u \
         WHERE u.graph = nt.graph AND u.to_id = {owner} AND u.type = 'contains' \
         AND u.lifecycle = 'active')"
    )
}

/// `owner`'s active members in `domain` as a source of rows `(graph, to_id,
/// properties)`, with what it binds: what `owner` contains, by its edges, and
/// of a topic every node that carries its tag or one below it ([`may_join`]),
/// which has no edge and so no properties. A node may be in it more than once.
/// Join it with `CROSS`: few are members, and SQLite would start at every node.
pub(crate) fn held(owner: &Item, domain: &str) -> (String, Vec<Value>) {
    let mut sql = "SELECT c.graph AS graph, c.to_id AS to_id, c.properties AS properties \
         FROM kg_edges c WHERE c.graph = ? AND c.from_id = ? AND c.type = 'contains' \
         AND c.lifecycle = 'active'"
        .to_owned();
    let mut params = vec![json!(domain), json!(owner.id())];
    if let Some(tag) = &owner.node.tag {
        let (carrying, bound) = carrying(domain, tag);
        sql.push_str(&format!(
            " AND c.to_id <> c.from_id \
             UNION ALL SELECT nt.graph, nt.node_id, NULL {carrying} AND {}",
            may_join("?")
        ));
        params.extend(bound);
        params.extend([json!(owner.id()), json!(owner.id())]);
    }
    (format!("({sql})"), params)
}

/// Node `m` is not a variant of another that is on the map.
const NO_VARIANT: &str = "NOT EXISTS (SELECT 1 FROM kg_edges w CROSS JOIN kg_nodes k \
     ON k.graph = w.graph AND k.id = w.to_id WHERE w.graph = m.graph AND w.from_id = m.id \
     AND w.type = 'keeper:variant_of' AND w.lifecycle = 'active' AND k.id <> m.id \
     AND k.lifecycle = 'active' AND k.merged_into_id IS NULL)";

/// Node `n` is a row of the list of the collection `owner`, an SQL expression of
/// its id: it is no variant whose main file stands in the same list (D-90). One
/// whose main file is gone, or lies elsewhere, is a row of its own, and so is one
/// of a file that is a variant itself: nothing leaves a list without a row that
/// says so. `tag` is the owner's, when it is a topic; what it binds comes with it.
///
/// The `+` has SQLite look a main file's few holders through and not, once for each
/// variant, all that a large folder holds.
pub(crate) fn is_a_row(domain: &str, owner: &str, tag: Option<&str>) -> (String, Vec<Value>) {
    let mut sql = format!(
        " AND NOT EXISTS (SELECT 1 FROM kg_edges v CROSS JOIN kg_nodes m \
           ON m.graph = v.graph AND m.id = v.to_id \
         WHERE v.graph = n.graph AND v.from_id = n.id AND v.type = '{VARIANT_OF}' \
         AND v.lifecycle = 'active' AND m.id <> n.id AND m.lifecycle = 'active' \
         AND m.merged_into_id IS NULL AND {NO_VARIANT} \
         AND (EXISTS (SELECT 1 FROM kg_edges h WHERE h.graph = m.graph AND h.to_id = m.id \
           AND +h.from_id = {owner} AND h.type = 'contains' AND h.lifecycle = 'active')"
    );
    let mut bound = Vec::new();
    if let Some(tag) = tag {
        let (carrying, params) = carrying(domain, tag);
        sql.push_str(&format!(" OR m.id IN (SELECT nt.node_id {carrying})"));
        bound.extend(params);
    }
    sql.push_str("))");
    (sql, bound)
}

/// [`is_a_row`] of the list of `owner`, with all it binds.
pub(crate) fn a_row_of(owner: &Item, domain: &str) -> (String, Vec<Value>) {
    let (sql, bound) = is_a_row(domain, "?", owner.node.tag.as_deref());
    let mut params = vec![json!(owner.id())];
    params.extend(bound);
    (sql, params)
}

pub(crate) fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

pub(crate) fn ids(values: &[String]) -> impl Iterator<Item = Value> + '_ {
    values.iter().map(|id| json!(id))
}

pub(crate) fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub(crate) fn count(row: &Map<String, Value>, key: &str) -> u32 {
    row.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

pub(crate) fn len(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

pub(crate) fn limit(n: usize) -> Value {
    json!(i64::try_from(n).unwrap_or(i64::MAX))
}

// ── priority, views, sorts ─────────────────────────────────────────────

/// The band of a node's number (D-54): high at [`HIGH_AT`] or less, low at
/// [`LOW_AT`] or more, normal from 34 to 66, when absent and when no
/// priority (past 99). The one band rule; [`band_sql`] is its SQL form.
#[must_use]
pub fn priority(number: Option<u8>) -> GraphRiverPriority {
    match number {
        Some(n) if i64::from(n) > PRIORITY_MAX => GraphRiverPriority::Normal,
        Some(n) if n <= HIGH_AT => GraphRiverPriority::High,
        Some(n) if n >= LOW_AT => GraphRiverPriority::Low,
        _ => GraphRiverPriority::Normal,
    }
}

/// The `keeper:priority` that `priority` writes ([`WRITES`]).
#[must_use]
pub fn number_of(priority: GraphRiverPriority) -> u8 {
    WRITES
        .iter()
        .find(|(band, _)| *band == priority)
        .map_or(50, |(_, value)| *value)
}

/// A band's rank in the SQL order (high first).
pub(crate) fn rank(priority: GraphRiverPriority) -> i64 {
    match priority {
        GraphRiverPriority::High => 0,
        GraphRiverPriority::Normal => 1,
        GraphRiverPriority::Low => 2,
    }
}

/// Every band shown.
const ALL: i64 = 2;

/// A valid `keeper:priority`: a whole number 0 to 99, `50.0` being 50.
pub(crate) fn number(value: &Value) -> Option<u8> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Whole, and 0 to 99.
    value
        .as_f64()
        .filter(|_| admits_priority(value))
        .map(|n| n as u8)
}

/// How a stone orders its rows and its bank (design note of story 1.1, D-126).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Sort {
    /// Later of the node's and its drive entry's `updated_event_id`, newest first.
    Updated,
    /// The `contains` edge's `order_key`: the drive's own order.
    Order,
    Title,
    /// `okf:extra.date`, newest first.
    Date,
    /// A property's value, ascending.
    Property(String),
}

impl Sort {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "updated" => Some(Self::Updated),
            "order" => Some(Self::Order),
            "title" => Some(Self::Title),
            "date" => Some(Self::Date),
            key if property_key(key) && !key.contains(['"', '\\']) => {
                Some(Self::Property(key.to_owned()))
            }
            _ => None,
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Updated => "updated".to_owned(),
            Self::Order => "order".to_owned(),
            Self::Title => "title".to_owned(),
            Self::Date => "date".to_owned(),
            Self::Property(key) => key.clone(),
        }
    }

    /// The sort key over `n` (node) and `e` (its `contains` edge), its
    /// direction, and the JSON path it binds, if any. `None` for
    /// [`Sort::Updated`], which orders directly by [`node_sql`]'s `updated_ts`
    /// column without recomputing the lookup in `MIN(...)`.
    pub(crate) fn sql(&self) -> Option<(&'static str, &'static str, Option<String>)> {
        match self {
            Self::Updated => None,
            Self::Order => Some(("json_extract(e.properties, '$.order_key')", "ASC", None)),
            Self::Title => Some(("n.title", "ASC", None)),
            Self::Date => Some((
                "CASE WHEN json_type(n.properties, '$.\"okf:extra\".date') \
                   IN ('text', 'integer', 'real') \
                 THEN json_extract(n.properties, '$.\"okf:extra\".date') END",
                "DESC",
                None,
            )),
            Self::Property(key) => Some((
                "json_extract(n.properties, ?)",
                "ASC",
                Some(format!("$.\"{key}\"")),
            )),
        }
    }
}

/// Whether `text` names a sort a frame may ask for: `updated`, `order`, `title`,
/// `date` or a property key.
#[must_use]
pub fn sort_ok(text: &str) -> bool {
    Sort::parse(text).is_some()
}

/// The frame's overrides of every stone's stored view (`graph.river`'s
/// `mode`, `rows_per_stone` and `sort`).
#[derive(Clone, Copy, Default)]
struct Overrides<'a> {
    mode: Option<GraphStoneMode>,
    rows: Option<u32>,
    sort: Option<&'a str>,
}

/// A stone's view: its stored `okf:extra.keeper.view` field by field over
/// the layout's defaults, then the frame's overrides; where neither names a
/// sort, [`Sort::Updated`] (D-126).
fn view_of(
    stored: Option<&Value>,
    layout: GraphRiverLayout,
    over: Overrides<'_>,
) -> (GraphStoneViewVm, Sort) {
    let mut mode = match layout {
        GraphRiverLayout::Journey => GraphStoneMode::Names,
        GraphRiverLayout::Chart => GraphStoneMode::Title,
    };
    let mut rows = DEFAULT_ROWS;
    let mut chosen = None;
    let stored = stored.and_then(Value::as_object);
    if let Some(view) = stored {
        match view.get("mode").and_then(Value::as_str) {
            Some("title") => mode = GraphStoneMode::Title,
            Some("names") => mode = GraphStoneMode::Names,
            Some("records") => mode = GraphStoneMode::Records,
            _ => {}
        }
        if let Some(n) = view.get("rows").and_then(Value::as_u64) {
            rows = u32::try_from(n).unwrap_or(u32::MAX);
        }
        chosen = view
            .get("sort")
            .and_then(Value::as_str)
            .and_then(Sort::parse);
    }
    if let Some(over) = over.mode {
        mode = over;
    }
    if let Some(n) = over.rows {
        rows = n;
    }
    chosen = over.sort.and_then(Sort::parse).or(chosen);
    let sort_chosen = chosen.is_some();
    let sort = chosen.unwrap_or(Sort::Updated);
    let view = GraphStoneViewVm {
        mode,
        rows: rows.clamp(1, RIVER_LIMITS.max_rows),
        sort: sort.name(),
        sort_chosen,
        stored: stored.is_some(),
    };
    (view, sort)
}

/// Why property `key` is locked in the inspector.
fn lock(key: &str) -> GraphLock {
    if key == locator::MEMBER || key == file_ref::DIRECTORY {
        GraphLock::Source
    } else if ui::generated_key(key) {
        GraphLock::Derived
    } else if ui::kept_key(key).is_some() {
        GraphLock::Server
    } else {
        GraphLock::None
    }
}

// ── what a node stands for ─────────────────────────────────────────────

/// The entry of `domain` that a node of `kind` names: a `Resource` by its
/// `internal` locator, a `Collection` by its `okf:directory`, as `names` has it.
fn entry_of(domain: &str, kind: &str, source: Option<&str>, names: Option<&str>) -> Option<String> {
    (kind == "Collection" || (kind == "Resource" && source == Some("internal")))
        .then(|| names.and_then(file_ref::parse))
        .flatten()
        .filter(|target| target.domain == domain)
        .map(|target| target.entry_id)
}

/// What decides what a node stands for, as [`NODE`]'s columns have it.
struct Stands<'a> {
    kind: &'a str,
    module: Option<&'a str>,
    /// Its locator's kind.
    source: Option<&'a str>,
    /// It has a text that would name an entry, whatever that names.
    named: bool,
    /// It names an entry of its own domain ([`entry_of`]).
    entry: bool,
    place: Option<&'a str>,
}

/// What a node stands for in its drive (D-109), the first that is so: it is
/// outside keeper (`source` says it), a setting, a folder or a file, in the graph
/// alone. One that names an entry nobody can find here says nothing.
fn stands_for(node: &Stands<'_>) -> Option<GraphStandsFor> {
    if node.source.is_some_and(|kind| kind != "internal") {
        None
    } else if node.place == Some("configures") {
        Some(GraphStandsFor::Setting)
    } else if node.entry {
        if node.module == Some(SETTINGS) || node.place == Some("settings") {
            Some(GraphStandsFor::Setting)
        } else if node.kind == "Collection" {
            Some(GraphStandsFor::Folder)
        } else {
            Some(GraphStandsFor::File)
        }
    } else if node.source.is_none() && !node.named {
        Some(GraphStandsFor::Graph)
    } else {
        None
    }
}

// ── rows read ──────────────────────────────────────────────────────────

/// The tag a collection's `keeper:tag` defines: `value` as every tag is read,
/// of at most [`MAX_TAG_LEVELS`] levels. `None`: an ordinary collection.
pub(crate) fn defined_tag(value: &str) -> Option<String> {
    normalise(value).filter(|tag| tag.split('/').count() <= MAX_TAG_LEVELS)
}

/// A node as the river reads it, with its stored view.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub(crate) node: GraphRiverNodeVm,
    view: Option<Value>,
}

#[derive(Default)]
struct TiedInspector {
    variants: Vec<Item>,
    variant_of: Option<Item>,
    configures: Vec<Item>,
}

impl Item {
    pub(crate) fn of(row: &Map<String, Value>, domain: &str) -> Option<Self> {
        let id = text(row, "id")?;
        let number = row.get("number").and_then(number);
        let kind = text(row, "kind")?;
        let module = row
            .get("module")
            .filter(|module| admits_module(module))
            .and(text(row, "module"));
        let source = text(row, "source");
        let names = text(row, "names");
        let stands_for = stands_for(&Stands {
            kind: &kind,
            module: module.as_deref(),
            source: source.as_deref(),
            named: row.get("names").is_some_and(|names| !names.is_null()),
            entry: entry_of(domain, &kind, source.as_deref(), names.as_deref()).is_some(),
            place: row.get("place").and_then(Value::as_str),
        });
        Some(Self {
            node: GraphRiverNodeVm {
                link: keeper_graph_api::node_link(domain, &id),
                kind,
                title: text(row, "title").unwrap_or_default(),
                priority: priority(number),
                priority_number: number,
                importance: None,
                module,
                tag: text(row, "tag").and_then(|tag| defined_tag(&tag)),
                date: text(row, "date"),
                source: source.filter(|kind| kind != "internal"),
                stands_for,
                updated_ms: text(row, "updated_ts").as_deref().and_then(ulid_prefix_ms),
                id,
            },
            view: text(row, "view").and_then(|raw| serde_json::from_str(&raw).ok()),
        })
    }

    /// Build an [`Item`] directly in Rust from raw `kg_nodes` fields and its
    /// already-parsed `properties` object, avoiding SQLite `json_extract` and
    /// correlated subqueries when loading an entire graph into memory.
    pub(crate) fn from_properties(
        domain: &str,
        id: String,
        kind: String,
        title: String,
        properties: &Map<String, Value>,
        place: Option<&str>,
        updated_ms: Option<i64>,
    ) -> Self {
        let number = properties.get(PRIORITY).and_then(number);
        let module = if kind == "Collection" {
            properties
                .get(MODULE)
                .filter(|m| m.is_string() && admits_module(m))
                .and_then(Value::as_str)
                .map(str::to_owned)
        } else {
            None
        };
        let tag = if kind == "Collection" {
            properties
                .get(TAG)
                .and_then(Value::as_str)
                .and_then(defined_tag)
        } else {
            None
        };
        let extra = properties.get("okf:extra").and_then(Value::as_object);
        let date = extra.and_then(|e| e.get("date")).and_then(|d| match d {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
        let loc = properties.get(locator::MEMBER).and_then(Value::as_object);
        let source = loc
            .and_then(|l| l.get("kind"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let names_val = if kind == "Resource" && source.as_deref() == Some("internal") {
            loc.and_then(|l| l.get("locator"))
        } else {
            properties.get(file_ref::DIRECTORY)
        };
        let names = names_val.and_then(Value::as_str);
        let stands_for = stands_for(&Stands {
            kind: &kind,
            module: module.as_deref(),
            source: source.as_deref(),
            named: names_val.is_some_and(|v| !v.is_null()),
            entry: entry_of(domain, &kind, source.as_deref(), names).is_some(),
            place,
        });
        let view = extra
            .and_then(|e| e.get("keeper"))
            .and_then(Value::as_object)
            .and_then(|k| k.get("view"))
            .filter(|v| v.is_object())
            .cloned();
        Self {
            node: GraphRiverNodeVm {
                link: keeper_graph_api::node_link(domain, &id),
                kind,
                title,
                priority: priority(number),
                priority_number: number,
                importance: None,
                module,
                tag,
                date,
                source: source.filter(|kind| kind != "internal"),
                stands_for,
                updated_ms,
                id,
            },
            view,
        }
    }

    pub(crate) fn id(&self) -> &str {
        &self.node.id
    }

    pub(crate) fn collection(&self) -> bool {
        self.node.kind == "Collection"
    }

    fn below(&self, threshold: i64) -> bool {
        rank(self.node.priority) > threshold
    }
}

/// Which members a read takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    Collections,
    Entries,
    Any,
}

impl Which {
    fn filter(self) -> &'static str {
        match self {
            Self::Collections => " AND n.kind = 'Collection'",
            Self::Entries => " AND n.kind <> 'Collection'",
            Self::Any => "",
        }
    }
}

/// A collection's members by kind, and how many of each are below the
/// frame's priority.
#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    collections: u32,
    entries: u32,
    collections_below: u32,
    entries_below: u32,
}

impl Counts {
    fn of(row: &Map<String, Value>) -> Self {
        Self {
            collections: count(row, "collections"),
            entries: count(row, "entries"),
            collections_below: count(row, "collections_below"),
            entries_below: count(row, "entries_below"),
        }
    }
}

/// One domain's rows, read for the river.
pub(crate) struct Reader<'a> {
    pub(crate) graph: &'a Graph<'a>,
    pub(crate) domain: &'a str,
}

impl Reader<'_> {
    pub(crate) fn query(&self, sql: &str, params: &[Value]) -> Result<Rows, ReadError> {
        self.graph.query(sql, params)
    }

    pub(crate) fn node_sql(&self) -> Result<String, ReadError> {
        Ok(node_sql(self.graph.updated_schema()?))
    }

    /// Last update time of node `id` (active, archived or merged), decoded from
    /// the later of `kg_nodes.updated_event_id` and its same-domain
    /// `files_entries.updated_event_id` (D-126).
    fn updated_ms(&self, id: &str) -> Result<Option<i64>, ReadError> {
        let updated = updated_ts_sql(self.graph.updated_schema()?);
        let sql = format!(
            "SELECT {updated} AS updated_ts FROM kg_nodes n WHERE n.graph = ?1 AND n.id = ?2"
        );
        Ok(self
            .query(&sql, &[json!(self.domain), json!(id)])?
            .first()
            .and_then(|row| text(row, "updated_ts"))
            .as_deref()
            .and_then(ulid_prefix_ms))
    }

    /// [`held`] without what stands for a text from outside: that one is a part of
    /// the file beside it, and is neither listed nor counted.
    fn held(&self, owner: &Item) -> (String, Vec<Value>) {
        let (held, mut bound) = held(owner, self.domain);
        let (left_out, ids) = ui::left_out("m.to_id", self.graph.texts_from_outside());
        if ids.is_none() {
            return (held, bound);
        }
        bound.extend(ids);
        let all =
            format!("(SELECT m.graph, m.to_id, m.properties FROM {held} m WHERE 1{left_out})");
        (all, bound)
    }

    pub(crate) fn items(&self, rows: &Rows) -> Vec<Item> {
        rows.iter()
            .filter_map(|row| Item::of(row, self.domain))
            .collect()
    }

    /// Node `id`, when it is here and active.
    pub(crate) fn node(&self, id: &str) -> Result<Option<Item>, ReadError> {
        let node = self.node_sql()?;
        let sql =
            format!("SELECT {node} FROM kg_nodes n WHERE n.graph = ?1 AND n.id = ?2 AND {ACTIVE}");
        Ok(self
            .query(&sql, &[json!(self.domain), json!(id)])?
            .first()
            .and_then(|row| Item::of(row, self.domain)))
    }

    /// The domain's root `Collection`: the one carrying
    /// `okf:profile_version`, else the first collection nothing contains.
    pub(crate) fn root(&self) -> Result<Option<Item>, ReadError> {
        let profiled = format!(
            "SELECT n.id AS id FROM kg_nodes n WHERE n.graph = ?1 AND n.kind = 'Collection' \
             AND {ACTIVE} \
             AND (instr(n.properties, '{PROFILE_VERSION}') > 0 OR instr(n.properties, '\\u') > 0) \
             AND json_type(n.properties, '$.\"{PROFILE_VERSION}\"') IS NOT NULL \
             ORDER BY n.title, n.id LIMIT 1"
        );
        if let Some(id) = self
            .query(&profiled, &[json!(self.domain)])?
            .first()
            .and_then(|row| text(row, "id"))
        {
            return self.node(&id);
        }
        let top = format!(
            "SELECT n.id AS id FROM kg_nodes n WHERE n.graph = ?1 AND n.kind = 'Collection' \
             AND {ACTIVE} AND NOT EXISTS (SELECT 1 FROM kg_edges e WHERE e.graph = n.graph \
               AND e.to_id = n.id AND e.type = 'contains' AND e.lifecycle = 'active') \
             ORDER BY n.title, n.id LIMIT 1"
        );
        match self
            .query(&top, &[json!(self.domain)])?
            .first()
            .and_then(|row| text(row, "id"))
        {
            Some(id) => self.node(&id),
            None => Ok(None),
        }
    }

    /// The domain's topics.
    pub(crate) fn topics(&self) -> Result<Vec<Item>, ReadError> {
        let node = self.node_sql()?;
        let sql = format!(
            "SELECT {node} FROM kg_nodes n WHERE n.graph = ?1 AND n.kind = 'Collection' \
             AND {ACTIVE} AND json_type(n.properties, '$.\"{TAG}\"') = 'text'"
        );
        let mut topics = self.items(&self.query(&sql, &[json!(self.domain)])?);
        topics.retain(|topic| topic.node.tag.is_some());
        Ok(topics)
    }

    /// The domain's topics as `(id, normalised_tag)` without hydrating full
    /// [`NODE`] columns or correlated subqueries.
    pub(crate) fn topics_light(&self) -> Result<Vec<(String, String)>, ReadError> {
        let sql = format!(
            "SELECT n.id AS id, json_extract(n.properties, '$.\"{TAG}\"') AS tag \
             FROM kg_nodes n WHERE n.graph = ?1 AND n.kind = 'Collection' \
             AND {ACTIVE} AND json_type(n.properties, '$.\"{TAG}\"') = 'text'"
        );
        Ok(self
            .query(&sql, &[json!(self.domain)])?
            .iter()
            .filter_map(|row| {
                let id = text(row, "id")?;
                let tag = text(row, "tag").and_then(|tag| defined_tag(&tag))?;
                Some((id, tag))
            })
            .collect())
    }

    /// The active collections holding each of `children`, as
    /// `(child, collection)`, each child's by the collection's title, id.
    pub(crate) fn parents(&self, children: &[String]) -> Result<Vec<(String, Item)>, ReadError> {
        let node = self.node_sql()?;
        let mut out = Vec::new();
        for chunk in children.chunks(CHUNK) {
            let sql = format!(
                "SELECT e.to_id AS child, {node} FROM kg_edges e CROSS JOIN kg_nodes n \
                   ON n.graph = e.graph AND n.id = e.from_id \
                 WHERE e.graph = ? AND e.type = 'contains' AND e.lifecycle = 'active' \
                 AND n.kind = 'Collection' AND {ACTIVE} AND e.to_id IN ({}) \
                 ORDER BY e.to_id, n.title, n.id",
                placeholders(chunk.len())
            );
            let mut params = vec![json!(self.domain)];
            params.extend(ids(chunk));
            for row in self.query(&sql, &params)? {
                if let (Some(child), Some(item)) =
                    (text(&row, "child"), Item::of(&row, self.domain))
                {
                    out.push((child, item));
                }
            }
        }
        Ok(out)
    }

    /// Each of `children`'s first collection.
    pub(crate) fn holders(&self, children: &[String]) -> Result<HashMap<String, Item>, ReadError> {
        let mut out = HashMap::new();
        for (child, parent) in self.parents(children)? {
            out.entry(child).or_insert(parent);
        }
        Ok(out)
    }

    /// The module each of `nodes` lies in: the nearest collection above it that
    /// has a `keeper:module`, of two as near the first by title, id. One below
    /// no module has none.
    pub(crate) fn modules(
        &self,
        nodes: &[String],
    ) -> Result<HashMap<String, GraphRiverNodeVm>, ReadError> {
        // What holds each node reached, read once however many lie below it. A
        // module is where the way up ends.
        let mut above: HashMap<String, Vec<Item>> = HashMap::new();
        let mut frontier = nodes.to_vec();
        for _ in 0..MAX_DEPTH {
            if frontier.is_empty() {
                break;
            }
            let mut next = BTreeSet::new();
            for id in &frontier {
                above.entry(id.clone()).or_default();
            }
            for (child, holder) in self.parents(&frontier)? {
                if holder.node.module.is_none() {
                    next.insert(holder.node.id.clone());
                }
                above.entry(child).or_default().push(holder);
            }
            next.retain(|id| !above.contains_key(id));
            frontier = next.into_iter().collect();
        }
        let nearest = |node: &String| {
            let mut seen: HashSet<&str> = HashSet::from([node.as_str()]);
            let mut level = vec![node.as_str()];
            while !level.is_empty() {
                let mut holders: Vec<&Item> = level
                    .iter()
                    .filter_map(|id| above.get(*id))
                    .flatten()
                    .collect();
                holders.sort_by(|a, b| (&a.node.title, a.id()).cmp(&(&b.node.title, b.id())));
                if let Some(module) = holders.iter().find(|one| one.node.module.is_some()) {
                    return Some(module.node.clone());
                }
                level = holders.iter().map(|holder| holder.id()).collect();
                level.retain(|id| seen.insert(id));
            }
            None
        };
        Ok(nodes
            .iter()
            .filter_map(|node| Some((node.clone(), nearest(node)?)))
            .collect())
    }

    /// From `root` to `focus` by `contains` edges, the shortest way; a focus
    /// not under the root has the chain of its first collections.
    pub(crate) fn path(&self, root: Option<&Item>, focus: &Item) -> Result<Vec<Item>, ReadError> {
        Ok(self.path_until(root, focus, None)?.unwrap_or_default())
    }

    /// [`Reader::path`], stopping early and returning `Ok(None)` when `until`
    /// has passed before a parent traversal step.
    pub(crate) fn path_until(
        &self,
        root: Option<&Item>,
        focus: &Item,
        until: Option<&Until>,
    ) -> Result<Option<Vec<Item>>, ReadError> {
        if until.is_some_and(Until::over) {
            return Ok(None);
        }
        if let Some(root) = root {
            if root.id() == focus.id() {
                return Ok(Some(vec![focus.clone()]));
            }
            // Each collection reached, with the member it was reached from.
            let mut toward: HashMap<String, (Item, String)> = HashMap::new();
            let mut seen: HashSet<String> = HashSet::from([focus.node.id.clone()]);
            let mut frontier = vec![focus.node.id.clone()];
            for _ in 0..MAX_DEPTH {
                if frontier.is_empty() {
                    break;
                }
                if until.is_some_and(Until::over) {
                    return Ok(None);
                }
                let mut next = Vec::new();
                for (child, parent) in self.parents(&frontier)? {
                    let id = parent.node.id.clone();
                    if !seen.insert(id.clone()) {
                        continue;
                    }
                    toward.insert(id.clone(), (parent, child));
                    if id == root.node.id {
                        let mut out = Vec::new();
                        let mut at = id;
                        while let Some((item, child)) = toward.get(&at) {
                            out.push(item.clone());
                            if child == &focus.node.id {
                                break;
                            }
                            at = child.clone();
                        }
                        out.push(focus.clone());
                        return Ok(Some(out));
                    }
                    next.push(id);
                }
                next.truncate(MAX_MEMBERS);
                frontier = next;
            }
        }
        let mut chain = vec![focus.clone()];
        let mut seen: HashSet<String> = HashSet::from([focus.node.id.clone()]);
        let mut at = focus.node.id.clone();
        for _ in 0..MAX_DEPTH {
            if until.is_some_and(Until::over) {
                return Ok(None);
            }
            let Some((_, parent)) = self.parents(std::slice::from_ref(&at))?.into_iter().next()
            else {
                break;
            };
            if !seen.insert(parent.node.id.clone()) {
                break;
            }
            at = parent.node.id.clone();
            chain.push(parent);
        }
        chain.reverse();
        Ok(Some(chain))
    }

    /// [`Reader::path_until`] batched across multiple `targets`, sharing
    /// ancestor queries level-by-level while preserving the exact shortest-path
    /// and fallback-chain semantics of [`Reader::path_until`].
    pub(crate) fn paths_until(
        &self,
        root: Option<&Item>,
        targets: &[&Item],
        until: Option<&Until>,
    ) -> Result<Option<HashMap<String, Vec<Item>>>, ReadError> {
        if until.is_some_and(Until::over) {
            return Ok(None);
        }
        let mut out: HashMap<String, Vec<Item>> = HashMap::with_capacity(targets.len());
        let mut unique: Vec<&Item> = Vec::new();
        let mut seen_targets: HashSet<&str> = HashSet::new();
        let root_id = root.map(Item::id);
        for target in targets {
            if !seen_targets.insert(target.id()) {
                continue;
            }
            if root_id == Some(target.id()) {
                out.insert(target.node.id.clone(), vec![(*target).clone()]);
            } else {
                unique.push(*target);
            }
        }
        if unique.is_empty() {
            return Ok(Some(out));
        }
        if unique.len() == 1 {
            let Some(path) = self.path_until(root, unique[0], until)? else {
                return Ok(None);
            };
            out.insert(unique[0].node.id.clone(), path);
            return Ok(Some(out));
        }
        // Pre-fetch ancestor parents level-by-level across all targets at once.
        let mut above: HashMap<String, Vec<Item>> = HashMap::new();
        let mut frontier: Vec<String> = unique.iter().map(|t| t.node.id.clone()).collect();
        for _ in 0..MAX_DEPTH {
            if frontier.is_empty() {
                break;
            }
            if until.is_some_and(Until::over) {
                return Ok(None);
            }
            for id in &frontier {
                above.entry(id.clone()).or_default();
            }
            let mut next = Vec::new();
            let mut queued: HashSet<String> = HashSet::new();
            for (child, parent) in self.parents(&frontier)? {
                let pid = parent.node.id.clone();
                if root_id != Some(pid.as_str())
                    && !above.contains_key(&pid)
                    && queued.insert(pid.clone())
                {
                    next.push(pid);
                }
                above.entry(child).or_default().push(parent);
            }
            next.truncate(MAX_MEMBERS);
            frontier = next;
        }
        for target in unique {
            if until.is_some_and(Until::over) {
                return Ok(None);
            }
            let Some(path) = self.path_until_cached(root, target, &mut above, until)? else {
                return Ok(None);
            };
            out.insert(target.node.id.clone(), path);
        }
        Ok(Some(out))
    }

    fn path_until_cached(
        &self,
        root: Option<&Item>,
        focus: &Item,
        above: &mut HashMap<String, Vec<Item>>,
        until: Option<&Until>,
    ) -> Result<Option<Vec<Item>>, ReadError> {
        if until.is_some_and(Until::over) {
            return Ok(None);
        }
        if let Some(root) = root {
            if root.id() == focus.id() {
                return Ok(Some(vec![focus.clone()]));
            }
            let mut toward: HashMap<String, (Item, String)> = HashMap::new();
            let mut seen: HashSet<String> = HashSet::from([focus.node.id.clone()]);
            let mut frontier = vec![focus.node.id.clone()];
            for _ in 0..MAX_DEPTH {
                if frontier.is_empty() {
                    break;
                }
                if until.is_some_and(Until::over) {
                    return Ok(None);
                }
                let missing: Vec<String> = frontier
                    .iter()
                    .filter(|id| !above.contains_key(id.as_str()))
                    .cloned()
                    .collect();
                if !missing.is_empty() {
                    for id in &missing {
                        above.entry(id.clone()).or_default();
                    }
                    for (child, parent) in self.parents(&missing)? {
                        above.entry(child).or_default().push(parent);
                    }
                }
                let mut next = Vec::new();
                // Order matches `parents`: sorted by `(child_id, title, id)` across
                // the frontier, so sort `frontier` by id before scanning `above`.
                let mut ordered = frontier;
                ordered.sort();
                ordered.dedup();
                for child in ordered {
                    let Some(parents) = above.get(&child) else {
                        continue;
                    };
                    for parent in parents {
                        let id = parent.node.id.clone();
                        if !seen.insert(id.clone()) {
                            continue;
                        }
                        toward.insert(id.clone(), (parent.clone(), child.clone()));
                        if id == root.node.id {
                            let mut out = Vec::new();
                            let mut at = id;
                            while let Some((item, child)) = toward.get(&at) {
                                out.push(item.clone());
                                if child == &focus.node.id {
                                    break;
                                }
                                at = child.clone();
                            }
                            out.push(focus.clone());
                            return Ok(Some(out));
                        }
                        next.push(id);
                    }
                }
                next.truncate(MAX_MEMBERS);
                frontier = next;
            }
        }
        let mut chain = vec![focus.clone()];
        let mut seen: HashSet<String> = HashSet::from([focus.node.id.clone()]);
        let mut at = focus.node.id.clone();
        for _ in 0..MAX_DEPTH {
            if until.is_some_and(Until::over) {
                return Ok(None);
            }
            if !above.contains_key(&at) {
                above.entry(at.clone()).or_default();
                for (child, parent) in self.parents(std::slice::from_ref(&at))? {
                    above.entry(child).or_default().push(parent);
                }
            }
            let Some(parent) = above.get(&at).and_then(|list| list.first()).cloned() else {
                break;
            };
            if !seen.insert(parent.node.id.clone()) {
                break;
            }
            at = parent.node.id.clone();
            chain.push(parent);
        }
        chain.reverse();
        Ok(Some(chain))
    }

    /// Hydrate [`Item`]s for `picked_ids` in one batched query (or chunked
    /// when over [`CHUNK`]), returning a map keyed by node id.
    pub(crate) fn hydrate_ids(
        &self,
        picked_ids: &[String],
    ) -> Result<HashMap<String, Item>, ReadError> {
        if picked_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let node = self.node_sql()?;
        let mut by_id: HashMap<String, Item> = HashMap::with_capacity(picked_ids.len());
        for chunk in picked_ids.chunks(CHUNK) {
            let hydrate = format!(
                "SELECT {node} FROM kg_nodes n WHERE n.graph = ? AND {ACTIVE} AND n.id IN ({})",
                placeholders(chunk.len())
            );
            let mut hparams = vec![json!(self.domain)];
            hparams.extend(ids(chunk));
            for item in self.items(&self.query(&hydrate, &hparams)?) {
                by_id.insert(item.node.id.clone(), item);
            }
        }
        Ok(by_id)
    }

    /// Resolve folded variant ids per owner in `owners` using the domain's
    /// cached `keeper:variant_of` pairs, avoiding the 3-level correlated
    /// `is_a_row` subquery per member. Returns `Ok(None)` when the domain has
    /// more than the cached variant cap and callers should fall back to SQL.
    pub(crate) fn folded_in_owners(
        &self,
        owners: &[&Item],
    ) -> Result<Option<HashMap<String, HashSet<String>>>, ReadError> {
        let Some(cache) = self.graph.variants()? else {
            return Ok(None);
        };
        if cache.foldable.is_empty() || owners.is_empty() {
            return Ok(Some(HashMap::new()));
        }
        let mut by_main: HashMap<&str, Vec<&str>> = HashMap::new();
        for (variant, main) in &cache.foldable {
            by_main
                .entry(main.as_str())
                .or_default()
                .push(variant.as_str());
        }
        let mains: Vec<String> = by_main.keys().map(|id| (*id).to_owned()).collect();
        let owner_ids: Vec<String> = owners.iter().map(|o| o.node.id.clone()).collect();
        let mut out: HashMap<String, HashSet<String>> = HashMap::new();
        // Drive from the few distinct variant main ids via `_keeper_kg_edges_to_cover`.
        for main_chunk in mains.chunks(CHUNK) {
            for owner_chunk in owner_ids.chunks(CHUNK) {
                let sql = format!(
                    "SELECT e.from_id AS owner, e.to_id AS main FROM kg_edges e \
                     WHERE e.graph = ? AND e.type = 'contains' AND e.lifecycle = 'active' \
                       AND e.to_id IN ({}) AND +e.from_id IN ({})",
                    placeholders(main_chunk.len()),
                    placeholders(owner_chunk.len()),
                );
                let mut params = vec![json!(self.domain)];
                params.extend(ids(main_chunk));
                params.extend(ids(owner_chunk));
                for row in self.query(&sql, &params)? {
                    let (Some(owner), Some(main)) = (text(&row, "owner"), text(&row, "main"))
                    else {
                        continue;
                    };
                    if let Some(variants) = by_main.get(main.as_str()) {
                        let set = out.entry(owner).or_default();
                        for variant in variants {
                            set.insert((*variant).to_owned());
                        }
                    }
                }
            }
        }
        for owner in owners {
            let Some(tag) = owner.node.tag.as_deref() else {
                continue;
            };
            let escaped = ui::like(tag);
            for main_chunk in mains.chunks(CHUNK) {
                let sql = format!(
                    "SELECT DISTINCT nt.node_id AS main \
                     FROM kg_node_tags nt \
                     CROSS JOIN kg_tags t ON t.graph = nt.graph AND t.id = nt.tag_id \
                     WHERE nt.graph = ? AND nt.node_id IN ({}) AND {}",
                    placeholders(main_chunk.len()),
                    lies_under("?", "?"),
                );
                let mut params = vec![json!(self.domain)];
                params.extend(ids(main_chunk));
                params.push(json!(tag));
                params.push(json!(escaped));
                for row in self.query(&sql, &params)? {
                    let Some(main) = text(&row, "main") else {
                        continue;
                    };
                    if let Some(variants) = by_main.get(main.as_str()) {
                        let set = out.entry(owner.node.id.clone()).or_default();
                        for variant in variants {
                            set.insert((*variant).to_owned());
                        }
                    }
                }
            }
        }
        Ok(Some(out))
    }

    /// SQL filter excluding folded variants of `owner`'s list (matching
    /// [`a_row_of`]), using [`Self::folded_in_owners`] when within the variant
    /// cache cap and falling back to [`a_row_of`] otherwise.
    pub(crate) fn folded_filter_for_owner(
        &self,
        owner: &Item,
    ) -> Result<(String, Vec<Value>), ReadError> {
        let Some(mut folded_map) = self.folded_in_owners(&[owner])? else {
            return Ok(a_row_of(owner, self.domain));
        };
        let Some(folded) = folded_map.remove(owner.id()) else {
            return Ok((String::new(), Vec::new()));
        };
        if folded.is_empty() {
            return Ok((String::new(), Vec::new()));
        }
        let mut sorted: Vec<String> = folded.into_iter().collect();
        sorted.sort();
        if sorted.len() <= CHUNK {
            let sql = format!(" AND n.id NOT IN ({})", placeholders(sorted.len()));
            let params: Vec<Value> = ids(&sorted).collect();
            Ok((sql, params))
        } else {
            Ok((
                " AND n.id NOT IN (SELECT value FROM json_each(?))".to_owned(),
                vec![json!(json!(sorted).to_string())],
            ))
        }
    }

    /// Phase 1 of [`Self::members`]: select only the ordered winning node ids
    /// for one owner stone without running full [`NODE`] hydration yet.
    fn member_ids(
        &self,
        owner: &Item,
        which: Which,
        sort: &Sort,
        threshold: i64,
        count: usize,
        offset: usize,
    ) -> Result<Vec<String>, ReadError> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let band = band_sql();
        let (held, bound) = self.held(owner);
        let (row, of_rows) = self.folded_filter_for_owner(owner)?;
        let (sql, mut params) = match sort {
            Sort::Updated => {
                let schema = self.graph.updated_schema()?;
                let sql = match (schema.nodes, schema.files) {
                    (true, true) => format!(
                        "SELECT b.id AS id FROM ( \
                           SELECT DISTINCT n.id AS id, n.graph AS graph, n.title AS title, \
                             {NUMBER} AS number, {ULID_TS_NODE} AS node_ts, {ENTRY_ID} AS entry_id \
                           FROM {held} e \
                             CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                           WHERE {ACTIVE}{row}{} AND {band} <= ? \
                         ) b \
                         ORDER BY b.number IS NULL, b.number, \
                           NULLIF(MAX(COALESCE(b.node_ts, ''), COALESCE( \
                             (SELECT {ULID_TS_FILE} FROM files_entries f \
                              WHERE f.domain = b.graph AND f.id = b.entry_id), \
                             '' \
                           )), '') DESC NULLS LAST, \
                           b.title, b.id \
                         LIMIT ? OFFSET ?",
                        which.filter()
                    ),
                    (true, false) => format!(
                        "SELECT b.id AS id FROM ( \
                           SELECT DISTINCT n.id AS id, n.title AS title, \
                             {NUMBER} AS number, {ULID_TS_NODE} AS node_ts \
                           FROM {held} e \
                             CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                           WHERE {ACTIVE}{row}{} AND {band} <= ? \
                         ) b \
                         ORDER BY b.number IS NULL, b.number, b.node_ts DESC NULLS LAST, b.title, b.id \
                         LIMIT ? OFFSET ?",
                        which.filter()
                    ),
                    (false, true) => format!(
                        "SELECT b.id AS id FROM ( \
                           SELECT DISTINCT n.id AS id, n.graph AS graph, n.title AS title, \
                             {NUMBER} AS number, {ENTRY_ID} AS entry_id \
                           FROM {held} e \
                             CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                           WHERE {ACTIVE}{row}{} AND {band} <= ? \
                         ) b \
                         ORDER BY b.number IS NULL, b.number, \
                           (SELECT {ULID_TS_FILE} FROM files_entries f \
                            WHERE f.domain = b.graph AND f.id = b.entry_id) DESC NULLS LAST, \
                           b.title, b.id \
                         LIMIT ? OFFSET ?",
                        which.filter()
                    ),
                    (false, false) => format!(
                        "SELECT b.id AS id FROM ( \
                           SELECT DISTINCT n.id AS id, n.title AS title, {NUMBER} AS number \
                           FROM {held} e \
                             CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                           WHERE {ACTIVE}{row}{} AND {band} <= ? \
                         ) b \
                         ORDER BY b.number IS NULL, b.number, b.title, b.id \
                         LIMIT ? OFFSET ?",
                        which.filter()
                    ),
                };
                (sql, Vec::new())
            }
            Sort::Title => (
                format!(
                    "SELECT b.id AS id FROM ( \
                       SELECT DISTINCT n.id AS id, {NUMBER} AS number, n.title AS title \
                       FROM {held} e \
                         CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                       WHERE {ACTIVE}{row}{} AND {band} <= ? \
                     ) b \
                     ORDER BY b.number IS NULL, b.number, b.title IS NULL, b.title ASC, b.id \
                     LIMIT ? OFFSET ?",
                    which.filter()
                ),
                Vec::new(),
            ),
            Sort::Order => {
                let (key, direction, path) = sort.sql().unwrap_or(("n.title", "ASC", None));
                (
                    format!(
                        "SELECT n.id AS id, {NUMBER} AS number, MIN({key}) AS sort_key \
                         FROM {held} e \
                           CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                         WHERE {ACTIVE}{row}{} AND {band} <= ? \
                         GROUP BY n.id \
                         ORDER BY {BY_NUMBER}, sort_key IS NULL, sort_key {direction}, n.title, n.id \
                         LIMIT ? OFFSET ?",
                        which.filter()
                    ),
                    path.map(Value::String).into_iter().collect(),
                )
            }
            Sort::Date | Sort::Property(_) => {
                let (key, direction, path) = sort.sql().unwrap_or(("n.title", "ASC", None));
                (
                    format!(
                        "SELECT b.id AS id FROM ( \
                           SELECT DISTINCT n.id AS id, {NUMBER} AS number, {key} AS sort_key, \
                             n.title AS title \
                           FROM {held} e \
                             CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                           WHERE {ACTIVE}{row}{} AND {band} <= ? \
                         ) b \
                         ORDER BY b.number IS NULL, b.number, b.sort_key IS NULL, \
                           b.sort_key {direction}, b.title, b.id \
                         LIMIT ? OFFSET ?",
                        which.filter()
                    ),
                    path.map(Value::String).into_iter().collect(),
                )
            }
        };
        params.extend(bound);
        params.extend(of_rows);
        params.extend([json!(threshold), limit(count), limit(offset)]);
        Ok(self
            .query(&sql, &params)?
            .iter()
            .filter_map(|row| text(row, "id"))
            .collect())
    }

    fn members(
        &self,
        owner: &Item,
        which: Which,
        sort: &Sort,
        threshold: i64,
        count: usize,
        offset: usize,
    ) -> Result<Vec<Item>, ReadError> {
        let picked_ids = self.member_ids(owner, which, sort, threshold, count, offset)?;
        if picked_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut by_id = self.hydrate_ids(&picked_ids)?;
        Ok(picked_ids
            .into_iter()
            .filter_map(|id| by_id.remove(&id))
            .collect())
    }

    /// `item`'s view in `layout`, `over` it what a frame asks for.
    fn view(
        &self,
        item: &Item,
        layout: GraphRiverLayout,
        over: Overrides<'_>,
    ) -> (GraphStoneViewVm, Sort) {
        view_of(item.view.as_ref(), layout, over)
    }

    /// The sort `item`'s stone lists its members by: the one saved on it,
    /// else [`Sort::Updated`] (D-126).
    pub(crate) fn sort_of(&self, item: &Item) -> Sort {
        self.view(item, GraphRiverLayout::Journey, Overrides::default())
            .1
    }

    /// A page of `owner`'s active members of every kind and priority, in the
    /// order its stone lists them, and how many there are.
    pub(crate) fn listed(
        &self,
        owner: &str,
        count: usize,
        offset: usize,
    ) -> Result<(Vec<Item>, u32), ReadError> {
        let Some(owner) = self.node(owner)? else {
            return Ok((Vec::new(), 0));
        };
        let page = self.members(
            &owner,
            Which::Any,
            &self.sort_of(&owner),
            ALL,
            count,
            offset,
        )?;
        let counts = self.counts(&[&owner], ALL)?;
        let all = counts.get(owner.id()).copied().unwrap_or_default();
        Ok((page, all.collections.saturating_add(all.entries)))
    }

    /// Whether `member`, an active node, is a member of `owner` with a row of its
    /// own there ([`is_a_row`]).
    fn lists(&self, owner: &Item, member: &str) -> Result<bool, ReadError> {
        let member = member.to_owned();
        Ok(self.of(owner, std::slice::from_ref(&member))?.len() == 1
            && !self.folded(owner, &member)?)
    }

    /// Whether `member`, of `owner`, is a variant that stands under its main file
    /// in that list.
    fn folded(&self, owner: &Item, member: &str) -> Result<bool, ReadError> {
        if let Some(folded_map) = self.folded_in_owners(&[owner])? {
            return Ok(folded_map
                .get(owner.id())
                .is_some_and(|set| set.contains(member)));
        }
        let (row, of_rows) = a_row_of(owner, self.domain);
        let sql = format!("SELECT 1 AS one FROM kg_nodes n WHERE n.graph = ? AND n.id = ?{row}");
        let mut params = vec![json!(self.domain), json!(member)];
        params.extend(of_rows);
        Ok(self.query(&sql, &params)?.is_empty())
    }

    /// How many files on the map are a variant of each of `mains`, where any is.
    pub(crate) fn variants_of(&self, mains: &[String]) -> Result<HashMap<String, u32>, ReadError> {
        if mains.is_empty() {
            return Ok(HashMap::new());
        }
        if let Some(cache) = self.graph.variants()? {
            if cache.all.is_empty() {
                return Ok(HashMap::new());
            }
            let wanted: HashSet<&str> = mains.iter().map(String::as_str).collect();
            let mut out: HashMap<String, u32> = HashMap::new();
            for (_, main) in &cache.all {
                if wanted.contains(main.as_str()) {
                    *out.entry(main.clone()).or_default() += 1;
                }
            }
            return Ok(out);
        }
        self.varied("to_id", "from_id", mains)
    }

    /// How many files on the map each of `nodes` is a variant of, where of any.
    fn mains_of(&self, nodes: &[String]) -> Result<HashMap<String, u32>, ReadError> {
        if nodes.is_empty() {
            return Ok(HashMap::new());
        }
        if let Some(cache) = self.graph.variants()? {
            if cache.all.is_empty() {
                return Ok(HashMap::new());
            }
            let wanted: HashSet<&str> = nodes.iter().map(String::as_str).collect();
            let mut out: HashMap<String, u32> = HashMap::new();
            for (variant, _) in &cache.all {
                if wanted.contains(variant.as_str()) {
                    *out.entry(variant.clone()).or_default() += 1;
                }
            }
            return Ok(out);
        }
        self.varied("from_id", "to_id", nodes)
    }

    fn varied(
        &self,
        near: &str,
        far: &str,
        nodes: &[String],
    ) -> Result<HashMap<String, u32>, ReadError> {
        if nodes.is_empty() {
            return Ok(HashMap::new());
        }
        let sql = format!(
            "SELECT e.{near} AS near, COUNT(DISTINCT n.id) AS n FROM json_each(?) a \
             CROSS JOIN kg_edges e ON e.{near} = a.value AND e.type = '{VARIANT_OF}' \
             CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.{far} \
             WHERE e.graph = ? AND e.lifecycle = 'active' AND {ACTIVE} \
             AND n.id <> e.{near} GROUP BY e.{near}"
        );
        let params = [json!(json!(nodes).to_string()), json!(self.domain)];
        Ok(self
            .query(&sql, &params)?
            .iter()
            .filter_map(|row| Some((text(row, "near")?, count(row, "n"))))
            .collect())
    }

    /// What `id`'s edges say of what it stands for, as [`NODE`] has it.
    fn place(&self, id: &str) -> Result<Option<String>, ReadError> {
        let sql = concat!(
            "SELECT ",
            place_sql!(),
            " AS place FROM (SELECT ?1 AS graph, ?2 AS id) n"
        );
        let rows = self.query(sql, &[json!(self.domain), json!(id)])?;
        Ok(rows.first().and_then(|row| text(row, "place")))
    }

    /// Fetch `variants`, `variant_of`, and `configures` for `id` using one
    /// lightweight edge lookup and hydrating full [`NODE`] columns only for
    /// matched target ids (avoiding 3 heavy `{node}` prepares when none exist).
    fn tied_inspector(&self, id: &str) -> Result<TiedInspector, ReadError> {
        let sql = format!(
            "SELECT e.type AS rel, \
               CASE WHEN e.from_id = ?2 THEN 1 ELSE 0 END AS up, \
               CASE WHEN e.from_id = ?2 THEN e.to_id ELSE e.from_id END AS other \
             FROM kg_edges e \
             WHERE e.graph = ?1 AND e.lifecycle = 'active' AND e.from_id <> e.to_id AND ( \
               (e.to_id = ?2 AND e.type = '{VARIANT_OF}') OR \
               (e.from_id = ?2 AND e.type IN ('{VARIANT_OF}', '{CONFIGURES}')) \
             )"
        );
        let rows = self.query(&sql, &[json!(self.domain), json!(id)])?;
        if rows.is_empty() {
            return Ok(TiedInspector::default());
        }
        let mut variant_ids: HashSet<String> = HashSet::new();
        let mut variant_of_ids: HashSet<String> = HashSet::new();
        let mut configures_ids: HashSet<String> = HashSet::new();
        let mut all_ids: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for row in &rows {
            let (Some(rel), Some(other)) = (text(row, "rel"), text(row, "other")) else {
                continue;
            };
            let up = row.get("up").and_then(Value::as_i64) == Some(1);
            if seen.insert(other.clone()) {
                all_ids.push(other.clone());
            }
            if rel == VARIANT_OF && !up {
                variant_ids.insert(other);
            } else if rel == VARIANT_OF && up {
                variant_of_ids.insert(other);
            } else if rel == CONFIGURES && up {
                configures_ids.insert(other);
            }
        }
        let node = self.node_sql()?;
        let mut by_id: HashMap<String, Item> = HashMap::new();
        for chunk in all_ids.chunks(CHUNK) {
            let hsql = format!(
                "SELECT {node} FROM kg_nodes n WHERE n.graph = ? AND {ACTIVE} AND n.id IN ({})",
                placeholders(chunk.len())
            );
            let mut hparams = vec![json!(self.domain)];
            hparams.extend(ids(chunk));
            for item in self.items(&self.query(&hsql, &hparams)?) {
                by_id.insert(item.node.id.clone(), item);
            }
        }
        let take_sorted = |set: HashSet<String>, max: usize| -> Vec<Item> {
            let mut items: Vec<Item> = set
                .into_iter()
                .filter_map(|nid| by_id.get(&nid).cloned())
                .collect();
            items.sort_by(|a, b| (&a.node.title, a.id()).cmp(&(&b.node.title, b.id())));
            items.truncate(max);
            items
        };
        Ok(TiedInspector {
            variants: take_sorted(variant_ids, MAX_LINKS),
            variant_of: take_sorted(variant_of_ids, 1).pop(),
            configures: take_sorted(configures_ids, MAX_LINKS),
        })
    }

    /// Those of `nodes`, active ones, that are members of `owner`.
    fn of(&self, owner: &Item, nodes: &[String]) -> Result<HashSet<String>, ReadError> {
        let (held, mut params) = self.held(owner);
        let sql = format!(
            "SELECT DISTINCT e.to_id AS id FROM {held} e \
             WHERE e.to_id IN (SELECT value FROM json_each(?))"
        );
        params.push(json!(json!(nodes).to_string()));
        let rows = self.query(&sql, &params)?;
        Ok(rows.iter().filter_map(|row| text(row, "id")).collect())
    }

    /// Each of `owners`' members by kind, each node once, and how many are
    /// below `threshold`.
    fn counts(
        &self,
        owners: &[&Item],
        threshold: i64,
    ) -> Result<HashMap<String, Counts>, ReadError> {
        let mut out = HashMap::new();
        if owners.is_empty() {
            return Ok(out);
        }
        let folded_map = self.folded_in_owners(owners)?;
        let (topics, plain): (Vec<&Item>, Vec<&Item>) =
            owners.iter().partition(|owner| owner.node.tag.is_some());
        let plain: Vec<String> = plain.iter().map(|owner| owner.node.id.clone()).collect();
        let (left_out, outside) = ui::left_out("e.to_id", self.graph.texts_from_outside());
        let band = band_sql();
        for chunk in plain.chunks(CHUNK) {
            let (row_filter, row_params) = match &folded_map {
                Some(map) => {
                    let mut pairs: Vec<(&str, &str)> = Vec::new();
                    for owner_id in chunk {
                        if let Some(variants) = map.get(owner_id) {
                            for variant in variants {
                                pairs.push((owner_id.as_str(), variant.as_str()));
                            }
                        }
                    }
                    pairs.sort_unstable();
                    if pairs.is_empty() {
                        (String::new(), Vec::new())
                    } else if pairs.len() <= 64 {
                        let conds = vec!["(e.from_id = ? AND n.id = ?)"; pairs.len()].join(" OR ");
                        let mut params = Vec::with_capacity(pairs.len() * 2);
                        for (o, v) in pairs {
                            params.push(json!(o));
                            params.push(json!(v));
                        }
                        (format!(" AND NOT ({conds})"), params)
                    } else {
                        is_a_row(self.domain, "e.from_id", None)
                    }
                }
                None => is_a_row(self.domain, "e.from_id", None),
            };
            // Deduplicate `(owner, id)` once in the inner `SELECT DISTINCT` (which
            // reads `id`, `kind`, and `number` directly from `_keeper_kg_nodes_active_id`
            // with zero `kg_nodes` table lookups), then sum counts in one pass
            // instead of four `COUNT(DISTINCT ...)` temp B-trees.
            let sql = format!(
                "SELECT owner, \
                   SUM(CASE WHEN kind = 'Collection' THEN 1 ELSE 0 END) AS collections, \
                   SUM(CASE WHEN kind <> 'Collection' THEN 1 ELSE 0 END) AS entries, \
                   SUM(CASE WHEN kind = 'Collection' AND band > ? THEN 1 ELSE 0 END) AS collections_below, \
                   SUM(CASE WHEN kind <> 'Collection' AND band > ? THEN 1 ELSE 0 END) AS entries_below \
                 FROM ( \
                   SELECT DISTINCT e.from_id AS owner, n.id AS id, n.kind AS kind, {band} AS band \
                   FROM kg_edges e CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                   WHERE e.graph = ? AND e.type = 'contains' AND e.lifecycle = 'active' \
                   AND {ACTIVE}{row_filter} AND e.from_id IN ({}){left_out} \
                 ) GROUP BY owner",
                placeholders(chunk.len())
            );
            let mut params = vec![json!(threshold), json!(threshold), json!(self.domain)];
            params.extend(row_params);
            params.extend(ids(chunk));
            params.extend(outside.clone());
            for row in self.query(&sql, &params)? {
                if let Some(owner) = text(&row, "owner") {
                    out.insert(owner, Counts::of(&row));
                }
            }
        }
        for topic in topics {
            let (held, bound) = self.held(topic);
            let (row_filter, of_rows) = match &folded_map {
                Some(map) => match map.get(topic.id()) {
                    Some(folded) if !folded.is_empty() => {
                        let mut sorted: Vec<String> = folded.iter().cloned().collect();
                        sorted.sort();
                        if sorted.len() <= CHUNK {
                            (
                                format!(" AND n.id NOT IN ({})", placeholders(sorted.len())),
                                ids(&sorted).collect(),
                            )
                        } else {
                            (
                                " AND n.id NOT IN (SELECT value FROM json_each(?))".to_owned(),
                                vec![json!(json!(sorted).to_string())],
                            )
                        }
                    }
                    _ => (String::new(), Vec::new()),
                },
                None => a_row_of(topic, self.domain),
            };
            let sql = format!(
                "SELECT \
                   COALESCE(SUM(CASE WHEN kind = 'Collection' THEN 1 ELSE 0 END), 0) AS collections, \
                   COALESCE(SUM(CASE WHEN kind <> 'Collection' THEN 1 ELSE 0 END), 0) AS entries, \
                   COALESCE(SUM(CASE WHEN kind = 'Collection' AND band > ? THEN 1 ELSE 0 END), 0) AS collections_below, \
                   COALESCE(SUM(CASE WHEN kind <> 'Collection' AND band > ? THEN 1 ELSE 0 END), 0) AS entries_below \
                 FROM ( \
                   SELECT DISTINCT n.id AS id, n.kind AS kind, {band} AS band \
                   FROM {held} e \
                   CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                   WHERE {ACTIVE}{row_filter} \
                 )"
            );
            let mut params = vec![json!(threshold), json!(threshold)];
            params.extend(bound);
            params.extend(of_rows);
            if let Some(row) = self.query(&sql, &params)?.first() {
                out.insert(topic.node.id.clone(), Counts::of(row));
            }
        }
        Ok(out)
    }

    /// The active edges ending on `id` from active nodes — of `relation`, or
    /// of every type but `contains` — at most `most`, with their sources.
    fn incoming(
        &self,
        id: &str,
        relation: Option<&str>,
        most: usize,
    ) -> Result<Vec<(String, String, Item)>, ReadError> {
        let only = if relation.is_some() {
            "e.type = ?4"
        } else {
            "e.type <> 'contains'"
        };
        let node = self.node_sql()?;
        let sql = format!(
            "SELECT e.id AS edge_id, e.type AS relation, {node} FROM kg_edges e JOIN kg_nodes n \
               ON n.graph = e.graph AND n.id = e.from_id \
             WHERE e.graph = ?1 AND e.to_id = ?2 AND {only} AND e.lifecycle = 'active' \
             AND {ACTIVE} ORDER BY e.type, {BY_NUMBER}, n.title, n.id LIMIT ?3"
        );
        let mut params = vec![json!(self.domain), json!(id), limit(most)];
        params.extend(relation.map(|r| json!(r)));
        Ok(self
            .query(&sql, &params)?
            .iter()
            .filter_map(|row| {
                Some((
                    text(row, "edge_id")?,
                    text(row, "relation")?,
                    Item::of(row, self.domain)?,
                ))
            })
            .collect())
    }

    /// How many active edges of every type but `contains` end on `id`
    /// from active nodes.
    fn incoming_total(&self, id: &str) -> Result<u32, ReadError> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM kg_edges e JOIN kg_nodes n \
               ON n.graph = e.graph AND n.id = e.from_id \
             WHERE e.graph = ?1 AND e.to_id = ?2 AND e.type <> 'contains' \
             AND e.lifecycle = 'active' AND {ACTIVE}"
        );
        Ok(self
            .query(&sql, &[json!(self.domain), json!(id)])?
            .first()
            .map_or(0, |row| count(row, "n")))
    }

    /// How many active `okf:links_to` edges from active nodes end on each
    /// of `targets`.
    pub(crate) fn links_in(&self, targets: &[String]) -> Result<HashMap<String, u32>, ReadError> {
        let mut out = HashMap::new();
        for chunk in targets.chunks(CHUNK) {
            let sql = format!(
                "SELECT e.to_id AS to_id, COUNT(*) AS n FROM kg_edges e JOIN kg_nodes n \
                   ON n.graph = e.graph AND n.id = e.from_id \
                 WHERE e.graph = ? AND e.type = ? AND e.lifecycle = 'active' AND {ACTIVE} \
                 AND e.to_id IN ({}) GROUP BY e.to_id",
                placeholders(chunk.len())
            );
            let mut params = vec![json!(self.domain), json!(LINKS_TO)];
            params.extend(ids(chunk));
            for row in self.query(&sql, &params)? {
                if let Some(id) = text(&row, "to_id") {
                    out.insert(id, count(&row, "n"));
                }
            }
        }
        Ok(out)
    }

    /// The active edges of `relation` between `from` and `to` ids, at most
    /// `most`, and whether there are more.
    fn between(
        &self,
        relation: &str,
        from: &[String],
        to: &[String],
        most: usize,
    ) -> Result<(Vec<Ends>, bool), ReadError> {
        if from.is_empty() || to.is_empty() {
            return Ok((Vec::new(), false));
        }
        let sql = format!(
            "SELECT id, from_id, to_id FROM kg_edges WHERE graph = ? AND type = ? \
             AND lifecycle = 'active' AND from_id IN ({}) AND to_id IN ({}) ORDER BY id LIMIT ?",
            placeholders(from.len()),
            placeholders(to.len())
        );
        let mut params = vec![json!(self.domain), json!(relation)];
        params.extend(ids(from));
        params.extend(ids(to));
        params.push(limit(most + 1));
        let mut edges: Vec<Ends> = self
            .query(&sql, &params)?
            .iter()
            .filter_map(|row| Some((text(row, "id")?, text(row, "from_id")?, text(row, "to_id")?)))
            .collect();
        let more = edges.len() > most;
        edges.truncate(most);
        Ok((edges, more))
    }

    /// How many active edges of `relation` run between `ids` (both ends
    /// among them).
    fn between_total(&self, relation: &str, nodes: &[String]) -> Result<u32, ReadError> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM kg_edges WHERE graph = ? AND type = ? \
             AND lifecycle = 'active' AND from_id IN ({}) AND to_id IN ({})",
            placeholders(nodes.len()),
            placeholders(nodes.len())
        );
        let mut params = vec![json!(self.domain), json!(relation)];
        params.extend(ids(nodes));
        params.extend(ids(nodes));
        Ok(self
            .query(&sql, &params)?
            .first()
            .map_or(0, |row| count(row, "n")))
    }

    /// For each of `shown`, the active `okf:links_to` edges on it whose
    /// other end, an active node, is not among `shown`.
    fn links_out_of(&self, shown: &[String]) -> Result<HashMap<String, u32>, ReadError> {
        if shown.is_empty() {
            return Ok(HashMap::new());
        }
        let list = placeholders(shown.len());
        let sql = format!(
            "SELECT node, COUNT(*) AS n FROM ( \
               SELECT e.from_id AS node FROM kg_edges e CROSS JOIN kg_nodes n \
                 ON n.graph = e.graph AND n.id = e.to_id \
               WHERE e.graph = ? AND e.type = ? AND e.lifecycle = 'active' AND {ACTIVE} \
               AND e.from_id IN ({list}) AND e.to_id NOT IN ({list}) \
               UNION ALL \
               SELECT e.to_id AS node FROM kg_edges e CROSS JOIN kg_nodes n \
                 ON n.graph = e.graph AND n.id = e.from_id \
               WHERE e.graph = ? AND e.type = ? AND e.lifecycle = 'active' AND {ACTIVE} \
               AND e.to_id IN ({list}) AND e.from_id NOT IN ({list}) \
             ) GROUP BY node"
        );
        let mut params = Vec::new();
        for _ in 0..2 {
            params.push(json!(self.domain));
            params.push(json!(LINKS_TO));
            params.extend(ids(shown));
            params.extend(ids(shown));
        }
        let mut out = HashMap::new();
        for row in self.query(&sql, &params)? {
            if let Some(node) = text(&row, "node") {
                out.insert(node, count(&row, "n"));
            }
        }
        Ok(out)
    }

    /// The active `okf:links_to` edges ending on `owner`'s member
    /// collections that are not among `drawn`.
    fn bank_links(&self, owner: &Item, drawn: &[String]) -> Result<u32, ReadError> {
        let (held, bound) = self.held(owner);
        let sql = format!(
            "SELECT COUNT(DISTINCT l.id) AS n FROM {held} c CROSS JOIN kg_nodes n \
               ON n.graph = c.graph AND n.id = c.to_id \
             JOIN kg_edges l ON l.graph = c.graph AND l.to_id = c.to_id AND l.type = ? \
               AND l.lifecycle = 'active' \
             JOIN kg_nodes s ON s.graph = l.graph AND s.id = l.from_id \
               AND s.lifecycle = 'active' AND s.merged_into_id IS NULL \
             WHERE n.kind = 'Collection' AND {ACTIVE} AND c.to_id NOT IN ({})",
            placeholders(drawn.len())
        );
        let mut params = bound;
        params.push(json!(LINKS_TO));
        params.extend(ids(drawn));
        Ok(self
            .query(&sql, &params)?
            .first()
            .map_or(0, |row| count(row, "n")))
    }
}

// ── graph.river ────────────────────────────────────────────────────────

/// A stone being placed: its node, role, bank and rows.
struct Placed {
    item: Item,
    role: GraphRiverRole,
    bank: Option<String>,
    view: GraphStoneViewVm,
    sort: Sort,
    rows: Vec<Item>,
    unfolded: bool,
}

/// A bank being placed.
struct Bank {
    owner: Item,
    stones: Vec<String>,
    first: u32,
}

/// One frame of the river map for `input` over `source`'s replica, with
/// the span `graph.river` (OKR-5: stones, rows, hidden counts and elapsed
/// microseconds).
pub fn frame(source: &Source, input: &River) -> Result<GraphRiverFrameVm, RiverError> {
    let started = Instant::now();
    let span = tracing::info_span!(
        "graph.river",
        domain = %source.database,
        stones = Empty,
        rows = Empty,
        hidden_nodes = Empty,
        hidden_edges = Empty,
        elapsed_us = Empty,
    );
    let _entered = span.enter();
    let graph = Graph::new(source.replica.as_ref(), &source.database);
    let reader = Reader {
        graph: &graph,
        domain: &source.database,
    };
    let revision = source.replica.state().rows.to_string();
    let frame = compute(&reader, input, revision);
    let elapsed = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    span.record("elapsed_us", elapsed);
    if let Ok(frame) = &frame {
        let rows: usize = frame.stones.iter().map(|s| s.rows.len()).sum();
        span.record("stones", frame.stones.len());
        span.record("rows", rows);
        span.record("hidden_nodes", frame.hidden_nodes);
        span.record("hidden_edges", frame.hidden_edges);
    }
    frame
}

/// The root, or why there is none.
pub(crate) fn root_of(reader: &Reader<'_>, root: Option<Item>) -> Result<Item, RiverError> {
    match root {
        Some(root) => Ok(root),
        None if !reader.graph.ready() => Err(RiverError::NotHere),
        None => Err(RiverError::Unknown),
    }
}

/// A named node, or [`RiverError::Unknown`] (a graph not here holds none).
pub(crate) fn named(reader: &Reader<'_>, id: &str) -> Result<Item, RiverError> {
    match reader.node(id) {
        Ok(Some(item)) => Ok(item),
        Ok(None) | Err(ReadError::NotHere) => Err(RiverError::Unknown),
        Err(error) => Err(error.into()),
    }
}

/// Where a frame stands: its current stone, the selected node, the path
/// from the root and the parent.
struct Located {
    focus: Item,
    selected: Option<Item>,
    path: Vec<Item>,
    parent: Option<Item>,
}

/// The input's focus and selected node, resolved: named nodes first (one
/// not here is unknown, whatever else is), a leaf framed in its collection
/// with it selected (INV-13), the root when nothing is named.
fn locate(reader: &Reader<'_>, input: &River) -> Result<Located, RiverError> {
    let mut selected = match &input.selected {
        Some(id) => Some(named(reader, id)?),
        None => None,
    };
    let named_focus = match &input.focus {
        Some(id) => Some(named(reader, id)?),
        None => None,
    };
    let root = reader.root()?;
    let focus = match named_focus {
        Some(item) if item.collection() => item,
        Some(item) => {
            let holder = reader
                .holders(std::slice::from_ref(&item.node.id))?
                .remove(&item.node.id);
            if selected.is_none() {
                selected = Some(item);
            }
            match holder {
                Some(holder) => holder,
                None => root_of(reader, root.clone())?,
            }
        }
        None => root_of(reader, root.clone())?,
    };
    let path = reader.path(root.as_ref(), &focus)?;
    let parent = path.len().checked_sub(2).and_then(|i| path.get(i)).cloned();
    Ok(Located {
        focus,
        selected,
        path,
        parent,
    })
}

/// The selected node's incoming `okf:links_to` sources by collection, the
/// current one where it has them, in their sources' order — only for a selected
/// node the frame draws (the current stone or one of its rows).
fn sources(reader: &Reader<'_>, at: &Located) -> Result<Vec<(Item, Vec<Item>)>, RiverError> {
    let Some(selected) = &at.selected else {
        return Ok(Vec::new());
    };
    if selected.id() != at.focus.id() && !reader.lists(&at.focus, selected.id())? {
        return Ok(Vec::new());
    }
    let incoming = reader.incoming(selected.id(), Some(LINKS_TO), MAX_INCOMING)?;
    let ids: Vec<String> = incoming.iter().map(|(_, _, s)| s.node.id.clone()).collect();
    let ours = reader.of(&at.focus, &ids)?;
    let holders = reader.holders(&ids)?;
    let mut out: Vec<(Item, Vec<Item>)> = Vec::new();
    for (_, _, source) in incoming {
        let holder = match ours.contains(source.id()) {
            true => Some(&at.focus),
            false => holders.get(source.id()),
        };
        let Some(holder) = holder else {
            continue;
        };
        match out.iter_mut().find(|(c, _)| c.id() == holder.id()) {
            Some((_, sources)) => {
                if !sources.iter().any(|s| s.id() == source.id()) {
                    sources.push(source);
                }
            }
            None => out.push((holder.clone(), vec![source])),
        }
    }
    Ok(out)
}

/// One frame being built.
struct Builder<'r, 'a> {
    reader: &'r Reader<'a>,
    layout: GraphRiverLayout,
    threshold: i64,
    mode_over: Option<GraphStoneMode>,
    rows_over: Option<u32>,
    sort_over: Option<String>,
    placed: Vec<Placed>,
    drawn: HashSet<String>,
    banks: Vec<Bank>,
}

impl Builder<'_, '_> {
    fn view(&self, item: &Item) -> (GraphStoneViewVm, Sort) {
        self.reader.view(
            item,
            self.layout,
            Overrides {
                mode: self.mode_over,
                rows: self.rows_over,
                sort: self.sort_over.as_deref(),
            },
        )
    }

    /// How `item`'s members are sorted, as read when it was placed.
    fn sort(&self, item: &Item) -> Result<Sort, ReadError> {
        match self.placed.iter().find(|p| p.item.id() == item.id()) {
            Some(placed) => Ok(placed.sort.clone()),
            None => Ok(self.view(item).1),
        }
    }

    /// Place `item` as a stone, once: `false` when it is drawn already
    /// (parallel `contains` edges, a node reached twice).
    fn place(
        &mut self,
        item: Item,
        role: GraphRiverRole,
        bank: Option<&str>,
        unfolded: bool,
    ) -> Result<bool, ReadError> {
        if !self.drawn.insert(item.node.id.clone()) {
            return Ok(false);
        }
        let (view, sort) = self.view(&item);
        self.placed.push(Placed {
            item,
            role,
            bank: bank.map(str::to_owned),
            view,
            sort,
            rows: Vec::new(),
            unfolded,
        });
        Ok(true)
    }

    /// Journey: one page of `page_size` of the current stone's member
    /// collections, never past `room`.
    fn journey(
        &mut self,
        focus: &Item,
        room: usize,
        page: u32,
        page_size: usize,
    ) -> Result<(), ReadError> {
        let per_page = page_size.min(room);
        let offset = usize::try_from(page)
            .unwrap_or(usize::MAX)
            .saturating_mul(per_page);
        let sort = self.sort(focus)?;
        let children = self.reader.members(
            focus,
            Which::Collections,
            &sort,
            self.threshold,
            per_page,
            offset,
        )?;
        let mut bank = Bank {
            owner: focus.clone(),
            stones: Vec::new(),
            first: len(offset),
        };
        for child in children {
            let id = child.node.id.clone();
            if self.place(child, GraphRiverRole::Child, Some(focus.id()), false)? {
                bank.stones.push(id);
            }
        }
        self.banks.push(bank);
        Ok(())
    }

    /// Chart: the unfolded member collections first (they stay shown), then
    /// `room` filled round-robin over the children bank and each unfolded
    /// stone's bank, in that order.
    fn chart(&mut self, focus: &Item, mut room: usize, unfold: &[String]) -> Result<(), ReadError> {
        let sort = self.sort(focus)?;
        // Every member collection, in order: the unfolded ones keep their
        // place among the others.
        let all = self
            .reader
            .members(focus, Which::Collections, &sort, ALL, MAX_MEMBERS, 0)?;
        let mut unfolded: Vec<Item> = Vec::new();
        for id in unfold {
            if unfolded.len() >= room {
                break;
            }
            let Some(child) = all.iter().find(|c| &c.node.id == id) else {
                continue;
            };
            if !unfolded.iter().any(|u| u.id() == child.id()) && !self.drawn.contains(child.id()) {
                unfolded.push(child.clone());
            }
        }
        room -= unfolded.len();
        let unfolded_ids: HashSet<String> = unfolded.iter().map(|u| u.node.id.clone()).collect();
        let mut taken = unfolded_ids.clone();
        taken.extend(self.drawn.iter().cloned());
        let mut queues: Vec<VecDeque<Item>> = vec![all
            .iter()
            .filter(|c| !c.below(self.threshold) && !unfolded_ids.contains(c.id()))
            .cloned()
            .collect()];
        for u in &unfolded {
            let sort = self.sort(u)?;
            queues.push(
                self.reader
                    .members(u, Which::Collections, &sort, self.threshold, MAX_MEMBERS, 0)?
                    .into(),
            );
        }
        let mut picked: Vec<Vec<Item>> = vec![Vec::new(); queues.len()];
        while room > 0 && queues.iter().any(|q| !q.is_empty()) {
            for (queue, picked) in queues.iter_mut().zip(picked.iter_mut()) {
                if room == 0 {
                    break;
                }
                while let Some(next) = queue.pop_front() {
                    if taken.insert(next.node.id.clone()) {
                        picked.push(next);
                        room -= 1;
                        break;
                    }
                }
            }
        }
        let mut picked = picked.into_iter();
        let children: HashSet<String> = picked
            .next()
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.node.id)
            .collect();
        let mut bank = Bank {
            owner: focus.clone(),
            stones: Vec::new(),
            first: 0,
        };
        for child in all {
            let is_unfolded = unfolded_ids.contains(child.id());
            let id = child.node.id.clone();
            if (is_unfolded || children.contains(&id))
                && self.place(child, GraphRiverRole::Child, Some(focus.id()), is_unfolded)?
            {
                bank.stones.push(id);
            }
        }
        self.banks.push(bank);
        for (u, members) in unfolded.iter().zip(picked) {
            let mut bank = Bank {
                owner: u.clone(),
                stones: Vec::new(),
                first: 0,
            };
            for member in members {
                let id = member.node.id.clone();
                if self.place(member, GraphRiverRole::Child, Some(u.id()), false)? {
                    bank.stones.push(id);
                }
            }
            self.banks.push(bank);
        }
        Ok(())
    }

    /// Each stone's rows by its view; the selected node stays a row of the
    /// current stone (INV-13). Batch-hydrates winning row ids across all stones
    /// in a single SQL query instead of one `{node}` query per stone.
    fn rows(&mut self, selected: Option<&Item>) -> Result<(), ReadError> {
        let mut per_stone: Vec<(usize, Vec<String>)> = Vec::with_capacity(self.placed.len());
        let mut all_ids: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for (idx, stone) in self.placed.iter().enumerate() {
            let which = match stone.view.mode {
                GraphStoneMode::Title => continue,
                GraphStoneMode::Names => Which::Any,
                GraphStoneMode::Records => Which::Entries,
            };
            let rows = usize::try_from(stone.view.rows).unwrap_or(1);
            let picked =
                self.reader
                    .member_ids(&stone.item, which, &stone.sort, self.threshold, rows, 0)?;
            for id in &picked {
                if seen.insert(id.clone()) {
                    all_ids.push(id.clone());
                }
            }
            per_stone.push((idx, picked));
        }
        let hydrated = self.reader.hydrate_ids(&all_ids)?;
        for (idx, picked) in per_stone {
            self.placed[idx].rows = picked
                .into_iter()
                .filter_map(|id| hydrated.get(&id).cloned())
                .collect();
        }
        let (Some(selected), Some(current)) = (selected, self.placed.first_mut()) else {
            return Ok(());
        };
        // A collection is a stone, never a row (INV-13).
        if !selected.collection()
            && !current.rows.iter().any(|r| r.id() == selected.id())
            && self.reader.lists(&current.item, selected.id())?
        {
            let most = usize::try_from(current.view.rows).unwrap_or(1);
            current.rows.truncate(most.saturating_sub(1));
            current.rows.push(selected.clone());
        }
        Ok(())
    }

    /// Source stones: the selected node's link sources' collections not
    /// drawn yet, `reserved` at most; a source in a drawn stone is a row of
    /// that stone. No stone lists more than `graphRiverMaxRows` rows: a
    /// source past it is not drawn, its link counted hidden. How many source
    /// collections were not drawn.
    fn sources(
        &mut self,
        collections: Vec<(Item, Vec<Item>)>,
        reserved: usize,
    ) -> Result<u32, ReadError> {
        // The frame's rows per stone when it names them, never past the
        // contract's bound.
        let max_rows = usize::try_from(self.rows_over.map_or(RIVER_LIMITS.max_rows, |rows| {
            rows.min(RIVER_LIMITS.max_rows)
        }))
        .unwrap_or(usize::MAX);
        let mut hidden = 0u32;
        let mut drawn = 0usize;
        for (collection, sources) in collections {
            if let Some(stone) = self
                .placed
                .iter_mut()
                .find(|p| p.item.id() == collection.id())
            {
                for source in sources {
                    if stone.rows.len() >= max_rows {
                        break;
                    }
                    if !stone.rows.iter().any(|r| r.id() == source.id()) {
                        stone.rows.push(source);
                    }
                }
            } else if drawn < reserved {
                drawn += 1;
                self.place(collection, GraphRiverRole::Source, None, false)?;
                if let Some(stone) = self.placed.last_mut() {
                    stone.rows = sources;
                    stone.rows.truncate(max_rows);
                }
            } else {
                hidden += 1;
            }
        }
        Ok(hidden)
    }
}

/// The drawn edges, and how many `okf:links_to` edges between drawn nodes
/// were past [`MAX_EDGES`].
fn edges(
    reader: &Reader<'_>,
    stone_ids: &[String],
    shown: &[String],
    owner_of: &BTreeMap<String, String>,
) -> Result<(Vec<GraphRiverEdgeVm>, u32), ReadError> {
    let mut edges = Vec::new();
    let (contains, _) = reader.between("contains", stone_ids, stone_ids, MAX_EDGES)?;
    let (links, more) = reader.between(LINKS_TO, shown, shown, MAX_EDGES)?;
    let overflow = if more {
        reader
            .between_total(LINKS_TO, shown)?
            .saturating_sub(len(MAX_EDGES))
    } else {
        0
    };
    for (relation, list) in [("contains", contains), (LINKS_TO, links)] {
        for (id, from, to) in list {
            let (Some(from_stone), Some(to_stone)) = (owner_of.get(&from), owner_of.get(&to))
            else {
                continue;
            };
            edges.push(GraphRiverEdgeVm {
                id,
                relation: relation.to_owned(),
                from_stone: from_stone.clone(),
                to_stone: to_stone.clone(),
                from,
                to,
            });
        }
    }
    Ok((edges, overflow))
}

fn compute(
    reader: &Reader<'_>,
    input: &River,
    revision: String,
) -> Result<GraphRiverFrameVm, RiverError> {
    let threshold = rank(input.min_priority);
    let budget = usize::try_from(input.budget.clamp(1, RIVER_LIMITS.max_stones)).unwrap_or(1);
    let at = locate(reader, input)?;
    let source_collections = sources(reader, &at)?;
    let reserved = source_collections
        .iter()
        .filter(|(c, _)| {
            c.id() != at.focus.id() && at.parent.as_ref().is_none_or(|p| p.id() != c.id())
        })
        .count()
        .min(MAX_SOURCES);
    // The current stone always; the parent, then the sources, only within
    // the budget.
    let parent_slot = usize::from(at.parent.is_some() && budget >= 2);
    let reserved = reserved.min(budget.saturating_sub(1 + parent_slot));
    let room = budget.saturating_sub(1 + parent_slot + reserved);

    let mut b = Builder {
        reader,
        layout: input.layout,
        threshold,
        mode_over: input.mode,
        rows_over: input.rows_per_stone,
        sort_over: input.sort.clone(),
        placed: Vec::new(),
        drawn: HashSet::new(),
        banks: Vec::new(),
    };
    b.place(at.focus.clone(), GraphRiverRole::Current, None, false)?;
    if let (Some(parent), 1) = (&at.parent, parent_slot) {
        b.place(parent.clone(), GraphRiverRole::Parent, None, false)?;
    }
    match input.layout {
        GraphRiverLayout::Journey => {
            // Clamped like the budget: the module refuses a size outside 1 to 5, and a frame
            // computed by any other caller still never pages past the bridge's five slots.
            let page_size = input.page_size.map_or(JOURNEY_PAGE, |size| {
                usize::try_from(size.clamp(1, JOURNEY_MAX_PAGE)).unwrap_or(1)
            });
            b.journey(&at.focus, room, input.page, page_size)?;
        }
        GraphRiverLayout::Chart => b.chart(&at.focus, room, &input.unfold)?,
    }
    b.rows(at.selected.as_ref())?;
    let hidden_sources = b.sources(source_collections, reserved)?;
    let Builder { placed, banks, .. } = b;

    // Which stone each drawn node is, or is a row of.
    let stone_ids: Vec<String> = placed.iter().map(|p| p.item.node.id.clone()).collect();
    let mut owner_of: BTreeMap<String, String> = BTreeMap::new();
    for stone in &placed {
        for row in &stone.rows {
            owner_of
                .entry(row.node.id.clone())
                .or_insert_with(|| stone.item.node.id.clone());
        }
    }
    let row_ids: Vec<String> = owner_of.keys().cloned().collect();
    for id in &stone_ids {
        owner_of.insert(id.clone(), id.clone());
    }
    let shown: Vec<String> = owner_of.keys().cloned().collect();
    let (edges, overflow) = edges(reader, &stone_ids, &shown, &owner_of)?;

    // Counts.
    let owners: Vec<&Item> = placed.iter().map(|p| &p.item).collect();
    let counts = reader.counts(&owners, threshold)?;
    let incoming = reader.links_in(&row_ids)?;
    let modules = reader.modules(&row_ids)?;
    let variants = if reader.graph.has_variants()? {
        reader.variants_of(&row_ids)?
    } else {
        HashMap::new()
    };
    // A variant is a row beside its main file only as the source of a link: one
    // more than the stone lists.
    let mains = if reader.graph.has_variants()? {
        reader.mains_of(&row_ids)?
    } else {
        HashMap::new()
    };
    let mut beside: HashSet<(&str, &str)> = HashSet::new();
    if !mains.is_empty() {
        for stone in &placed {
            for row in stone.rows.iter().filter(|row| mains.contains_key(row.id())) {
                if reader.folded(&stone.item, row.id())? {
                    beside.insert((stone.item.id(), row.id()));
                }
            }
        }
    }
    let texts = level::on_stones(reader, &stone_ids, Some(at.focus.id()))?;
    let out_of = reader.links_out_of(&shown)?;
    let mut hidden_edges_of: HashMap<&str, u32> = HashMap::new();
    for (node, n) in &out_of {
        if let Some(stone) = owner_of.get(node) {
            *hidden_edges_of.entry(stone.as_str()).or_default() += n;
        }
    }
    let selected_id = at.selected.as_ref().map(Item::id);
    let stones: Vec<GraphRiverStoneVm> = placed
        .iter()
        .map(|p| {
            let c = counts.get(p.item.id()).copied().unwrap_or_default();
            let (members, below) = match p.view.mode {
                GraphStoneMode::Records => (c.entries, c.entries_below),
                GraphStoneMode::Names | GraphStoneMode::Title => (
                    c.collections + c.entries,
                    c.collections_below + c.entries_below,
                ),
            };
            let listed = |row: &&Item| !beside.contains(&(p.item.id(), row.id()));
            let rows = len(p.rows.iter().filter(listed).count());
            let below_too = |row: &&Item| listed(row) && row.below(threshold);
            let rows_below = len(p.rows.iter().filter(below_too).count());
            let held = |bank: &String| {
                edges
                    .iter()
                    .any(|e| e.relation == "contains" && &e.from == bank && e.to == p.item.id())
            };
            GraphRiverStoneVm {
                node: p.item.node.clone(),
                role: p.role,
                bank: p.bank.clone(),
                tagged: p.bank.as_ref().is_some_and(|bank| !held(bank)),
                sentence: texts.sentences.get(p.item.id()).cloned(),
                overview: match p.role {
                    GraphRiverRole::Current => texts.overview.clone(),
                    _ => None,
                },
                view: p.view.clone(),
                collections: c.collections,
                entries: c.entries,
                rows: p
                    .rows
                    .iter()
                    .map(|r| GraphRiverRowVm {
                        incoming: incoming.get(r.id()).copied().unwrap_or(0),
                        variants: variants.get(r.id()).copied(),
                        selected: selected_id == Some(r.id()),
                        module: modules.get(r.id()).cloned(),
                        node: r.node.clone(),
                    })
                    .collect(),
                hidden_nodes: members.saturating_sub(rows),
                below_priority: below.saturating_sub(rows_below),
                hidden_edges: hidden_edges_of.get(p.item.id()).copied().unwrap_or(0),
                unfolded: p.unfolded,
            }
        })
        .collect();
    let mut bank_vms = Vec::new();
    let children: Vec<String> = banks.iter().flat_map(|b| b.stones.clone()).collect();
    let one = banks.len() == 1;
    for bank in banks {
        let c = counts.get(bank.owner.id()).copied().unwrap_or_default();
        // A member may stand in another owner's bank: what carries a
        // subtopic's tag is a member of the topic above it too.
        let shown: Vec<String> = match one {
            true => bank.stones.clone(),
            false => reader.of(&bank.owner, &children)?.into_iter().collect(),
        };
        let drawn = len(shown.len());
        let drawn_below = len(placed
            .iter()
            .filter(|p| p.item.below(threshold) && shown.contains(&p.item.node.id))
            .count());
        let hidden_edges = if c.collections > drawn {
            reader.bank_links(&bank.owner, &shown)?
        } else {
            0
        };
        bank_vms.push(GraphRiverBankVm {
            hidden_nodes: c.collections.saturating_sub(drawn),
            below_priority: c.collections_below.saturating_sub(drawn_below),
            hidden_edges,
            total: c.collections,
            first: bank.first,
            owner: bank.owner.node.id,
            stones: bank.stones,
        });
    }
    Ok(GraphRiverFrameVm {
        ok: true,
        domain: reader.domain.to_owned(),
        revision,
        layout: input.layout,
        budget: len(budget),
        page: input.page,
        min_priority: input.min_priority,
        hidden_nodes: bank_vms.iter().map(|b| b.hidden_nodes).sum::<u32>() + hidden_sources,
        hidden_edges: out_of.values().sum::<u32>() + overflow,
        below_priority: bank_vms.iter().map(|b| b.below_priority).sum::<u32>(),
        path: at.path.into_iter().map(|i| i.node).collect(),
        focus: at.focus.node.id,
        parent: at.parent.map(|p| p.node.id),
        selected: at.selected.map(|s| s.node),
        stones,
        banks: bank_vms,
        edges,
    })
}

// ── graph.view_node ────────────────────────────────────────────────────

/// This device's edits of the domain, read from its queue when the file
/// exists (a read never creates it).
pub(crate) fn overlay(graph: &Graph<'_>, source: &Source, state: &Path, server: &str) -> Overlay {
    let path = ui::queue_file(state, &source.database);
    if !path.exists() {
        return Overlay::empty();
    }
    let Some(url) = ServerUrl::parse(server).ok().flatten() else {
        return Overlay::unreadable(ui::queue_sentence("storage_unavailable"));
    };
    match GraphQueue::read_intents_readonly(&path, Binding::of(&url, source)) {
        Ok(intents) => {
            // An edit of the person's that waits here is as private as what it is of.
            let mut kept = Vec::with_capacity(intents.len());
            for intent in intents {
                let allowed = match intent.payload.as_ref() {
                    Some(change) => match source.replica.lets_out(change) {
                        Ok(allowed) => allowed,
                        Err(error) => return Overlay::unreadable(error.to_string()),
                    },
                    None => true,
                };
                if allowed {
                    kept.push(intent);
                }
            }
            Overlay::new(graph, kept, &BTreeMap::new())
        }
        Err(error) => Overlay::unreadable(ui::queue_sentence(error.code())),
    }
}

/// One property as the inspector shows it; on a node a person may not edit
/// (archived, merged) no property is editable, with the node's reason.
fn inspector_property(
    property: &GraphPropertyVm,
    read_only: Option<&String>,
) -> GraphInspectorPropertyVm {
    let value = match property.value_kind {
        GraphValueKind::Text => Value::String(property.display.clone()),
        _ => serde_json::from_str(&property.display)
            .unwrap_or_else(|_| Value::String(property.display.clone())),
    };
    GraphInspectorPropertyVm {
        key: property.key.clone(),
        value,
        display: ui::version_edits::shown_of(&property.key, &property.display)
            .unwrap_or_else(|| property.display.clone()),
        kind: property.value_kind,
        lock: lock(&property.key),
        reason: read_only.or(property.reason.as_ref()).cloned(),
        editable: property.editable && read_only.is_none(),
        pending: property.pending.clone(),
    }
}

fn locator_vm(envelope: &Value) -> GraphLocatorVm {
    let field = |key: &str| envelope.get(key).and_then(Value::as_str).map(str::to_owned);
    let locator = field("locator");
    GraphLocatorVm {
        entry_id: (field("kind").as_deref() == Some("internal"))
            .then(|| locator.as_deref().and_then(file_ref::parse))
            .flatten()
            .map(|target| target.entry_id),
        path: None,
        kind: field("kind"),
        management: field("management"),
        format: field("format"),
        locator,
        written_by: None,
        needs_sign_in: ui::source_edits::needs_sign_in(envelope),
    }
}

/// What a folder of a drive is named by: its `path`, once that is known.
fn folder_vm() -> GraphLocatorVm {
    GraphLocatorVm {
        kind: Some("internal".to_owned()),
        management: None,
        locator: None,
        entry_id: None,
        path: None,
        format: None,
        written_by: None,
        needs_sign_in: false,
    }
}

/// The inspector's model of node `id` over `source`'s replica, with the
/// domain's queue under `state` (opened only when it exists) for `server`.
pub fn view_node(
    source: &Source,
    state: &Path,
    server: &str,
    id: &str,
) -> Result<GraphViewNodeVm, RiverError> {
    let graph = Graph::new(source.replica.as_ref(), &source.database);
    let reader = Reader {
        graph: &graph,
        domain: &source.database,
    };
    let overlay = overlay(&graph, source, state, server);
    let node = match ui::node_vm_for_inspector(&graph, &overlay, id) {
        Ok(Some(node)) => node,
        Ok(None) | Err(ReadError::NotHere) => return Err(RiverError::Unknown),
        Err(error) => return Err(error.into()),
    };
    let properties: Vec<GraphInspectorPropertyVm> = node
        .properties
        .iter()
        .map(|p| inspector_property(p, node.read_only_reason.as_ref()))
        .collect();
    let value_of = |key: &str| properties.iter().find(|p| p.key == key).map(|p| &p.value);
    let number = value_of(PRIORITY).and_then(number);
    let module = value_of(MODULE)
        .filter(|module| node.kind == "Collection" && admits_module(module))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let tag = value_of(TAG)
        .filter(|_| node.kind == "Collection")
        .and_then(Value::as_str)
        .and_then(defined_tag);
    let extra = value_of("okf:extra");
    let date = extra.and_then(|e| e.get("date")).and_then(|d| match d {
        Value::String(text) => Some(text.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    let view = if node.kind == "Collection" {
        let stored = extra
            .and_then(|e| e.get("keeper"))
            .and_then(|k| k.get("view"));
        let journey = GraphRiverLayout::Journey;
        Some(view_of(stored, journey, Overrides::default()).0)
    } else {
        None
    };
    let mut locator = value_of(locator::MEMBER).map(locator_vm);
    let outside = locator
        .as_ref()
        .and_then(|named| named.kind.clone())
        .filter(|kind| kind != "internal");
    if let Some(named) = locator.as_mut().filter(|_| outside.is_some()) {
        let address = named.locator.as_deref().unwrap_or_default();
        // A node only a waiting edit makes has no events yet: that edit is this
        // person's own.
        named.written_by = match node.revision {
            Some(_) => writer::wrote(&graph, source, &node.id, address),
            None => Some(GraphWriter::Me),
        };
    }
    let kind = locator.as_ref().and_then(|named| named.kind.clone());
    let names = match kind.as_deref() {
        Some("internal") if node.kind == "Resource" => {
            value_of(locator::MEMBER).and_then(|envelope| envelope.get("locator"))
        }
        _ => value_of(file_ref::DIRECTORY),
    };
    let entry = entry_of(
        &source.database,
        &node.kind,
        kind.as_deref(),
        names.and_then(Value::as_str),
    );
    let stands_for = stands_for(&Stands {
        kind: &node.kind,
        module: module.as_deref(),
        source: kind.as_deref(),
        named: names.is_some_and(|names| !names.is_null()),
        entry: entry.is_some(),
        place: reader.place(&node.id)?.as_deref(),
    });
    if let Some(entry) = entry.filter(|_| outside.is_none()) {
        locator.get_or_insert_with(folder_vm).path = paths::path_of(&reader, &entry)?;
    }
    let parent = reader
        .holders(std::slice::from_ref(&node.id))?
        .remove(&node.id)
        .map(|p| p.node);
    let links = reader.incoming(&node.id, None, MAX_LINKS)?;
    let source_ids: Vec<String> = links.iter().map(|(_, _, s)| s.node.id.clone()).collect();
    let holders = if source_ids.is_empty() {
        HashMap::new()
    } else {
        reader.holders(&source_ids)?
    };
    let incoming_total = if links.len() < MAX_LINKS {
        len(links.len())
    } else {
        reader.incoming_total(&node.id)?
    };
    let incoming = links
        .into_iter()
        .map(|(edge_id, relation, source)| GraphRiverLinkVm {
            collection: holders.get(source.id()).map(|c| c.node.clone()),
            edge_id,
            relation,
            source: source.node,
        })
        .collect();
    let nodes = |items: Vec<Item>| items.into_iter().map(|item| item.node).collect::<Vec<_>>();
    let tied = reader.tied_inspector(&node.id)?;
    let variants = nodes(tied.variants);
    let variant_of = tied.variant_of.map(|item| item.node);
    let configures = nodes(tied.configures);
    let keys: Map<String, Value> = properties
        .iter()
        .map(|p| (p.key.clone(), p.value.clone()))
        .collect();
    let can_vary = node.editable
        && ui::version_edits::names_a_file(&node.kind, &keys)
        && graph.declares(VARIANT_OF);
    let parent_lock = ui::parent_locked(&keys).then(|| ui::PARENT_LOCK.to_owned());
    let times = match node.revision {
        Some(_) => times::of(&graph, source, &node.id)?,
        None => None,
    };
    let updated_ms = if node.revision.is_some() {
        reader.updated_ms(&node.id)?
    } else {
        None
    };
    // A commit may have landed since the description was read.
    let sentence = if node.description.is_some() {
        level::on_stones(&reader, std::slice::from_ref(&node.id), None)?
            .sentences
            .remove(&node.id)
            .filter(|said| node.description.as_ref() == Some(&said.text))
    } else {
        None
    };
    Ok(GraphViewNodeVm {
        ok: true,
        domain: source.database.clone(),
        revision: source.replica.state().rows.to_string(),
        node: GraphRiverNodeVm {
            link: keeper_graph_api::node_link(&source.database, &node.id),
            id: node.id.clone(),
            kind: node.kind.clone(),
            title: node.title.clone(),
            priority: priority(number),
            priority_number: number,
            importance: None,
            module,
            tag,
            date,
            source: outside,
            stands_for,
            updated_ms,
        },
        description: node.description.clone(),
        sentence,
        lifecycle: node.lifecycle.clone(),
        node_revision: node.revision.clone(),
        times,
        parent,
        tags: node.tags.iter().map(|t| t.text.clone()).collect(),
        tags_removing: node
            .tags
            .iter()
            .filter(|t| t.pending.as_deref() == Some("removing"))
            .map(|t| t.text.clone())
            .collect(),
        properties,
        locator,
        incoming,
        incoming_total,
        variants,
        variant_of,
        configures,
        can_vary,
        view,
        editable: node.editable,
        read_only_reason: node.read_only_reason.clone(),
        parent_lock,
        queue_sentence: overlay.unreadable.clone(),
    })
}
