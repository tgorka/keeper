//! Scoped, in-memory retrieval over a current authorized snapshot.
use super::derivation::{V1, V2};
use sha2::{Digest, Sha256};

/// A symmetric, profile-specific feature hash for this fixture alone.
pub fn encode(profile: &str, input: &str) -> Option<Vec<f32>> {
    if !matches!(profile, V1 | V2) || input.len() > 65536 {
        return None;
    }
    let mut features = vec![0.0_f32; 16];
    for word in input.split_whitespace() {
        let hash = Sha256::new()
            .chain_update(profile)
            .chain_update([0])
            .chain_update(word)
            .finalize();
        features[usize::from(hash[0] % 16)] += 1.0;
    }
    let norm = features.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm == 0.0 {
        return None;
    }
    features.iter_mut().for_each(|v| *v /= norm);
    Some(features)
}

use super::{
    chunk::chunk_body,
    derivation::Index,
    derivation_sync::{verified_pair, Grant},
    ranking::{self, Graph, GraphEdge, GraphNode, Link},
};
use keeper_files_api::evidence::{
    is_digest, Citation, Exact, Item, Omission, Packet, Request, MAX_BUDGET, MAX_HITS,
};
use keeper_graph_protocol::{
    is_decimal, is_ulid,
    vocabulary::{is_custom_name, stored_edge_type, RESERVED_KINDS, RESERVED_RELATIONS},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u8,
    domain: String,
    revision: String,
    partition: String,
    profile: String,
    query_enabled: bool,
    max_tokens: u32,
    graph: Projection,
    files: Vec<File>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    entry_id: String,
    node_id: Option<String>,
    source: Value,
    manifest: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Projection {
    domain: String,
    revision: String,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    vocabulary: Vec<Definition>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: String,
    revision: String,
    kind: String,
    title: String,
    description: Option<String>,
    tags: Vec<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edge {
    id: String,
    revision: String,
    from_id: String,
    to_id: String,
    r#type: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    id: String,
    revision: String,
    of: String,
    defines: String,
    alias: String,
}

fn current(id: &str, revision: &str) -> bool {
    is_ulid(id) && is_decimal(revision) && revision != "0"
}

// Only names in this snapshot participate. An alias must not shadow a
// different canonical name, and projected tags are never an edge predicate.
fn resolve_relation<'a>(vocabulary: &'a [Definition], name: &'a str) -> Option<&'a str> {
    if name == "HAS_TAG" {
        return None;
    }
    let mut result = RESERVED_RELATIONS.contains(&name).then_some(name);
    for def in vocabulary {
        if def.of == "relation" && (def.defines == name || def.alias == name) {
            if result.is_some_and(|prior| prior != def.defines) {
                return None;
            }
            result = Some(&def.defines);
        }
    }
    result
}

impl Projection {
    fn checked(self) -> Option<(Graph, Vec<Definition>)> {
        if self.nodes.len() > 64
            || self.edges.len() > 128
            || self.vocabulary.len() > 32
            || serde_json::to_vec(&self).ok()?.len() > 131072
        {
            return None;
        }
        let mut kinds: BTreeSet<_> = RESERVED_KINDS.into_iter().collect();
        let mut relations = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for v in &self.vocabulary {
            let names = match v.of.as_str() {
                "kind" => &mut kinds,
                "relation" => &mut relations,
                _ => return None,
            };
            if !current(&v.id, &v.revision)
                || !ids.insert(&v.id)
                || v.alias.trim().is_empty()
                || !is_custom_name(&v.defines)
                || !names.insert(v.defines.as_str())
            {
                return None;
            }
        }
        let mut graph = Graph::default();
        let mut nodes = BTreeSet::new();
        for n in self.nodes {
            if !current(&n.id, &n.revision)
                || ids.contains(&n.id)
                || !nodes.insert(n.id.clone())
                || n.title.is_empty()
                || !kinds.contains(n.kind.as_str())
                || matches!(
                    n.kind.as_str(),
                    "Resource" | "Vocabulary" | "Tag" | "Guidance"
                )
                || n.tags.len() > 32
            {
                return None;
            }
            graph.nodes.push(GraphNode {
                id: n.id,
                title: n.title,
                description: n.description,
            });
        }
        let mut edges = BTreeSet::new();
        for e in self.edges {
            if !current(&e.id, &e.revision)
                || !edges.insert(e.id.clone())
                || stored_edge_type(&e.r#type).is_err()
                || (is_custom_name(&e.r#type) && !relations.contains(e.r#type.as_str()))
                || !nodes.contains(&e.from_id)
                || !nodes.contains(&e.to_id)
            {
                return None;
            }
            graph.edges.push(GraphEdge {
                id: e.id,
                from_id: e.from_id,
                to_id: e.to_id,
                relation: e.r#type,
            });
        }
        Some((graph, self.vocabulary))
    }
}

struct Document {
    title: String,
    body: String,
    revision: String,
    content_id: String,
    ranges: Vec<(usize, usize)>,
}
impl Document {
    fn item(
        &self,
        entry: &str,
        revision: &str,
        range: (usize, usize),
        reasons: Vec<String>,
        detail: bool,
    ) -> Option<Item> {
        let (start, end) = range;
        let excerpt = self.body.get(start..end)?;
        let citation = Citation {
            entry_id: entry.to_owned(),
            revision: self.revision.clone(),
            content_id: self.content_id.clone(),
            byte_start: start.try_into().ok()?,
            byte_end: end.try_into().ok()?,
        };
        Some(Item {
            handle: citation.handle(revision)?,
            citation,
            title: self.title.clone(),
            reasons,
            excerpt: detail.then(|| excerpt.to_owned()),
        })
    }
}

fn omit(packet: &mut Packet, why: Omission) {
    if !packet.omissions.contains(&why) {
        packet.omissions.push(why);
    }
    packet.complete = false;
}

// Re-serialize after every cut, including the new reason for omission.
// Counts and authority metadata are never trimmed to fit.
fn fit(mut packet: Packet) -> Option<Packet> {
    while !packet.fits() {
        if let Some(exact) = packet.exact.as_mut() {
            if exact.edge_ids.is_empty() && exact.neighbour_ids.is_empty() {
                return None;
            }
            exact.edge_ids.clear();
            exact.neighbour_ids.clear();
            omit(&mut packet, Omission::GraphIdBudget);
        } else if let Some(item) = packet.items.iter_mut().rev().find(|i| i.excerpt.is_some()) {
            item.excerpt = None;
            omit(&mut packet, Omission::ExcerptBudget);
        } else {
            packet.items.pop()?;
            omit(&mut packet, Omission::SourceBudget);
        }
    }
    Some(packet)
}

/// The daemon supplies the launcher scope and an authorized compound response.
/// No query leaves the local process. A caller still owes the final release check.
pub fn assemble(domain: &str, execution: &str, request: &Request, row: Value) -> Option<Packet> {
    if !request.valid() || !row.is_object() || serde_json::to_vec(&row).ok()?.len() > 262144 {
        return None;
    }
    let snapshot: Snapshot = Snapshot::deserialize(&row).ok()?;
    if serde_json::to_value(&snapshot).ok()? != row
        || snapshot.version != 1
        || snapshot.domain != domain
        || snapshot.graph.domain != domain
        || !is_digest(&snapshot.revision)
        || !matches!(snapshot.profile.as_str(), V1 | V2)
        || !(128..=MAX_BUDGET).contains(&snapshot.max_tokens)
        || snapshot.files.len() > 16
        || snapshot.partition.is_empty()
        || snapshot.partition.len() > 128
        || !snapshot
            .partition
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    {
        return None;
    }
    let graph_revision = snapshot.graph.revision.clone();
    if graph_revision.len() != 36
        || !graph_revision.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        return None;
    }
    let (mut graph, vocabulary) = snapshot.graph.checked()?;
    let mut packet = Packet {
        domain: domain.to_owned(),
        profile: snapshot.profile,
        revision: snapshot.revision,
        graph_revision,
        budget: request.budget().min(snapshot.max_tokens),
        complete: true,
        omissions: vec![],
        items: vec![],
        exact: None,
    };
    let mut index = Index::memory(domain, &snapshot.partition).ok()?;
    let mut docs = BTreeMap::new();
    let discovery = matches!(request, Request::Search { .. } | Request::Assemble { .. });
    for file in snapshot.files {
        let entry = file.entry_id;
        if !is_ulid(&entry) || docs.contains_key(&entry) {
            return None;
        }
        if let Some(node_id) = file.node_id {
            if !graph.nodes.iter().any(|n| n.id == node_id) {
                return None;
            }
            graph.links.push(Link {
                entry_id: entry.clone(),
                node_id,
            });
        }
        let grant = Grant {
            domain: domain.to_owned(),
            partition: snapshot.partition.clone(),
            entry_id: entry.clone(),
            execution_id: execution.to_owned(),
            profile: packet.profile.clone(),
        };
        let (revision, title, body, vectors, report) =
            verified_pair(&grant, file.source, file.manifest).ok()?;
        if discovery {
            if report.missing > 0 {
                omit(&mut packet, Omission::MissingVectors);
            }
            if report.quarantined > 0 {
                omit(&mut packet, Omission::QuarantinedVectors);
            }
            index
                .accept(&entry, &revision, &title, &body, &packet.profile, &vectors)
                .ok()?;
        }
        let mut ranges: Vec<_> = chunk_body(&body)
            .iter()
            .map(|c| (c.byte_start, c.byte_end))
            .collect();
        if ranges.is_empty() {
            ranges.push((0, 0));
        }
        let content_id = format!("sha256:{:x}", Sha256::digest(body.as_bytes()));
        docs.insert(
            entry,
            Document {
                title,
                body,
                revision,
                content_id,
                ranges,
            },
        );
    }
    match request {
        Request::Related { predicate: p, .. } => {
            let relation = resolve_relation(&vocabulary, &p.relation)?;
            let answer = graph.related(&p.root, relation, &p.direction)?;
            packet.exact = Some(Exact {
                predicate: p.clone(),
                edge_count: answer.edge_ids.len().try_into().ok()?,
                neighbour_count: answer.neighbour_ids.len().try_into().ok()?,
                edge_ids: answer.edge_ids,
                neighbour_ids: answer.neighbour_ids,
            });
        }
        Request::Expand { handle, .. } => {
            for (entry, doc) in &docs {
                for &range in &doc.ranges {
                    let item = doc.item(
                        entry,
                        &packet.revision,
                        range,
                        vec!["expanded".into()],
                        true,
                    )?;
                    if &item.handle == handle {
                        packet.items.push(item);
                        return fit(packet);
                    }
                }
            }
            return None;
        }
        Request::Search { query, limit, .. } | Request::Assemble { query, limit, .. } => {
            let encoded = snapshot
                .query_enabled
                .then(|| encode(&packet.profile, query))
                .flatten();
            if encoded.is_none() {
                omit(&mut packet, Omission::QueryEncoder);
            }
            let pair = encoded.as_deref().map(|q| (packet.profile.as_str(), q));
            let hits = ranking::rank(&index, query, pair, Some(&graph), MAX_HITS as usize).ok()?;
            if hits.len() > *limit as usize {
                omit(&mut packet, Omission::ResultLimit);
            }
            for hit in hits.into_iter().take(*limit as usize) {
                let doc = docs.get(&hit.entry_id)?;
                if hit.revision != doc.revision {
                    return None;
                }
                // Title-only and graph hits cite the first real section.
                let range = if hit.ordinal == 0 {
                    *doc.ranges.first()?
                } else {
                    (hit.byte_start, hit.byte_end)
                };
                if !doc.ranges.contains(&range) {
                    return None;
                }
                let reasons = [
                    (hit.lexical, "lexical"),
                    (hit.semantic, "semantic"),
                    (hit.graph, "graph"),
                ]
                .into_iter()
                .filter(|(yes, _)| *yes)
                .map(|(_, why)| why.to_owned())
                .collect();
                packet.items.push(doc.item(
                    &hit.entry_id,
                    &packet.revision,
                    range,
                    reasons,
                    matches!(request, Request::Assemble { .. }),
                )?);
            }
        }
    }
    fit(packet)
}
