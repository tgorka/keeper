//! `graph.notes` and `set_fields`: a note's title, description, tags and dates
//! as its node says them, for the index of a person's notes, and the one
//! change that writes them (graph-modules E06 S3).
//!
//! **Which files.** The live Markdown files in one folder of a drive and below
//! it, by the manifest's rows of this replica, whether they have a node or not:
//! the entry's id is what follows a file through its moves.
//!
//! **As set.** The node is shown with every edit of this device that waits to
//! sync laid over it, and one that only such an edit makes is there already.
//!
//! **Asked again and again.** The answer names a `mark` of what the rows and the
//! queue are ([`Mark`]). A caller that holds it is told so without a file being
//! read, and while the replica stood still without a row being counted.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use keeper_graph_api::{GraphNoteNodeVm, GraphNoteVm, GraphNotesVm, Notes};
use keeper_ports::Source;
use serde_json::{json, Map, Value};

use super::entry_edits::{content_of, UNCHANGED};
use super::{
    current, editable, normalise, placeholders, quoted, text, update, Graph, NodeRow, Overlay,
    ReadError, CHUNK, EXTRA,
};
use crate::protocol::change::ChangeOp;
use crate::protocol::{file_ref, locator};
use crate::river::{self, RiverError};

/// The most files one page names.
pub(crate) const MOST: u32 = 2_000;
/// The deepest folder walked.
const DEEPEST: u32 = 64;
/// As `watch`'s sums: no overflow, whatever the domain holds.
const MODULUS: i64 = 1_000_000_007;

/// The folder `?2`, those below it, and a page of the Markdown files in them.
/// A link of the tree that leads back is not followed past [`DEEPEST`].
const FILES: &str = "WITH RECURSIVE below (id, path, depth) AS ( \
       SELECT id, '', 0 FROM files_entries \
         WHERE domain = ?1 AND id = ?2 AND kind = 'dir' AND lifecycle = 'live' \
       UNION ALL \
       SELECT f.id, b.path || f.name || '/', b.depth + 1 FROM below b \
         JOIN files_entries f ON f.parent_id = b.id \
         WHERE f.domain = ?1 AND f.kind = 'dir' AND f.lifecycle = 'live' \
         AND f.id <> f.parent_id AND b.depth < ?5) \
     SELECT f.id AS id, b.path || f.name AS path, f.content_id AS content_id, \
       f.mtime_ms AS mtime_ms, f.updated_event_id AS event, f.author_actor AS actor, \
       f.author_client AS client, r.node_id AS node \
     FROM below b JOIN files_entries f ON f.parent_id = b.id \
     LEFT JOIN kg_file_refs r ON r.entry_id = f.id AND r.graph = f.domain \
     WHERE f.kind = 'file' AND f.lifecycle = 'live' AND lower(substr(f.name, -3)) = '.md' \
       AND f.id > ?3 \
     GROUP BY f.id ORDER BY f.id LIMIT ?4";

/// `graph.notes`: one page of what the map says of a folder's Markdown files.
pub(crate) fn notes(
    source: &Source,
    state: &Path,
    server: &str,
    input: &Notes,
) -> Result<GraphNotesVm, RiverError> {
    let graph = Graph::new(source.replica.as_ref(), &source.database);
    let overlay = river::overlay(&graph, source, state, server);
    read(&graph, &overlay, source, input).map_err(|error| match error {
        ReadError::NotHere => RiverError::NotHere,
        ReadError::Replica(detail) => RiverError::Replica(detail),
    })
}

fn read(
    graph: &Graph<'_>,
    overlay: &Overlay,
    source: &Source,
    input: &Notes,
) -> Result<GraphNotesVm, ReadError> {
    let (mark, unchanged) = Mark::of(graph, overlay, source, input)?;
    let mut answer = GraphNotesVm {
        ok: true,
        unchanged,
        mark: mark.to_string(),
        placed: false,
        notes: Vec::new(),
        next: None,
    };
    let Some(folders) = graph.folders(&input.drive, &input.folder)? else {
        return Ok(answer);
    };
    answer.placed = graph.on_the_map(&folders)?;
    let Some(folder) = folders.last().filter(|_| !answer.unchanged) else {
        return Ok(answer);
    };
    let rows = graph.query(
        FILES,
        &[
            json!(graph.domain),
            json!(folder),
            json!(input.after.as_deref().unwrap_or_default()),
            json!(input.limit + 1),
            json!(DEEPEST),
        ],
    )?;
    let more = rows.len() > input.limit as usize;
    let page = &rows[..rows.len().min(input.limit as usize)];
    let ids: Vec<String> = page.iter().filter_map(|row| text(row, "node")).collect();
    let nodes = graph.nodes(&ids)?;
    let tags = graph.tags_among(&ids)?;
    // Those only an edit waiting to sync makes, by the file each names.
    let made: HashMap<String, NodeRow> = overlay
        .created_nodes()
        .into_iter()
        .filter_map(|node| Some((named(&node)?, node)))
        .collect();
    for row in page {
        let (Some(entry), Some(path)) = (text(row, "id"), text(row, "path")) else {
            continue;
        };
        let accepted = text(row, "node").and_then(|id| nodes.get(&id));
        let node = accepted
            .filter(|node| node.active() && node.merged_into.is_none())
            .or_else(|| {
                made.get(&file_ref::text(graph.domain, &entry))
                    .filter(|_| accepted.is_none())
            })
            .filter(|node| !overlay.archiving(&node.id));
        answer.notes.push(GraphNoteVm {
            path,
            content: text(row, "content_id"),
            changed_ms: row
                .get("mtime_ms")
                .and_then(Value::as_i64)
                .or_else(|| written_at(&text(row, "event")?)),
            here: text(row, "actor").as_deref() == Some(source.actor.as_str())
                && text(row, "client").as_deref() == Some(source.client.as_str()),
            node: node.map(|node| said(overlay, node.clone(), tags.get(&node.id))),
            entry,
        });
    }
    answer.next = answer
        .notes
        .last()
        .filter(|_| more)
        .map(|note| note.entry.clone());
    Ok(answer)
}

/// The time in an event's id, a ULID.
pub(crate) fn written_at(event: &str) -> Option<i64> {
    let id = ulid::Ulid::from_string(event).ok()?;
    i64::try_from(id.timestamp_ms()).ok()
}

/// The file `node` stands for, as a locator names it.
fn named(node: &NodeRow) -> Option<String> {
    let envelope = node.properties.get(locator::MEMBER)?;
    Some(envelope.get("locator")?.as_str()?.to_owned())
}

/// What `node`, whose tags are `tags`, says with this device's edits over it.
fn said(overlay: &Overlay, node: NodeRow, tags: Option<&BTreeSet<String>>) -> GraphNoteNodeVm {
    let mut tags = tags.cloned().unwrap_or_default();
    let waiting = overlay.waits_for(&node.id);
    let node = overlay.shown_as(node, &mut tags);
    let extra = match node.properties.get(EXTRA) {
        Some(Value::Object(extra)) => extra.clone(),
        _ => Map::new(),
    };
    let keeper = extra.get("keeper").and_then(Value::as_object);
    let of = |key: &str| Some(keeper?.get(key)?.as_str()?.to_owned());
    GraphNoteNodeVm {
        id: node.id,
        title: node.title,
        description: node.description,
        tags: tags.into_iter().collect(),
        created: node
            .properties
            .get(keeper_graph_protocol::okf::CREATED_AT)
            .filter(|v| keeper_graph_protocol::okf::admits_timestamp(v))
            .and_then(Value::as_str)
            .or_else(|| extra.get("created").and_then(Value::as_str))
            .map(str::to_owned),
        waiting,
        captured: keeper.is_some_and(|keeper| keeper.get("capture") == Some(&json!(true))),
        from_template: of("from_template"),
        from_template_id: of("from_template_id"),
    }
}

/// What stands for everything an answer is read from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mark {
    /// This run's replica when it was read: its rows did not move while it says
    /// the same.
    at: String,
    /// The folder asked about, and the edits that wait.
    asked: String,
    /// The domain's rows, by counts and sums that every change moves.
    rows: String,
}

impl std::fmt::Display for Mark {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} {}", self.at, self.asked, self.rows)
    }
}

impl Mark {
    fn parse(mark: &str) -> Option<Self> {
        let mut parts = mark.split(' ').map(str::to_owned);
        let read = Self {
            at: parts.next()?,
            asked: parts.next()?,
            rows: parts.next()?,
        };
        parts.next().is_none().then_some(read)
    }

    /// How things stand now, and whether that is what the caller holds.
    fn of(
        graph: &Graph<'_>,
        overlay: &Overlay,
        source: &Source,
        input: &Notes,
    ) -> Result<(Self, bool), ReadError> {
        // Read first: what moves from here on is another state. When the replica
        // tracks per-table generations cleanly, unrelated table writes (messages,
        // sessions, logs, settings) keep `at` unchanged and return immediately
        // with zero SQL queries.
        let at = match source.replica.graph_table_generations() {
            Some((kg, files)) => format!("{}.g.{kg}.{files}", *RUN),
            None => format!("{}.r.{}", *RUN, source.replica.state().rows),
        };
        let waiting = overlay.pending.iter();
        let waiting: Vec<String> = waiting
            .map(|p| format!("{}={}", p.intent.request_id, p.intent.state.as_str()))
            .collect();
        let asked = content_of(&json!([input.drive, input.folder, waiting]).to_string());
        let known = input.known.as_deref().and_then(Self::parse);
        let known = known.filter(|known| known.asked == asked);
        if let Some(known) = known.as_ref().filter(|known| known.at == at) {
            return Ok((known.clone(), true));
        }
        let (graphs, _) = crate::watch::signature(source)
            .map_err(|unread| ReadError::Replica(unread.to_string()))?;
        let drive_key = format!("{}/{}", graph.domain, input.drive);
        let files = format!(
            "SELECT count(*) AS n, SUM(CAST(revision AS INTEGER) % {MODULUS}) AS r, \
             SUM(lifecycle = 'live') AS l FROM files_entries \
             WHERE domain = ?1 AND drive_key = ?2"
        );
        let files = graph.query(&files, &[json!(graph.domain), json!(drive_key)])?;
        let rows = content_of(&json!([graphs, files]).to_string());
        let unchanged = known.is_some_and(|known| known.rows == rows);
        Ok((Self { at, asked, rows }, unchanged))
    }
}

/// This run of keeper: a replica counts its rows' moves from its opening.
static RUN: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| ulid::Ulid::new().to_string());

impl Overlay {
    /// Whether an edit of node `id` waits to sync.
    fn waits_for(&self, id: &str) -> bool {
        self.pending
            .iter()
            .any(|p| super::waiting(p.intent.state) && p.moves.named.contains(id))
    }
}

impl Graph<'_> {
    /// The folders on the way to `path` in `drive`, the drive's own first;
    /// `None` where this device has no such folder.
    fn folders(&self, drive: &str, path: &str) -> Result<Option<Vec<String>>, ReadError> {
        let head = self.query(
            "SELECT drives FROM files_head WHERE id = ?1",
            &[json!(self.domain)],
        )?;
        let drives = match head.first().and_then(|row| row.get("drives")) {
            Some(Value::String(drives)) => serde_json::from_str(drives).unwrap_or_default(),
            Some(drives) => drives.clone(),
            None => Value::Null,
        };
        let root = drives
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .find(|held| text(held, "name").as_deref() == Some(drive))
            .and_then(|held| text(held, "root_id"));
        let Some(root) = root else {
            return Ok(None);
        };
        let mut way = vec![root.clone()];
        let mut at = root;
        for name in path.split('/').filter(|name| !name.is_empty()) {
            let found = self.query(
                "SELECT id FROM files_entries WHERE parent_id = ?1 AND name = ?2 AND domain = ?3 \
                 AND kind = 'dir' AND lifecycle = 'live' AND id <> ?1 LIMIT 1",
                &[json!(at), json!(name), json!(self.domain)],
            )?;
            match found.first().and_then(|row| text(row, "id")) {
                Some(id) => at = id,
                None => return Ok(None),
            }
            way.push(at.clone());
        }
        Ok(Some(way))
    }

    /// Whether one of `folders` has an active node: a file below it is then
    /// placed there, and the folders between with it.
    fn on_the_map(&self, folders: &[String]) -> Result<bool, ReadError> {
        for folder in folders.iter().rev() {
            let node = self.node_of_entry(folder)?;
            let node = node.map(|id| self.node(&id)).transpose()?.flatten();
            if node.is_some_and(|node| node.active()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The canonical texts of the tags of each of `ids`.
    pub(super) fn tags_among(
        &self,
        ids: &[String],
    ) -> Result<BTreeMap<String, BTreeSet<String>>, ReadError> {
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for some in ids.chunks(CHUNK) {
            let sql = format!(
                "SELECT nt.node_id AS node, t.text AS text FROM kg_node_tags nt \
                 JOIN kg_tags t ON t.id = nt.tag_id WHERE nt.graph = ?1 AND nt.node_id IN ({})",
                placeholders(some.len())
            );
            let mut params = vec![json!(self.domain)];
            params.extend(some.iter().map(|id| json!(id)));
            for row in self.query(&sql, &params)? {
                if let (Some(node), Some(tag)) = (text(&row, "node"), text(&row, "text")) {
                    out.entry(node).or_default().insert(tag);
                }
            }
        }
        Ok(out)
    }
}

/// What `set_fields` asks of a document's node.
pub(super) struct Fields<'a> {
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    pub add: &'a [String],
    pub remove: &'a [String],
}

/// `node_id` with the fields a person gave it: one update for its title and
/// description, and one operation for each tag that comes or goes.
pub(super) fn set(
    graph: &Graph<'_>,
    overlay: &Overlay,
    node_id: &str,
    fields: &Fields<'_>,
) -> Result<(Vec<ChangeOp>, String), String> {
    let now = current(graph, overlay, node_id)?;
    editable(&now)?;
    let held = graph.tags_of(node_id).map_err(|e| e.sentence())?;
    let mut tags: BTreeSet<String> = held.into_iter().map(|(text, _)| text).collect();
    // As the person sees it, since this joins the edits that wait.
    let shown = overlay.waited(now.node.clone(), &mut tags);
    let mut said = Vec::new();
    let mut op = update(&now);
    let ChangeOp::UpdateNode { set, .. } = &mut op else {
        return Err(UNCHANGED.to_owned());
    };
    if let Some(title) = fields.title.map(str::trim) {
        if title.is_empty() {
            return Err("A note needs a title.".to_owned());
        }
        if title != shown.title {
            set.title = Some(title.to_owned());
            said.push(format!("Rename to {}", quoted(title)));
        }
    }
    if let Some(typed) = fields.description.map(str::trim) {
        let description = (!typed.is_empty()).then(|| typed.to_owned());
        if description != shown.description {
            said.push(match description {
                Some(_) => "Change the description".to_owned(),
                None => "Clear the description".to_owned(),
            });
            set.description = Some(description);
        }
    }
    let canonical = |tag: &String| {
        normalise(tag).ok_or_else(|| "Not a tag: it needs a letter or a digit.".to_owned())
    };
    let add: BTreeSet<String> = fields.add.iter().map(canonical).collect::<Result<_, _>>()?;
    let remove: BTreeSet<String> = fields
        .remove
        .iter()
        .map(canonical)
        .collect::<Result<_, _>>()?;
    let mut tagged = Vec::new();
    let revision = Some(now.revision.clone());
    for tag in add.difference(&tags) {
        said.push(format!("Add the tag {}", quoted(tag)));
        tagged.push(ChangeOp::AddTag {
            node_id: node_id.to_owned(),
            tag: tag.clone(),
            expected_revision: revision.clone(),
        });
    }
    for tag in remove.intersection(&tags).filter(|tag| !add.contains(*tag)) {
        said.push(format!("Remove the tag {}", quoted(tag)));
        tagged.push(ChangeOp::RemoveTag {
            node_id: node_id.to_owned(),
            tag: tag.clone(),
            expected_revision: revision.clone(),
        });
    }
    if said.is_empty() {
        return Err(UNCHANGED.to_owned());
    }
    let mut ops = Vec::new();
    if set.title.is_some() || set.description.is_some() {
        ops.push(op);
    }
    ops.extend(tagged);
    Ok((ops, said.join("; ")))
}

#[cfg(test)]
#[path = "notes_tests.rs"]
pub(crate) mod tests;
