//! What of a domain's rows says who is private, read in one statement and so
//! from one snapshot of the replica.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use keeper_ports::{Replica, ReplicaError};
use serde_json::{Map, Value};

use crate::cancel;
use crate::hidden::{can_hold_a_tag, EntryMeta};

/// The tables this crate knows how to do without a part of, and those it reads
/// for that.
pub(crate) const TABLES: [&str; 23] = [
    "files_entries",
    "files_entry_sources",
    "files_event_ops",
    "files_events",
    "files_facts",
    "files_head",
    "files_live",
    "files_proposal_reviewers",
    "files_proposals",
    "jobs",
    "kg_contents",
    "kg_edges",
    "kg_event_ops",
    "kg_events",
    "kg_file_refs",
    "kg_node_tags",
    "kg_nodes",
    "kg_proposal_reviewers",
    "kg_proposals",
    "kg_tags",
    "room_members",
    "room_messages",
    "rooms",
];

/// An entry of a drive, whatever became of it.
pub(crate) struct Entry {
    pub(crate) id: String,
    pub(crate) parent: Option<String>,
    pub(crate) name: String,
    pub(crate) file: bool,
    pub(crate) content: Option<String>,
    pub(crate) size: Option<u64>,
    pub(crate) live: bool,
    pub(crate) media: Option<String>,
    pub(crate) drive: Option<String>,
}

/// A node of the map.
pub(crate) struct Node {
    pub(crate) id: String,
    pub(crate) collection: bool,
    pub(crate) merged_into: Option<String>,
    /// The entry it names as its own file or folder.
    pub(crate) entry: Option<String>,
    /// The tag it stands for.
    pub(crate) topic: Option<String>,
    /// A model wrote some of its words.
    pub(crate) made: bool,
    /// Its own words, where they may hold the mark.
    pub(crate) words: Vec<String>,
}

/// A text the map itself holds.
pub(crate) struct Text {
    pub(crate) owner: String,
    /// The text, where it may hold the mark.
    pub(crate) text: Option<String>,
}

/// Precomputed, judgement-independent metadata of one replica snapshot, shared
/// via `Arc` across `Hidden` rebuilds so judging additional local files never
/// re-clones every entry and node id of a large drive.
#[derive(Default)]
pub(crate) struct RowsMeta {
    /// Every node and entry id present in the snapshot.
    pub(crate) known: HashSet<String>,
    /// Every tag id present in `kg_tags` in the snapshot.
    pub(crate) known_tags: HashSet<String>,
    /// File entry ids whose names can hold a tag.
    pub(crate) readable: HashSet<String>,
    /// Current name, kind, content and size of every known entry.
    pub(crate) entry_meta: HashMap<String, EntryMeta>,
    /// The columns of each table present in the replica.
    pub(crate) columns: HashMap<String, Vec<String>>,
}

/// One reading of them all.
#[derive(Default)]
pub(crate) struct Rows {
    /// Precomputed judgement-independent metadata shared with `Hidden`.
    pub(crate) meta: Arc<RowsMeta>,
    pub(crate) entries: Vec<Entry>,
    pub(crate) nodes: Vec<Node>,
    /// A collection and what it contains.
    pub(crate) contains: Vec<(String, String)>,
    pub(crate) tags: Vec<(String, String)>,
    /// A node and a tag it has.
    pub(crate) tagged: Vec<(String, String)>,
    pub(crate) texts: Vec<Text>,
    /// An entry and the node that is its own.
    pub(crate) bound: Vec<(String, String)>,
    /// A room and the entry it is about.
    pub(crate) rooms: Vec<(String, String)>,
}

impl Rows {
    /// The rows of `replica` as they are now, and the revision they are of
    /// where the replica tells.
    pub(crate) fn read(replica: &dyn Replica) -> Result<(Self, Option<String>), ReplicaError> {
        cancel::check()?;
        let columns = columns(replica)?;
        cancel::check()?;
        let lists = [
            ("entries", entries(&columns)),
            ("nodes", nodes(&columns)),
            ("contains", contains(&columns)),
            ("tags", pairs(&columns, "kg_tags", "id", "text", "")),
            (
                "tagged",
                pairs(&columns, "kg_node_tags", "node_id", "tag_id", ""),
            ),
            ("texts", texts(&columns)),
            (
                "bound",
                pairs(&columns, "kg_file_refs", "entry_id", "node_id", ""),
            ),
            ("rooms", pairs(&columns, "rooms", "id", "entry_id", "")),
        ];
        let parts: Vec<String> = lists
            .iter()
            .filter_map(|(name, sql)| Some(format!("({}) AS {name}", sql.as_ref()?)))
            .collect();
        if parts.is_empty() {
            cancel::check()?;
            let (_, revision) =
                replica.query_at("SELECT 1 AS one FROM sqlite_master LIMIT 0", &[])?;
            cancel::check()?;
            return Ok((
                Self {
                    meta: Arc::new(RowsMeta {
                        columns,
                        ..RowsMeta::default()
                    }),
                    ..Self::default()
                },
                revision,
            ));
        }
        cancel::check()?;
        let (rows, revision) = replica.query_at(&format!("SELECT {}", parts.join(", ")), &[])?;
        cancel::check()?;
        let row = rows.into_iter().next().unwrap_or_default();
        let mut read = Self::default();
        for cells in list(&row, "entries")? {
            read.entries.extend(entry(&cells));
        }
        for cells in list(&row, "nodes")? {
            read.nodes.extend(node(&cells));
        }
        for cells in list(&row, "texts")? {
            read.texts.extend(string(&cells, 0).map(|owner| Text {
                owner,
                text: string(&cells, 1),
            }));
        }
        read.contains = two(&row, "contains")?;
        read.tags = two(&row, "tags")?;
        read.tagged = two(&row, "tagged")?;
        read.bound = two(&row, "bound")?;
        read.rooms = two(&row, "rooms")?;
        read.meta = Arc::new(build_meta(columns, &read.entries, &read.nodes, &read.tags));
        Ok((read, revision))
    }

    /// Live file rows of `files_entries` alone, for quiet background warming
    /// without scanning graph or room tables. Returns empty when `files_entries`
    /// is absent.
    pub(crate) fn live_files(replica: &dyn Replica) -> Result<Vec<Entry>, ReplicaError> {
        cancel::check()?;
        let columns = columns(replica)?;
        cancel::check()?;
        let Some(sql) = live_files_sql(&columns) else {
            return Ok(Vec::new());
        };
        cancel::check()?;
        let (rows, _) = replica.query_at(&format!("SELECT ({sql}) AS entries"), &[])?;
        cancel::check()?;
        let row = rows.into_iter().next().unwrap_or_default();
        let mut out = Vec::new();
        for cells in list(&row, "entries")? {
            out.extend(entry(&cells));
        }
        Ok(out)
    }
}

fn build_meta(
    columns: HashMap<String, Vec<String>>,
    entries: &[Entry],
    nodes: &[Node],
    tags: &[(String, String)],
) -> RowsMeta {
    let mut known = HashSet::with_capacity(nodes.len() + entries.len());
    for node in nodes {
        known.insert(node.id.clone());
    }
    let mut known_tags = HashSet::with_capacity(tags.len());
    for (id, _) in tags {
        known_tags.insert(id.clone());
    }
    let mut readable = HashSet::new();
    let mut entry_meta = HashMap::with_capacity(entries.len());
    for entry in entries {
        known.insert(entry.id.clone());
        if entry.file && can_hold_a_tag(&entry.name) {
            readable.insert(entry.id.clone());
        }
        entry_meta.insert(
            entry.id.clone(),
            EntryMeta {
                name: entry.name.clone(),
                file: entry.file,
                content: entry.content.clone(),
                size: entry.size,
            },
        );
    }
    RowsMeta {
        known,
        known_tags,
        readable,
        entry_meta,
        columns,
    }
}

/// The columns of those of [`TABLES`] the replica has.
fn columns(replica: &dyn Replica) -> Result<HashMap<String, Vec<String>>, ReplicaError> {
    let names = TABLES.map(|name| format!("'{name}'")).join(", ");
    let rows = replica.query(
        &format!(
            "SELECT m.name AS table_name, c.name AS column_name FROM sqlite_master m \
             JOIN pragma_table_info(m.name) c WHERE m.type = 'table' AND m.name IN ({names}) \
             ORDER BY m.name, c.cid"
        ),
        &[],
    )?;
    let mut columns: HashMap<String, Vec<String>> = HashMap::new();
    for row in &rows {
        let of = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
        if let (Some(table), Some(column)) = (of("table_name"), of("column_name")) {
            columns.entry(table).or_default().push(column);
        }
    }
    Ok(columns)
}

type Columns = HashMap<String, Vec<String>>;

/// `column` of `table`, or nothing where the table has none.
fn cell(columns: &Columns, table: &str, column: &str) -> String {
    let has = columns
        .get(table)
        .is_some_and(|all| all.iter().any(|name| name == column));
    if has { column } else { "NULL" }.to_owned()
}

fn entries(columns: &Columns) -> Option<String> {
    let table = "files_entries";
    columns.get(table)?;
    let cells = [
        "id",
        "parent_id",
        "name",
        "kind",
        "content_id",
        "size",
        "lifecycle",
        "media_type",
        "drive_key",
    ]
    .map(|column| cell(columns, table, column));
    Some(format!(
        "SELECT json_group_array(json_array({})) FROM files_entries",
        cells.join(", ")
    ))
}

fn live_files_sql(columns: &Columns) -> Option<String> {
    let table = "files_entries";
    let cols = columns.get(table)?;
    let cells = [
        "id",
        "parent_id",
        "name",
        "kind",
        "content_id",
        "size",
        "lifecycle",
        "media_type",
        "drive_key",
    ]
    .map(|column| cell(columns, table, column));
    let mut filters = Vec::new();
    if cols.iter().any(|c| c == "kind") {
        filters.push("kind != 'dir'");
    }
    if cols.iter().any(|c| c == "lifecycle") {
        filters.push("lifecycle = 'live'");
    }
    if cols.iter().any(|c| c == "content_id") {
        filters.push("content_id IS NOT NULL");
    }
    let where_clause = if filters.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", filters.join(" AND "))
    };
    Some(format!(
        "SELECT json_group_array(json_array({})) FROM files_entries{where_clause}",
        cells.join(", ")
    ))
}

fn nodes(columns: &Columns) -> Option<String> {
    let table = "kg_nodes";
    columns.get(table)?;
    let of = |column: &str| cell(columns, table, column);
    let (title, description, properties) = (of("title"), of("description"), of("properties"));
    let property = |path: &str| {
        format!("CASE WHEN json_valid({properties}) THEN json_extract({properties}, '{path}') END")
    };
    let marked = format!(
        "instr(lower(coalesce({title}, '') || ' ' || coalesce({description}, '')), '#private') > 0"
    );
    Some(format!(
        "SELECT json_group_array(json_array(id, {kind}, {merged}, {locator}, {directory}, \
         {topic}, instr(coalesce({properties}, ''), 'okf:generator') > 0 \
           OR instr(coalesce({properties}, ''), 'okf:source_content_id') > 0, \
         CASE WHEN {marked} THEN {title} END, CASE WHEN {marked} THEN {description} END)) \
         FROM kg_nodes",
        kind = of("kind"),
        merged = of("merged_into_id"),
        locator = property("$.\"$locator\".locator"),
        directory = property("$.\"okf:directory\""),
        topic = property("$.\"keeper:tag\""),
    ))
}

fn contains(columns: &Columns) -> Option<String> {
    columns.get("kg_edges")?;
    Some(
        "SELECT json_group_array(json_array(from_id, to_id)) FROM kg_edges \
         WHERE type = 'contains' AND lifecycle = 'active'"
            .to_owned(),
    )
}

fn texts(columns: &Columns) -> Option<String> {
    columns.get("kg_contents")?;
    Some(
        "SELECT json_group_array(json_array(owner_node_id, \
           CASE WHEN json_valid(body) THEN json_extract(body, '$.inline_text') END)) \
         FROM kg_contents WHERE instr(lower(body), 'private') > 0 OR instr(body, '---') > 0"
            .to_owned(),
    )
}

fn pairs(columns: &Columns, table: &str, one: &str, other: &str, only: &str) -> Option<String> {
    let has = columns.get(table)?;
    if !has.iter().any(|name| name == one) || !has.iter().any(|name| name == other) {
        return None;
    }
    Some(format!(
        "SELECT json_group_array(json_array({one}, {other})) FROM {table} {only}"
    ))
}

/// The list the statement answered under `name`; one that does not read is an
/// error, for nobody knows what it would have said.
fn list(row: &Map<String, Value>, name: &str) -> Result<Vec<Vec<Value>>, ReplicaError> {
    match row.get(name) {
        None => Ok(Vec::new()),
        Some(Value::String(text)) => serde_json::from_str(text)
            .map_err(|_| ReplicaError::Client(format!("the {name} here cannot be read"))),
        Some(Value::Array(_)) => serde_json::from_value(row[name].clone())
            .map_err(|_| ReplicaError::Client(format!("the {name} here cannot be read"))),
        Some(_) => Err(ReplicaError::Client(format!(
            "the {name} here cannot be read"
        ))),
    }
}

fn two(row: &Map<String, Value>, name: &str) -> Result<Vec<(String, String)>, ReplicaError> {
    let rows = list(row, name)?;
    let pairs = rows.iter();
    Ok(pairs
        .filter_map(|cells| Some((string(cells, 0)?, string(cells, 1)?)))
        .collect())
}

fn string(cells: &[Value], at: usize) -> Option<String> {
    cells.get(at)?.as_str().map(str::to_owned)
}

fn entry(cells: &[Value]) -> Option<Entry> {
    Some(Entry {
        id: string(cells, 0)?,
        parent: string(cells, 1),
        name: string(cells, 2).unwrap_or_default(),
        file: string(cells, 3).as_deref() != Some("dir"),
        content: string(cells, 4),
        size: cells.get(5).and_then(Value::as_u64),
        live: string(cells, 6).as_deref() == Some("live"),
        media: string(cells, 7),
        // `<domain>/<drive>`.
        drive: string(cells, 8)
            .and_then(|key| key.split_once('/').map(|(_, drive)| drive.to_owned())),
    })
}

fn node(cells: &[Value]) -> Option<Node> {
    let kind = string(cells, 1);
    let named = string(cells, 3).or_else(|| string(cells, 4));
    let named = named.and_then(|text| keeper_graph_protocol::file_ref::parse(&text));
    let truth = cells.get(6);
    Some(Node {
        id: string(cells, 0)?,
        collection: kind.as_deref() == Some("Collection"),
        merged_into: string(cells, 2),
        entry: named.map(|target| target.entry_id),
        topic: string(cells, 5),
        made: truth.and_then(Value::as_i64) == Some(1) || truth == Some(&Value::Bool(true)),
        words: [string(cells, 7), string(cells, 8)]
            .into_iter()
            .flatten()
            .collect(),
    })
}
