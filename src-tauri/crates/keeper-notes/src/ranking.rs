//! Retrieval over one authorized snapshot. Callers must admit only current
//! sources to a fresh Index::memory and supply the corresponding graph slice.
//! Filtering after ranking would leak corpus statistics and change ranks.

use super::{
    derivation::{self, Error, Index},
    search::fold_str,
    search_index::{LEXICAL_POOL, VECTOR_POOL},
};
use keeper_graph_protocol::vocabulary::stored_edge_type;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct GraphNode {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug)]
pub struct GraphEdge {
    pub id: String,
    pub from_id: String,
    pub to_id: String,
    pub relation: String,
}

#[derive(Clone, Debug)]
pub struct Link {
    pub entry_id: String,
    pub node_id: String,
}

#[derive(Clone, Debug, Default)]
pub struct Graph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranked {
    pub entry_id: String,
    pub revision: String,
    pub ordinal: u32,
    pub byte_start: usize,
    pub byte_end: usize,
    pub lexical: bool,
    pub semantic: bool,
    pub graph: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Related {
    pub edge_ids: Vec<String>,
    pub neighbour_ids: Vec<String>,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
}

impl Graph {
    /// Exact within the supplied slice. Resolve aliases before calling.
    pub fn related(&self, root: &str, relation: &str, direction: &str) -> Option<Related> {
        let nodes: BTreeSet<_> = self.nodes.iter().map(|n| n.id.as_str()).collect();
        if !nodes.contains(root)
            || stored_edge_type(relation).is_err()
            || !matches!(direction, "in" | "out")
        {
            return None;
        }
        let mut edges = BTreeSet::new();
        let mut neighbours = BTreeSet::new();
        for edge in &self.edges {
            let (source, target) = if direction == "out" {
                (&edge.from_id, &edge.to_id)
            } else {
                (&edge.to_id, &edge.from_id)
            };
            if source == root && edge.relation == relation && nodes.contains(target.as_str()) {
                edges.insert(edge.id.clone());
                neighbours.insert(target.clone());
            }
        }
        Some(Related {
            edge_ids: edges.into_iter().collect(),
            neighbour_ids: neighbours.into_iter().collect(),
        })
    }

    // Keep only the strongest anchors and their best one-hop neighbours.
    // The immutable anchor set prevents cycles or edge order extending a walk.
    fn discovery<'a>(&'a self, text: &str, admitted: &BTreeSet<String>) -> Vec<&'a str> {
        const TERMS: usize = 64;
        const ANCHORS: usize = 32;
        const NEIGHBOURS: usize = 128;
        let folded = fold_str(text);
        let terms: BTreeSet<_> = words(&folded).take(TERMS).collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let overlap = |s: &str| {
            words(&fold_str(s))
                .filter(|w| terms.contains(w))
                .collect::<BTreeSet<_>>()
                .len()
        };
        let mut anchors = BTreeMap::new();
        let mut nodes = BTreeSet::new();
        for node in &self.nodes {
            nodes.insert(node.id.as_str());
            let strength =
                2 * overlap(&node.title) + node.description.as_deref().map_or(0, overlap);
            if strength > 0 {
                anchors.insert(node.id.as_str(), strength);
            }
        }
        let scores = strongest(anchors, ANCHORS);
        let mut adjacent = BTreeMap::new();
        for edge in &self.edges {
            if stored_edge_type(&edge.relation).is_err() {
                continue;
            }
            let (a, b) = (edge.from_id.as_str(), edge.to_id.as_str());
            for (from, to) in [(a, b), (b, a)] {
                if let Some(&strength) = scores.get(from) {
                    if nodes.contains(to) && !scores.contains_key(to) {
                        let best = adjacent.entry(to).or_insert(0);
                        *best = strength.max(*best);
                    }
                }
            }
        }
        let adjacent = strongest(adjacent, NEIGHBOURS);
        let mut entries = BTreeMap::new();
        for link in &self.links {
            let node = link.node_id.as_str();
            let strength = scores
                .get(node)
                .map(|&n| (true, n))
                .or_else(|| adjacent.get(node).map(|&n| (false, n)));
            if let Some(score) = strength {
                if admitted.contains(&link.entry_id) {
                    let best = entries.entry(link.entry_id.as_str()).or_insert(score);
                    *best = score.max(*best);
                }
            }
        }
        ordered(entries)
            .take(LEXICAL_POOL)
            .map(|(id, _)| id)
            .collect()
    }
}

fn ordered<T: Ord + Copy>(scores: BTreeMap<&str, T>) -> impl Iterator<Item = (&str, T)> {
    let mut rows: Vec<_> = scores.into_iter().collect();
    rows.sort_unstable_by_key(|&(id, strength)| (std::cmp::Reverse(strength), id));
    rows.into_iter()
}

fn strongest(scores: BTreeMap<&str, usize>, limit: usize) -> BTreeMap<&str, usize> {
    ordered(scores).take(limit).collect()
}

#[derive(Default)]
struct Votes {
    lexical: Option<u32>,
    semantic: Option<u32>,
    graph: bool,
    score: f64,
}

impl Votes {
    fn vote(&mut self, position: usize) {
        // Equal-weight reciprocal rank fusion with one-based ranks.
        self.score += 1.0 / (61 + position) as f64;
    }
}

/// Each list votes once per source, before applying the caller's page size.
pub fn rank(
    index: &Index,
    text: &str,
    query: Option<(&str, &[f32])>,
    graph: Option<&Graph>,
    limit: usize,
) -> Result<Vec<Ranked>, Error> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let tx = index.db.conn.unchecked_transaction()?;
    let mut votes = BTreeMap::<String, Votes>::new();
    for (position, hit) in index.db.query(text, LEXICAL_POOL)?.into_iter().enumerate() {
        let entry = votes.entry(hit.note_id).or_default();
        entry.lexical = Some(hit.ordinal);
        entry.vote(position);
    }
    if let Some((profile, vector)) = query {
        if profile == index.active_profile()? && derivation::valid(profile, vector) {
            // A chunk-level cutoff could let a repeated section consume the
            // entire pool. Collapse in score/ID/ordinal order first.
            let hits = index.db.cosine_notes(profile, vector, VECTOR_POOL)?;
            for (position, hit) in hits.into_iter().filter(|h| h.score > 0.0).enumerate() {
                let entry = votes.entry(hit.note_id).or_default();
                entry.semantic = Some(hit.ordinal);
                entry.vote(position);
            }
        }
    }
    if let Some(graph) = graph {
        let mut stmt = tx.prepare("SELECT id FROM notes")?;
        let admitted = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for (position, id) in graph.discovery(text, &admitted).into_iter().enumerate() {
            let entry = votes.entry(id.to_owned()).or_default();
            entry.graph = true;
            entry.vote(position);
        }
    }
    let mut rows: Vec<_> = votes.into_iter().collect();
    rows.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then_with(|| a.0.cmp(&b.0)));
    let mut ranges = tx.prepare(
        "SELECT n.stat,c.ordinal,c.byte_start,c.byte_end FROM notes n
         JOIN chunks c ON c.note_id=n.id WHERE n.id=?1 AND (?2 IS NULL OR c.ordinal=?2)
         ORDER BY c.ordinal=0,c.ordinal LIMIT 1",
    )?;
    rows.into_iter()
        .take(limit)
        .map(|(entry_id, v)| {
            // Prefer a lexical passage, then a vector passage, then the title.
            // For graph-only evidence use the first body range if one exists.
            let ordinal = v.lexical.filter(|&n| n != 0).or(v.semantic).or(v.lexical);
            Ok(
                ranges.query_row(rusqlite::params![&entry_id, ordinal], |r| {
                    Ok(Ranked {
                        entry_id: entry_id.clone(),
                        revision: r.get(0)?,
                        ordinal: r.get(1)?,
                        byte_start: r.get(2)?,
                        byte_end: r.get(3)?,
                        lexical: v.lexical.is_some(),
                        semantic: v.semantic.is_some(),
                        graph: v.graph,
                    })
                })?,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests;
