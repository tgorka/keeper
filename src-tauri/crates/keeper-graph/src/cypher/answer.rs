//! A query's table as it is sent: measured cell by cell, so an answer that
//! would not fit a line of the wire, or the memory a query has, ends where it
//! would pass it.

use std::io;

use keeper_cypher::RelId;

use super::{
    Drawn, Graph, GraphCypherCellKind, GraphCypherCellVm, GraphCypherProblemVm,
    GraphCypherRelationVm, GraphCypherVm, GraphPlacedNodeVm, Json, NodeId, Table, Value, TAG,
};

/// What an answer comes to at most as it is sent: a line of the wire is 4 MiB.
pub(super) const DRAWN: usize = 3 << 20;
/// What it takes at most in memory. JSON is many times larger there: a cell
/// of a number is an object of five members.
const HELD: usize = 64 << 20;
/// About what a cell takes there, and a node, with the texts in it.
const CELL: usize = 1_000;
const NODE: usize = 1_400;
/// The most nodes, and the most relations, drawn in one cell, and the most
/// nodes in one row: each carries its path from the root, and what each folder on
/// it stands for, so that a row of them deep in a drive still fits [`DRAWN`].
pub(super) const IN_A_CELL: usize = 20;
pub(super) const IN_A_ROW: usize = 180;

/// What an answer may still take.
struct Room {
    sent: usize,
    held: usize,
}

/// Why a cell does not go in.
enum Full {
    Large,
    Many,
}

impl Full {
    fn says(&self) -> String {
        match self {
            Self::Large => format!(
                "One row of the answer is larger than {} MB: return less in it, or count it.",
                DRAWN >> 20
            ),
            Self::Many => {
                "One row of the answer holds too many values: return less in it, or count them."
                    .to_owned()
            }
        }
    }
}

impl Drawn {
    /// `table` as the answer gives it. The rows there is no room for are cut
    /// off, as those past `limit` are; where there is none for the first, it
    /// is a problem.
    pub(super) fn print(&self, table: Table, query: &str, vm: &mut GraphCypherVm) {
        vm.truncated = table.truncated;
        let mut room = Room {
            sent: DRAWN,
            held: HELD,
        };
        for row in table.rows {
            let mut nodes = IN_A_ROW;
            let cells: Result<Vec<_>, Full> = (row.iter())
                .map(|value| self.cell(value, &mut nodes, &mut room))
                .collect();
            match cells {
                Ok(cells) => vm.rows.push(cells),
                Err(full) if vm.rows.is_empty() => {
                    vm.truncated = false;
                    vm.problem = Some(GraphCypherProblemVm {
                        message: full.says(),
                        start: 0,
                        end: keeper_cypher::utf16(query, query.len()),
                        unfinished: false,
                        replacement: None,
                    });
                    return;
                }
                Err(_) => {
                    vm.truncated = true;
                    break;
                }
            }
        }
        vm.columns = table.columns;
    }

    /// A cell draws the first nodes and relations of its value, as many as a
    /// cell may and as are left to its row, and where there are more its text
    /// ends with how many.
    fn cell(
        &self,
        value: &Value,
        nodes: &mut usize,
        room: &mut Room,
    ) -> Result<GraphCypherCellVm, Full> {
        let most = IN_A_CELL.min(*nodes);
        let mut things = Things::of(most);
        things.collect(value, &self.graph);
        *nodes -= things.nodes.len();
        let mut text = value
            .to_text_within(&self.graph, most, room.sent)
            .ok_or(Full::Large)?;
        if let Some(all) = things.all() {
            text.push_str(&format!("… ({all})"));
        }
        let json = value.to_json_within(&self.graph, &mut room.held);
        let cell = GraphCypherCellVm {
            kind: match value {
                Value::Null => GraphCypherCellKind::Null,
                Value::Bool(_) => GraphCypherCellKind::Boolean,
                Value::Int(_) | Value::Float(_) => GraphCypherCellKind::Number,
                Value::Text(_) | Value::Duration(_) => GraphCypherCellKind::Text,
                Value::List(_) => GraphCypherCellKind::List,
                Value::Map(_) => GraphCypherCellKind::Map,
                Value::Node(_) => GraphCypherCellKind::Node,
                Value::Relation(_) => GraphCypherCellKind::Relation,
                Value::Path(_) => GraphCypherCellKind::Path,
            },
            text,
            value: json.ok_or(Full::Many)?,
            nodes: things
                .nodes
                .into_iter()
                .filter_map(|id| self.placed(id))
                .collect(),
            relations: things
                .relations
                .into_iter()
                .map(|id| self.link(id))
                .collect(),
        };
        let drawn = cell.nodes.iter().map(|node| 2 + node.path.len());
        let held = CELL + cell.text.len() + (drawn.sum::<usize>() + cell.relations.len()) * NODE;
        room.held = room.held.checked_sub(held).ok_or(Full::Many)?;
        room.sent = (room.sent.checked_sub(length(&cell))).ok_or(Full::Large)?;
        Ok(cell)
    }

    fn link(&self, id: RelId) -> GraphCypherRelationVm {
        let (from, to) = self.graph.ends(id);
        GraphCypherRelationVm {
            id: self.graph.relation_key(id).to_string(),
            relation: self.graph.relation_name(id).to_string(),
            from: self.graph.node_key(from).to_string(),
            to: self.graph.node_key(to).to_string(),
        }
    }

    fn placed(&self, id: NodeId) -> Option<GraphPlacedNodeVm> {
        let place = self.places.get(usize::try_from(id.0).ok()?)?;
        let node = |i: &usize| self.places[*i].node.clone();
        Some(GraphPlacedNodeVm {
            node: place.node.clone(),
            incoming: place.incoming,
            file_extension: place.extension.clone(),
            collection: place.holder.as_ref().map(node),
            path: place
                .holder
                .and_then(|holder| self.paths.get(&holder))
                .map(|path| path.iter().map(node).collect())
                .unwrap_or_default(),
        })
    }
}

/// How many bytes `cell` and the comma after it are when they are sent.
fn length(cell: &GraphCypherCellVm) -> usize {
    struct Length(usize);
    impl io::Write for Length {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut length = Length(1);
    match serde_json::to_writer(&mut length, cell) {
        Ok(()) => length.0,
        // Never of a cell; one that could not be sent is too large.
        Err(_) => usize::MAX,
    }
}

/// `answer` as JSON, a cell at a time: each goes from one to the other, so
/// there are never two of it, and its value, most of it, is not copied.
pub(super) fn as_json(mut answer: GraphCypherVm) -> serde_json::Result<Json> {
    let rows = std::mem::take(&mut answer.rows);
    let mut all = Vec::with_capacity(rows.len());
    for row in rows {
        let mut cells = Vec::with_capacity(row.len());
        for mut cell in row {
            let value = cell.value.take();
            let mut json = serde_json::to_value(cell)?;
            json["value"] = value;
            cells.push(json);
        }
        all.push(Json::Array(cells));
    }
    let mut json = serde_json::to_value(answer)?;
    json["rows"] = Json::Array(all);
    Ok(json)
}

/// The first nodes and relations in a value, in order, and how many there
/// are in all.
#[derive(Default)]
struct Things {
    nodes: Vec<NodeId>,
    relations: Vec<RelId>,
    /// The most of each.
    most: usize,
    all_nodes: usize,
    all_relations: usize,
    /// The one kind all nodes are of; none when there are several.
    kind: Option<Option<String>>,
}

impl Things {
    fn of(most: usize) -> Self {
        Self {
            most,
            ..Self::default()
        }
    }

    fn collect(&mut self, value: &Value, graph: &Graph) {
        match value {
            Value::Node(id) => self.node(*id, graph),
            Value::Relation(id) => self.relation(*id),
            Value::Path(path) => {
                path.nodes.iter().for_each(|id| self.node(*id, graph));
                path.relations.iter().for_each(|id| self.relation(*id));
            }
            Value::List(list) => list.items().iter().for_each(|v| self.collect(v, graph)),
            Value::Map(map) => map.iter().for_each(|(_, v)| self.collect(v, graph)),
            _ => {}
        }
    }

    fn node(&mut self, id: NodeId, graph: &Graph) {
        self.all_nodes += 1;
        if self.nodes.len() < self.most {
            self.nodes.push(id);
        }
        match &self.kind {
            None => self.kind = Some(Some(graph.kind_name(id).to_string())),
            Some(Some(kind)) if **kind != *graph.kind_name(id) => self.kind = Some(None),
            Some(_) => {}
        }
    }

    fn relation(&mut self, id: RelId) {
        self.all_relations += 1;
        if self.relations.len() < self.most {
            self.relations.push(id);
        }
    }

    /// `212 files` or `1 folder`, when there are more than are drawn: a cell
    /// after its row's last draws none.
    fn all(&self) -> Option<String> {
        let (many, thing) = if self.all_nodes > self.most {
            let thing = match self.kind.as_ref().and_then(Option::as_deref) {
                Some("Collection") => "folder",
                Some("Resource") => "file",
                Some(TAG) => "tag",
                _ => "node",
            };
            (self.all_nodes, thing)
        } else if self.all_relations > self.most {
            (self.all_relations, "relation")
        } else {
            return None;
        };
        Some(format!(
            "{many} {thing}{}",
            if many == 1 { "" } else { "s" }
        ))
    }
}
