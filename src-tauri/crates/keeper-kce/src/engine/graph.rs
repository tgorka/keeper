//! Bounded induced subgraphs. Traversal, filters and counts only see the pinned slice.
use anyhow::{ensure, Context, Result};
use rusqlite::{params, params_from_iter, Connection};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};
use unicase::UniCase;
use unicode_normalization::UnicodeNormalization;

use super::{
    decimal, digest, result,
    rules::{self, Places, Stand},
    ulid, Snapshot, Window, DENIED,
};

const PAGE: usize = 24;
/// The most a slice of the graph weighs, and so the most a page of it does
/// with the rules beside it.
const SLICE: usize = 128 * 1024;

#[derive(Clone)]
pub(super) struct Grant {
    ids: Vec<String>,
    anchor: Option<String>,
    fingerprint: String,
}

#[derive(Serialize)]
struct Node {
    id: String,
    kind: String,
    title: String,
    description: Option<String>,
    tags: Vec<String>,
    revision: String,
}

#[derive(Serialize)]
struct Edge {
    id: String,
    from_id: String,
    to_id: String,
    #[serde(rename = "type")]
    relation: String,
    revision: String,
}

#[derive(Default, Serialize)]
struct Slice {
    nodes: BTreeMap<String, Node>,
    edges: Vec<Edge>,
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(",")
}

fn folded(s: &str) -> String {
    UniCase::new(s.nfc().collect::<String>()).to_folded_case()
}

fn select(
    db: &Connection,
    root: Option<&str>,
    title: Option<&str>,
    offset: usize,
) -> Result<(Vec<String>, bool)> {
    let mut ids: Vec<String> = if let Some(root) = root {
        db.prepare(
            "SELECT to_id AS id FROM edges WHERE from_id=?1 AND to_id<>?1
            UNION SELECT from_id FROM edges WHERE to_id=?1 AND from_id<>?1
            ORDER BY id LIMIT ?2 OFFSET ?3",
        )?
        .query_map(params![root, (PAGE + 1) as i64, offset as i64], |r| {
            r.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?
    } else if let Some(title) = title {
        let needle = folded(title.trim());
        let mut stmt = db.prepare(
            "SELECT n.id,n.title,f.title FROM nodes n
            LEFT JOIN files f ON f.node_id=n.id ORDER BY n.id",
        )?;
        let mut rows = stmt.query([])?;
        let mut last = String::new();
        let mut skip = offset;
        let mut matches = Vec::new();
        while let Some(row) = rows.next()? {
            let id = row.get_ref(0)?.as_str()?;
            if last != id
                && (folded(row.get_ref(1)?.as_str()?).contains(&needle)
                    || row
                        .get_ref(2)?
                        .as_str_or_null()?
                        .is_some_and(|s| folded(s).contains(&needle)))
            {
                last = id.to_owned();
                if skip > 0 {
                    skip -= 1;
                } else {
                    matches.push(last.clone());
                    if matches.len() > PAGE {
                        break;
                    }
                }
            }
        }
        matches
    } else {
        db.prepare("SELECT id FROM nodes WHERE kind='Collection' ORDER BY id LIMIT ? OFFSET ?")?
            .query_map(params![(PAGE + 1) as i64, offset as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    let more = ids.len() > PAGE;
    ids.truncate(PAGE);
    if let Some(root) = root {
        ids.push(root.to_owned());
    } else if !ids.is_empty() {
        let slots = placeholders(ids.len());
        let sql = format!(
            "SELECT DISTINCT n.id FROM nodes n JOIN edges e ON e.from_id=n.id
            WHERE n.kind='Collection' AND e.type='contains' AND e.to_id IN ({slots})
            AND n.id NOT IN ({slots}) ORDER BY n.id LIMIT 32"
        );
        let parents = db
            .prepare(&sql)?
            .query_map(params_from_iter(ids.iter().chain(&ids)), |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        ids.extend(parents);
    }
    ids.sort_unstable();
    Ok((ids, more))
}

impl Slice {
    fn load(db: &Connection, ids: &[String], anchor: Option<&str>) -> Result<Self> {
        let mut slice = Self::default();
        if ids.is_empty() {
            return Ok(slice);
        }
        let slots = placeholders(ids.len());
        let mut stmt = db.prepare(&format!(
            "SELECT id,kind,title,revision,tags
            FROM nodes WHERE id IN ({slots}) ORDER BY id"
        ))?;
        let mut rows = stmt.query(params_from_iter(ids))?;
        while let Some(r) = rows.next()? {
            let node = Node {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                description: None,
                revision: r.get(3)?,
                tags: serde_json::from_str(r.get_ref(4)?.as_str()?)?,
            };
            ensure!(
                ulid(&node.id)
                    && !node.kind.is_empty()
                    && node.kind != "Tag"
                    && !node.title.is_empty()
                    && decimal(&node.revision)
                    && node.tags.iter().all(|tag| !tag.is_empty()),
                DENIED
            );
            slice.nodes.insert(node.id.clone(), node);
        }
        ensure!(slice.nodes.keys().eq(ids.iter()), DENIED);
        let sql = format!(
            "SELECT id,from_id,to_id,type,revision FROM edges
            WHERE from_id IN ({slots}) AND to_id IN ({slots})
            ORDER BY (from_id=? OR to_id=?) DESC,id LIMIT 128"
        );
        let mut stmt = db.prepare(&sql)?;
        let params = ids
            .iter()
            .chain(ids)
            .map(|id| Some(id.as_str()))
            .chain([anchor, anchor]);
        let mut rows = stmt.query(params_from_iter(params))?;
        while let Some(r) = rows.next()? {
            let edge = Edge {
                id: r.get(0)?,
                from_id: r.get(1)?,
                to_id: r.get(2)?,
                relation: r.get(3)?,
                revision: r.get(4)?,
            };
            ensure!(
                ulid(&edge.id)
                    && !edge.relation.is_empty()
                    && edge.relation != "HAS_TAG"
                    && decimal(&edge.revision)
                    && slice.nodes.contains_key(&edge.from_id)
                    && slice.nodes.contains_key(&edge.to_id),
                DENIED
            );
            slice.edges.push(edge);
        }
        slice.edges.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        ensure!(
            slice.edges.windows(2).all(|pair| pair[0].id != pair[1].id),
            DENIED
        );
        Ok(slice)
    }

    fn fingerprint(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(bytes.len() <= SLICE, DENIED);
        Ok(digest(bytes))
    }

    fn traversal<'a>(&'a self, args: &'a Value) -> Result<Vec<&'a str>> {
        let Some(root) = args["root"].as_str() else {
            return Ok(self
                .nodes
                .values()
                .filter(|n| n.kind == "Collection")
                .map(|n| n.id.as_str())
                .collect());
        };
        ensure!(self.nodes.contains_key(root), DENIED);
        let mut ordered = vec![root];
        for _ in 0..args["depth"].as_u64().unwrap_or(1) {
            let mut next = BTreeSet::new();
            for edge in &self.edges {
                let (a, b) = (edge.from_id.as_str(), edge.to_id.as_str());
                if ordered.contains(&a) != ordered.contains(&b) {
                    next.insert(if ordered.contains(&a) { b } else { a });
                }
            }
            ordered.extend(next);
        }
        Ok(ordered)
    }

    fn related(&self, args: &Value) -> Result<Vec<Value>> {
        let root = args["root"].as_str().context(DENIED)?;
        let relation = args["relation"].as_str().context(DENIED)?;
        let kind = args["kind"].as_str();
        ensure!(self.nodes.contains_key(root), DENIED);
        ensure!(
            matches!(relation, "contains" | "guidance_scope" | "sources")
                || self.edges.iter().any(|e| e.relation == relation),
            DENIED
        );
        if let Some(kind) = kind {
            ensure!(
                matches!(
                    kind,
                    "Concept" | "Collection" | "Resource" | "Guidance" | "Vocabulary"
                ) || self.nodes.values().any(|n| n.kind == kind),
                DENIED
            );
        }
        let tag = args["tag"].as_str().map(|s| {
            s.trim()
                .trim_start_matches('#')
                .split('/')
                .map(|p| {
                    p.split_whitespace()
                        .collect::<Vec<_>>()
                        .join("-")
                        .to_lowercase()
                })
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join("/")
        });
        if let Some(tag) = &tag {
            ensure!(tag.contains(char::is_alphanumeric), DENIED);
        }
        let mut rows = Vec::new();
        for edge in &self.edges {
            let (source, other) = if args["direction"] == "out" {
                (&edge.from_id, &edge.to_id)
            } else {
                (&edge.to_id, &edge.from_id)
            };
            if source != root || edge.relation != relation {
                continue;
            }
            let node = &self.nodes[other];
            if kind.is_some_and(|k| node.kind != k)
                || tag.as_ref().is_some_and(|t| !node.tags.contains(t))
            {
                continue;
            }
            rows.push(
                json!({"edge_id":edge.id,"from_id":edge.from_id,"to_id":edge.to_id,
                "relation":relation,"direction":args["direction"],"edge_revision":edge.revision,
                "node_id":other,"node_revision":node.revision}),
            );
        }
        Ok(rows)
    }
}

// Bind the request's effective defaults and page boundary to this private window.
// Focus and a rooted map share traversal and paging semantics.
fn page(
    snapshot: &Snapshot,
    window: &Window,
    args: &Value,
    count: usize,
) -> Result<(Range<usize>, Value)> {
    let mut spec: BTreeMap<&str, Value> = args
        .as_object()
        .context(DENIED)?
        .iter()
        .filter(|(key, _)| {
            !matches!(
                key.as_str(),
                "continuation" | "select" | "offset" | "revision"
            )
        })
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    let limit = args["limit"].as_u64().unwrap_or(16) as usize;
    spec.insert("limit", json!(limit));
    if !spec.contains_key("template") {
        spec.entry("depth")
            .or_insert(json!(usize::from(args.get("root").is_some())));
    }
    let fingerprint = digest(serde_json::to_vec(&(&window.graph_revision, spec))?);
    let token = |index: usize| {
        let mut h = Sha256::new();
        h.update(fingerprint.as_bytes());
        h.update((index as u64).to_be_bytes());
        h.update(window.revision.as_bytes());
        hex::encode(h.finalize())
    };
    let start = match args["continuation"].as_str() {
        Some(cursor) => (limit..count)
            .step_by(limit)
            .find(|&i| token(i) == cursor)
            .context(DENIED)?,
        None => 0,
    };
    let end = count.min(start + limit);
    Ok((
        start..end,
        json!({"domain":snapshot.domain,"revision":window.graph_revision,
        "scope":"authorized","coverage":if end<count {"partial"} else {"complete"},
        "continuation":(end<count).then(||token(end))}),
    ))
}

pub(super) fn call(
    at @ (db, _): (&Connection, &dyn Places),
    snapshot: &Snapshot,
    window: &mut Window,
    name: &str,
    args: &Value,
) -> Result<Value> {
    let (slice, more) = if let Some(grant) = &window.graph {
        let slice = Slice::load(db, &grant.ids, grant.anchor.as_deref())?;
        ensure!(slice.fingerprint()? == grant.fingerprint, DENIED);
        (slice, false)
    } else {
        let root = args["root"].as_str();
        let (ids, more) = select(
            db,
            root,
            args["select"].as_str(),
            args["offset"].as_u64().unwrap_or(0) as usize,
        )?;
        let slice = Slice::load(db, &ids, root)?;
        window.graph = Some(Grant {
            ids,
            anchor: root.map(str::to_owned),
            fingerprint: slice.fingerprint()?,
        });
        (slice, more)
    };
    if name == "context_query" {
        let rows = slice.related(args)?;
        let (span, mut row) = page(snapshot, window, args, rows.len())?;
        row["rows"] = json!(rows[span]);
        return result(row, more);
    }
    let ordered = slice.traversal(args)?;
    let (span, mut row) = page(snapshot, window, args, ordered.len())?;
    let mut links = Vec::new();
    if args.get("root").is_some() {
        // Emit each edge once on the page introducing its later endpoint.
        let positions: BTreeMap<_, _> = ordered
            .iter()
            .copied()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect();
        for edge in &slice.edges {
            if let (Some(a), Some(b)) = (
                positions.get(edge.from_id.as_str()),
                positions.get(edge.to_id.as_str()),
            ) {
                if span.contains(a.max(b)) {
                    links.push(edge);
                }
            }
        }
    }
    row["matched_nodes"] = json!(ordered.len());
    row["nodes"] = json!(ordered[span]
        .iter()
        .map(|id| &slice.nodes[*id])
        .collect::<Vec<_>>());
    row["edges"] = json!(links);
    row["vocabulary"] = json!([]);
    // Beside the root of a walk, on its first page.
    let beside = args["root"]
        .as_str()
        .filter(|_| args.get("continuation").is_none())
        .map(|root| rules::above(at, &[Stand::node(root)]));
    if let Some(found) = beside.transpose()?.flatten() {
        let room = SLICE.saturating_sub(serde_json::to_vec(&row)?.len());
        row["rules"] = json!(rules::within(found, room)?);
    }
    result(row, more)
}

pub(super) fn exact(db: &Connection, predicate: &Value, offset: usize) -> Result<(Value, bool)> {
    let root = predicate["root"].as_str().context(DENIED)?;
    let (ids, more) = select(db, Some(root), None, offset)?;
    let slice = Slice::load(db, &ids, Some(root))?;
    slice.fingerprint()?;
    let rows = slice.related(predicate)?;
    let edges: Vec<_> = rows.iter().map(|r| &r["edge_id"]).collect();
    let peers: BTreeSet<_> = rows
        .iter()
        .map(|r| r["node_id"].as_str().context(DENIED))
        .collect::<Result<_>>()?;
    Ok((
        json!({"predicate":predicate,"edge_count":edges.len(),"edge_ids":edges,
        "neighbour_count":peers.len(),"neighbour_ids":peers}),
        more,
    ))
}
