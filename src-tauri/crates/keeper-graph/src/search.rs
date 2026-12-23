//! `graph.search` (JS/AD-1): what says or means some words in one domain,
//! from the device's own rows and its search index.
//!
//! **The index ranks, this module decides.** An index
//! ([`keeper_graph_api::SearchIndex`]) answers ids, scores and passages; a
//! hit is drawn only from the replica's rows as they are now, so a node or a
//! file that is gone, archived or outside the filters never shows, whatever
//! the index still holds. Without an index the names, descriptions and
//! properties answer ([`crate::find`]).
//!
//! **A hit** is a node of the map, or a live file that has none. A file with
//! a node is one hit, its node's. A filter only a node can satisfy leaves
//! the files without one out. The devices' own logs, kept in the domain's
//! reserved drive, are nobody's files and never one, and neither are the
//! graph's `Vocabulary` definitions.
//!
//! **The nearest.** What is found by its meaning alone is among the nearest
//! of all that may be shown ([`nearest`]). An index knows nothing of the
//! filters, so with one on it ranks everything that is near at all.
//!
//! **Pages** are offsets into what was ranked and is still there, the first
//! [`MOST`] of it. An index is asked for one more than that, and for more only
//! where the filters or the rows leave too few of a full ranking: so `count`
//! is how many match, and one above [`MOST`] on every page when more do than
//! are shown.

use std::collections::{HashMap, HashSet};

use keeper_files_api::rules::is_reserved_drive_key;
use keeper_files_api::MAX_DEPTH;
use keeper_graph_api::{
    near_enough, Find, GraphPlacedNodeVm, GraphSearchFileVm, GraphSearchHitVm, GraphSearchIndexVm,
    GraphSearchMode, GraphSearchPartVm, GraphSearchReason, GraphSearchVm, Search, SearchIndex,
    SearchQuestion, SearchRanked, Until, NEAREST,
};
use keeper_ports::{LinkState, Source};
use keeper_runtime_api::OpError;
use serde_json::{json, Map, Value};

use crate::find::{self, Parsed, Scope};
use crate::module::river_error;
use crate::river::{self, Reader, RiverError, ACTIVE};
use crate::ui::{Graph, ReadError};

mod asked;

pub(crate) use asked::asked;

/// The longest text searched for, in characters, once trimmed.
pub const MAX_TEXT: usize = 512;

/// The most hits of one question. A `count` above it says that there are more,
/// not how many.
pub const MOST: usize = 1_000;

/// How many times more an index is asked for when too few of a full ranking
/// are left.
const FURTHER: usize = 10;

/// Without a filter an index is asked for this many of the nearest: some are
/// gone since it read them, and some are the graph's own definitions.
const NEAREST_ASKED: usize = 2 * NEAREST;

/// How many files one statement is given.
const BATCH: usize = 500;

/// One page of `input` over `source`.
///
/// # Errors
///
/// `/text`, `/limit`, `/after` or a filter out of its bounds; an unknown
/// collection; rows not on this device; `until` came before the answer.
pub fn search(
    source: &Source,
    input: &Search,
    index: Option<&dyn SearchIndex>,
    until: Option<&Until>,
) -> Result<GraphSearchVm, OpError> {
    let text = input.text.trim();
    if !(1..=MAX_TEXT).contains(&text.chars().count()) {
        return Err(OpError::invalid_argument(
            "/text",
            format!("1 to {MAX_TEXT} characters"),
        ));
    }
    // The filters alone: which of the ranked are let through.
    let filters = find::parse(&narrowed(input, None))?.no_definitions();
    let mut answer = GraphSearchVm {
        ok: true,
        domain: source.database.clone(),
        revision: source.replica.state().rows.to_string(),
        hits: Vec::new(),
        count: 0,
        next: None,
        index: GraphSearchIndexVm::default(),
    };
    // The server refused this device, or the domain is being let go: what is
    // still held of it is not shown.
    if matches!(
        source.replica.state().link,
        LinkState::Refused | LinkState::Closed
    ) {
        return Ok(answer);
    }
    let mut question = SearchQuestion {
        text: text.to_owned(),
        mode: input.mode,
        most: MOST + 1,
        // A filter only a node can pass: the files off the map take no place.
        nodes: filters.of_nodes(),
        nearest: (!filters.of_nodes()).then_some(NEAREST_ASKED),
        until: until.cloned(),
    };
    let graph = Graph::new(source.replica.as_ref(), &source.database);
    let reader = Reader {
        graph: &graph,
        domain: &source.database,
    };
    let mut scope = None;
    let there = loop {
        let ranking =
            index.and_then(|index| index.rank(&input.target.server, &source.database, &question));
        // An index stops then and answers nothing, which is no index missing.
        if until.is_some_and(Until::over) {
            return Err(asked::too_long());
        }
        let Some(ranking) = ranking else {
            return by_name(source, input, text);
        };
        if scope.is_none() {
            scope = find::scope(&reader, &filters).map_err(river_error)?;
        }
        let all = ranking.ranked.len() < question.most;
        let there = There::of(
            &reader,
            &filters,
            scope.as_ref(),
            input.mode,
            ranking.ranked,
        )
        .map_err(river_error)?;
        if all || there.hits.len() > MOST {
            answer.index = ranking.index;
            break there;
        }
        question.most = question.most.saturating_mul(FURTHER);
    };
    let page = Page::of(&reader, &filters, scope.as_ref(), there).map_err(river_error)?;
    answer.hits = page.hits;
    answer.count = page.count;
    answer.next = page.next;
    Ok(answer)
}

/// `input`'s filters and page as `graph.find` reads them.
fn narrowed(input: &Search, text: Option<String>) -> Find {
    Find {
        target: input.target.clone(),
        text,
        collection: input.collection.clone(),
        direct: Some(false),
        kind: input.kind.clone(),
        tags: input.tags.clone(),
        priorities: input.priorities.clone(),
        incoming: Vec::new(),
        outgoing: Vec::new(),
        properties: input.properties.clone(),
        sort: None,
        limit: input.limit,
        after: input.after.clone(),
    }
}

// ── What an index ranked ──────────────────────────────────────────────────

/// A live file's row, as far as a hit needs it.
struct File {
    name: String,
    /// The active node it is of.
    node: Option<String>,
}

/// What a ranked thing is now.
enum Now {
    Node(String),
    File(String),
}

/// What of a ranking the rows still show and the filters let through, and the
/// files it was read with.
struct There {
    hits: Vec<(Now, SearchRanked)>,
    files: HashMap<String, File>,
}

impl There {
    fn of(
        reader: &Reader<'_>,
        filters: &Parsed,
        scope: Option<&Scope>,
        mode: GraphSearchMode,
        ranked: Vec<SearchRanked>,
    ) -> Result<Self, RiverError> {
        let entries: Vec<String> = ranked.iter().filter_map(|r| r.entry.clone()).collect();
        let files = files(reader, &entries)?;
        let hits = nearest(there(reader, filters, scope, ranked, &files)?, mode);
        Ok(Self { hits, files })
    }
}

struct Page {
    hits: Vec<GraphSearchHitVm>,
    count: u32,
    next: Option<String>,
}

impl Page {
    fn of(
        reader: &Reader<'_>,
        filters: &Parsed,
        scope: Option<&Scope>,
        there: There,
    ) -> Result<Self, RiverError> {
        let There {
            mut hits,
            mut files,
        } = there;
        let count = river::len(hits.len().min(MOST + 1));
        hits.truncate(MOST);
        let end = filters.offset.saturating_add(filters.limit);
        let more = hits.len() > end;
        let page: Vec<(Now, SearchRanked)> = hits
            .into_iter()
            .skip(filters.offset)
            .take(filters.limit)
            .collect();
        let (mut nodes, mut entries) = (Vec::new(), Vec::new());
        for (now, _) in &page {
            match now {
                Now::Node(id) => nodes.push(id.clone()),
                Now::File(id) => entries.push(id.clone()),
            }
        }
        let mut placed = find::placed(reader, filters, scope, &nodes)?;
        let mut folders = folders(reader, &entries)?;
        // Read a moment after the ranked were: what went meanwhile is left
        // out here too.
        let hits = page
            .into_iter()
            .filter_map(|(now, ranked)| match now {
                Now::Node(id) => placed.remove(&id).map(|placed| of_node(placed, ranked)),
                Now::File(id) => {
                    let (file, folder) = (files.remove(&id)?, folders.remove(&id)?);
                    Some(of_file(reader.domain, id, file.name, folder, ranked))
                }
            })
            .collect();
        Ok(Self {
            hits,
            count,
            next: more.then(|| end.to_string()),
        })
    }
}

/// What of `ranked` the rows still show and the filters let through, once
/// each, in its order.
fn there(
    reader: &Reader<'_>,
    filters: &Parsed,
    scope: Option<&Scope>,
    ranked: Vec<SearchRanked>,
    files: &HashMap<String, File>,
) -> Result<Vec<(Now, SearchRanked)>, RiverError> {
    // The index may be a moment behind: a file it knows alone may have got a
    // node since.
    let nodes: HashSet<&String> = ranked
        .iter()
        .filter_map(|ranked| ranked.node.as_ref())
        .chain(files.values().filter_map(|file| file.node.as_ref()))
        .collect();
    let nodes: Vec<String> = nodes.into_iter().cloned().collect();
    let through = find::among(reader, filters, scope, &nodes)?;
    let mut seen: HashSet<String> = HashSet::with_capacity(ranked.len());
    let mut there = Vec::with_capacity(ranked.len());
    for mut ranked in ranked {
        let file = ranked.entry.as_ref().and_then(|entry| files.get(entry));
        // It was found by a file that is gone, and may be shown by its words:
        // nothing of it is, until the index has read the node again.
        if ranked.entry.is_some() && file.is_none() {
            continue;
        }
        // The same words of a node that is gone; its file is still there.
        if ranked.node.as_ref().is_some_and(|id| !through.contains(id)) {
            ranked.passage.clear();
        }
        let of = file.and_then(|file| file.node.as_ref());
        let node = ranked
            .node
            .iter()
            .chain(of)
            .find(|id| through.contains(*id));
        let now = match (node, &ranked.entry) {
            (Some(node), _) => Now::Node(node.clone()),
            (None, Some(entry)) if file.is_some() && of.is_none() && !filters.of_nodes() => {
                Now::File(entry.clone())
            }
            _ => continue,
        };
        let (Now::Node(id) | Now::File(id)) = &now;
        if seen.insert(id.clone()) {
            there.push((now, ranked));
        }
    }
    Ok(there)
}

/// `there` without what was ranked for its meaning alone and is not among the
/// nearest of it: a folder's five are listed whatever is nearer elsewhere.
fn nearest(mut there: Vec<(Now, SearchRanked)>, mode: GraphSearchMode) -> Vec<(Now, SearchRanked)> {
    let near = there.iter().filter_map(|(_, ranked)| ranked.near);
    let enough = near_enough(near.map(|near| near.millionths).collect(), NEAREST, mode);
    there.retain(|(_, ranked)| {
        ranked
            .near
            .is_none_or(|near| !near.alone || near.millionths >= enough)
    });
    there
}

/// The rows of `sql` for each batch of `ids`, given after the domain as one
/// JSON array. A replica with a graph alone has no files.
fn rows_of(
    reader: &Reader<'_>,
    sql: &str,
    ids: &[String],
) -> Result<Vec<Map<String, Value>>, RiverError> {
    let mut rows = Vec::new();
    for part in ids.chunks(BATCH) {
        let ids = json!(part).to_string();
        match reader.query(sql, &[json!(reader.domain), json!(ids)]) {
            Ok(found) => rows.extend(found),
            Err(ReadError::NotHere) => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(rows)
}

/// Those of `entries` that are live files.
fn files(reader: &Reader<'_>, entries: &[String]) -> Result<HashMap<String, File>, RiverError> {
    let sql = format!(
        "SELECT f.id AS id, f.name AS name, f.drive_key AS drive, \
           (SELECT n.id FROM kg_file_refs r JOIN kg_nodes n ON n.graph = r.graph \
              AND n.id = r.node_id WHERE r.graph = f.domain AND r.entry_id = f.id \
              AND {ACTIVE} LIMIT 1) AS node \
         FROM files_entries f WHERE f.domain = ?1 AND f.kind = 'file' \
         AND f.lifecycle = 'live' AND f.id IN (SELECT value FROM json_each(?2))"
    );
    let rows = rows_of(reader, &sql, entries)?;
    let file = |row: &Map<String, Value>| {
        if is_reserved_drive_key(row.get("drive")?.as_str()?) {
            return None;
        }
        let name = river::text(row, "name")?;
        let node = river::text(row, "node");
        Some((river::text(row, "id")?, File { name, node }))
    };
    Ok(rows.iter().filter_map(file).collect())
}

/// The folders above each of `entries`, from its drive's root (which has no
/// name in a path), joined by `/`. An entry whose folders are not all here is
/// left out: no path leads to it.
fn folders(reader: &Reader<'_>, entries: &[String]) -> Result<HashMap<String, String>, RiverError> {
    // A drive's root is its own parent.
    let sql = format!(
        "WITH RECURSIVE above (entry, id, parent, name, depth) AS ( \
           SELECT f.id, p.id, p.parent_id, p.name, 0 FROM files_entries f \
             JOIN files_entries p ON p.id = f.parent_id AND p.domain = f.domain \
             WHERE f.domain = ?1 AND f.id IN (SELECT value FROM json_each(?2)) \
           UNION ALL \
           SELECT a.entry, p.id, p.parent_id, p.name, a.depth + 1 FROM above a \
             JOIN files_entries p ON p.id = a.parent \
             WHERE a.id <> a.parent AND a.depth < {MAX_DEPTH}) \
         SELECT entry, name, id = parent AS root FROM above ORDER BY entry, depth DESC"
    );
    let mut paths: HashMap<String, String> = HashMap::new();
    for row in rows_of(reader, &sql, entries)? {
        let (Some(entry), Some(name)) = (river::text(&row, "entry"), river::text(&row, "name"))
        else {
            continue;
        };
        if row.get("root").and_then(Value::as_i64) == Some(1) {
            paths.insert(entry, String::new());
        } else if let Some(path) = paths.get_mut(&entry) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(&name);
        }
    }
    Ok(paths)
}

// ── Hits ──────────────────────────────────────────────────────────────────

/// `parts` where together they are `title`, else `title` with nothing
/// marked: it was changed since the index read it.
fn title(parts: Vec<GraphSearchPartVm>, title: &str) -> Vec<GraphSearchPartVm> {
    let said: usize = parts.iter().map(|part| part.text.len()).sum();
    let mut rest = title;
    let same = said == title.len()
        && parts.iter().all(|part| {
            let after = rest.strip_prefix(part.text.as_str());
            rest = after.unwrap_or_default();
            after.is_some()
        });
    if same && !parts.is_empty() {
        return parts;
    }
    vec![part(title, false)]
}

fn part(text: &str, hit: bool) -> GraphSearchPartVm {
    GraphSearchPartVm {
        text: text.to_owned(),
        hit,
    }
}

fn of_node(placed: GraphPlacedNodeVm, ranked: SearchRanked) -> GraphSearchHitVm {
    GraphSearchHitVm {
        title: title(ranked.title, &placed.node.title),
        placed: Some(placed),
        file: None,
        score: ranked.score,
        reasons: ranked.reasons,
        passage: ranked.passage,
    }
}

fn of_file(
    domain: &str,
    entry: String,
    name: String,
    folder: String,
    ranked: SearchRanked,
) -> GraphSearchHitVm {
    let path = match folder.as_str() {
        "" => name.clone(),
        folder => format!("{folder}/{name}"),
    };
    GraphSearchHitVm {
        title: title(ranked.title, &name),
        placed: None,
        file: Some(GraphSearchFileVm {
            link: keeper_link_api::path_link(domain, &path),
            entry,
            name,
            folder,
        }),
        score: ranked.score,
        reasons: ranked.reasons,
        passage: ranked.passage,
    }
}

// ── Without an index ──────────────────────────────────────────────────────

/// One page of what `graph.find` finds: `text` as one piece in a title, a
/// description or a property.
fn by_name(source: &Source, input: &Search, text: &str) -> Result<GraphSearchVm, OpError> {
    let text: String = text.chars().take(find::MAX_TEXT).collect();
    let asked = find::parse(&narrowed(input, Some(text.clone())))?.no_definitions();
    let page = find::find(source, &asked).map_err(river_error)?;
    let hits = page
        .groups
        .into_iter()
        .flat_map(|group| {
            let (collection, path) = (group.collection, group.path);
            group.hits.into_iter().map(move |hit| GraphPlacedNodeVm {
                node: hit.node,
                incoming: hit.incoming,
                file_extension: hit.file_extension,
                collection: collection.clone(),
                path: path.clone(),
            })
        })
        .map(|placed| {
            let title = marked(&placed.node.title, text.trim());
            let named = title.iter().any(|part| part.hit);
            GraphSearchHitVm {
                title,
                placed: Some(placed),
                file: None,
                score: 0,
                reasons: vec![match named {
                    true => GraphSearchReason::Name,
                    false => GraphSearchReason::Words,
                }],
                passage: Vec::new(),
            }
        })
        .collect();
    Ok(GraphSearchVm {
        ok: true,
        domain: page.domain,
        revision: page.revision,
        hits,
        count: page.count,
        next: page.next,
        index: GraphSearchIndexVm::default(),
    })
}

/// `title` cut where it has `text`, found as SQLite's `LIKE` finds it: the
/// case of ASCII letters aside.
fn marked(title: &str, text: &str) -> Vec<GraphSearchPartVm> {
    // Lowering ASCII moves no byte, so places in one are places in the other.
    let (low, text) = (title.to_ascii_lowercase(), text.to_ascii_lowercase());
    let mut parts = Vec::new();
    let mut from = 0;
    for (at, found) in low.match_indices(&text) {
        if at > from {
            parts.push(part(&title[from..at], false));
        }
        from = at + found.len();
        parts.push(part(&title[at..from], true));
    }
    if from < title.len() || parts.is_empty() {
        parts.push(part(&title[from..], false));
    }
    parts
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
