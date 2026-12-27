//! Scoped, in-memory retrieval over a current authorized snapshot.
use super::derivation::{E5_SMALL, TEST_DIM, V1, V2};
use sha2::{Digest, Sha256};

/// A symmetric, profile-specific feature hash for this fixture alone.
pub fn encode(profile: &str, input: &str) -> Option<Vec<f32>> {
    if !matches!(profile, V1 | V2) || input.len() > 65536 {
        return None;
    }
    let mut features = vec![0.0_f32; TEST_DIM];
    for word in input.split_whitespace() {
        let hash = Sha256::new()
            .chain_update(profile)
            .chain_update([0])
            .chain_update(word)
            .finalize();
        features[usize::from(hash[0]) % TEST_DIM] += 1.0;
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
    derivation::{from_bytes, Index},
    derivation_sync::{verified_pair, wire_bytes, Error, Grant},
    ranking::{self, Graph, GraphEdge, GraphNode, Link},
};
use keeper_files_api::evidence::{
    is_digest, valid_memories, Citation, Exact, Item, Memory, Omission, Packet, Request,
    MAX_BUDGET, MAX_HITS,
};
use keeper_graph_protocol::private::{is_private, judge, Judged};
use keeper_graph_protocol::{
    is_decimal, is_ulid,
    vocabulary::{
        is_custom_name, stored_edge_type, OwnerProjection, RESERVED_KINDS, RESERVED_RELATIONS,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MAX_SNAPSHOT_BYTES: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u8,
    domain: String,
    revision: String,
    partition: String,
    profile: String,
    query_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    query_vector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    query_digest: Option<String>,
    max_tokens: u32,
    graph: Projection,
    files: Vec<File>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    memories: Vec<Memory>,
}

impl Snapshot {
    /// Leave out what is marked private: a packet is for a program alone. A node with
    /// the mark and all that lies in a collection that has it, a file of such a node,
    /// a file whose text has the mark or cannot be read to tell, that file's node, and
    /// what cites any of them.
    fn leave_out_private(&mut self) {
        let marked = self.graph.nodes.iter();
        let marked = marked.filter(|node| node.tags.iter().any(|tag| is_private(tag)));
        let mut nodes: BTreeSet<String> = marked.map(|node| node.id.clone()).collect();
        let mut entries = BTreeSet::new();
        for file in &self.files {
            let text = file.source.get("excerpt").and_then(Value::as_str);
            if text.is_none_or(|text| judge(text) != Judged::Open) {
                entries.insert(file.entry_id.clone());
                nodes.extend(file.node_id.clone());
            }
        }
        let collections: BTreeSet<&str> = self
            .graph
            .nodes
            .iter()
            .filter(|node| node.kind == "Collection")
            .map(|node| node.id.as_str())
            .collect();
        loop {
            let had = nodes.len();
            for edge in self.graph.edges.iter().filter(|e| e.r#type == "contains") {
                if collections.contains(edge.from_id.as_str()) && nodes.contains(&edge.from_id) {
                    nodes.insert(edge.to_id.clone());
                }
            }
            if nodes.len() == had {
                break;
            }
        }
        for file in &self.files {
            if file
                .node_id
                .as_ref()
                .is_some_and(|node| nodes.contains(node))
            {
                entries.insert(file.entry_id.clone());
            }
        }
        self.files.retain(|file| !entries.contains(&file.entry_id));
        self.graph.nodes.retain(|node| !nodes.contains(&node.id));
        self.graph
            .edges
            .retain(|edge| !nodes.contains(&edge.from_id) && !nodes.contains(&edge.to_id));
        self.memories
            .retain(|memory| !entries.contains(&memory.citation.entry_id));
    }

    // Absence permits lexical retrieval. A malformed or misbound pair refuses
    // the snapshot, even if a lexical match would otherwise be available.
    fn checked_query(&self, request: &Request) -> Result<Option<Vec<f32>>, Error> {
        let query = match request {
            Request::Search { query, .. } | Request::Assemble { query, .. } => Some(query),
            Request::Related { .. } | Request::Expand { .. } => None,
        };
        match (
            self.profile.as_str(),
            &self.query_vector,
            &self.query_digest,
        ) {
            (V1 | V2, None, None) => Ok(query
                .filter(|_| self.query_enabled)
                .and_then(|text| encode(&self.profile, text))),
            (E5_SMALL, None, None) => Ok(None),
            (E5_SMALL, Some(encoded), Some(digest)) if is_digest(digest) => {
                // Expansion and exact relations can reuse the same snapshot.
                // They have no query to compare and never rank by this vector.
                if let Some(text) = query {
                    if !self.query_enabled
                        || hex::encode(Sha256::digest(text.as_bytes())) != *digest
                    {
                        return Err(Error::Refused);
                    }
                }
                let bytes = wire_bytes(E5_SMALL, encoded).ok_or(Error::Refused)?;
                let vector = from_bytes(E5_SMALL, &bytes).ok_or(Error::Refused)?;
                Ok(query.map(|_| vector))
            }
            _ => Err(Error::Refused),
        }
    }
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
    #[serde(default, skip_serializing_if = "OwnerProjection::absent")]
    owner_projection: OwnerProjection,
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
                || !self.owner_projection.permits_kind(&n.kind)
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
// Keep source handles ahead of memories, and memories ahead of excerpts.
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
        } else if packet.memories.pop().is_some() {
            omit(&mut packet, Omission::MemoryBudget);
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
    if !request.valid()
        || !row.is_object()
        || serde_json::to_vec(&row).ok()?.len() > MAX_SNAPSHOT_BYTES
    {
        return None;
    }
    let snapshot: Snapshot = Snapshot::deserialize(&row).ok()?;
    if serde_json::to_value(&snapshot).ok()? != row
        || snapshot.version != 1
        || snapshot.domain != domain
        || snapshot.graph.domain != domain
        || !is_digest(&snapshot.revision)
        || !(128..=MAX_BUDGET).contains(&snapshot.max_tokens)
        || snapshot.files.len() > 16
        || !valid_memories(&snapshot.memories)
        || snapshot.partition.is_empty()
        || snapshot.partition.len() > 128
        || !snapshot
            .partition
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    {
        return None;
    }
    let mut snapshot = snapshot;
    snapshot.leave_out_private();
    let encoded = snapshot.checked_query(request).ok()?;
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
        memories: vec![],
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
    // Verify the whole snapshot, even statements unrelated to this request.
    // A matching source need not be among the ranked hits.
    for memory in snapshot.memories {
        let c = &memory.citation;
        let doc = docs.get(&c.entry_id)?;
        if c.revision != doc.revision || c.content_id != doc.content_id {
            return None;
        }
        doc.body.get(c.byte_start as usize..c.byte_end as usize)?;
        if let Request::Assemble { query, .. } = request {
            if memory.matches(query) {
                packet.memories.push(memory);
            }
        }
    }
    packet
        .memories
        .sort_by(|a, b| (&a.kind, &a.topic).cmp(&(&b.kind, &b.topic)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::embedding_text;
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use keeper_files_api::evidence::Relation;
    use serde_json::json;

    const ROOT: &str = "00000000000000000000000001";

    fn snapshot() -> Value {
        let entry = "00000000000000000000000002";
        let title = "Timetable";
        let body = "Rail λ";
        let content = format!("sha256:{:x}", Sha256::digest(body));
        let input = embedding_text(title, &chunk_body(body)[0]);
        json!({
            "version":1,"domain":"demo","revision":"1".repeat(64),"partition":"demo",
            "profile":V1,"query_enabled":false,"max_tokens":MAX_BUDGET,
            "graph":{"domain":"demo","revision":"00000000-0000-4000-8000-000000000001",
                "nodes":[{"id":ROOT,"revision":"1","kind":"Collection","title":title,
                          "description":null,"tags":[]}],"edges":[],"vocabulary":[]},
            "files":[{"entry_id":entry,"node_id":ROOT,
                "source":{"partition":"demo","profile":V1,"excerpt":body,"citation":{
                    "domain":"demo","entry_id":entry,"revision":"1","content_id":content,
                    "byte_start":0,"byte_end":body.len()}},
                "manifest":{"version":1,"domain":"demo","partition":"demo","entry_id":entry,
                    "revision":"1","content_id":content,"title":title,"profile":V1,
                    "can_publish":false,"bindings":[{"ordinal":1,"byte_start":0,"byte_end":body.len(),
                    "input_digest":format!("{:x}",Sha256::digest(input)),
                    "status":"missing","vector_digest":null,"vector":null}]}}],
            "memories":[{"id":"00000000-0000-4000-8000-000000000003","kind":"preference",
                "topic":"rail.travel","statement":"Choose the \"café\" car.",
                "citation":{"entry_id":entry,"revision":"1","content_id":content,
                            "byte_start":5,"byte_end":7}}]
        })
    }

    fn recall(query: &str, budget: u32, row: Value) -> Option<Packet> {
        assemble(
            "demo",
            "run",
            &Request::Assemble {
                query: query.into(),
                limit: 1,
                budget,
            },
            row,
        )
    }

    #[test]
    fn production_query_is_bound_to_exact_utf8_and_only_ranks_discovery() {
        let query = "  Łódź 🚆 ";
        let row = production(query);
        let search = Request::Search {
            query: query.into(),
            limit: 1,
            budget: MAX_BUDGET,
        };
        let found = assemble("demo", "run", &search, row.clone()).expect("search");
        assert!(found.complete);
        assert_eq!(found.items[0].reasons, ["semantic"]);
        assert!(found.items[0].excerpt.is_none());
        let packet = recall(query, MAX_BUDGET, row.clone()).expect("assemble");
        assert_eq!(packet.items[0].excerpt.as_deref(), Some("Rail λ"));
        assert_eq!(packet.items[0].handle, found.items[0].handle);
        let wire = json!(packet).to_string();
        for private in [
            query,
            "query_digest",
            "query_vector",
            row["query_digest"].as_str().expect("digest"),
            row["query_vector"].as_str().expect("vector"),
        ] {
            assert!(!wire.contains(private));
        }
        assert!(recall(query.trim(), MAX_BUDGET, row.clone()).is_none());
        for request in [
            Request::Expand {
                handle: found.items[0].handle.clone(),
                budget: MAX_BUDGET,
            },
            Request::Related {
                predicate: Relation {
                    root: ROOT.into(),
                    relation: "contains".into(),
                    direction: "out".into(),
                },
                budget: MAX_BUDGET,
            },
        ] {
            let result = assemble("demo", "run", &request, row.clone()).expect("query-free");
            assert!(result.complete && result.omissions.is_empty());
        }
    }

    fn production(query: &str) -> Value {
        let mut row = snapshot();
        row["profile"] = json!(E5_SMALL);
        row["query_enabled"] = json!(true);
        row["query_digest"] = json!(hex::encode(Sha256::digest(query)));
        let mut bytes = [0_u8; 1536];
        bytes[1532..].copy_from_slice(&1_f32.to_le_bytes());
        row["query_vector"] = json!(STANDARD.encode(bytes));
        let file = &mut row["files"][0];
        file["source"]["profile"] = json!(E5_SMALL);
        file["manifest"]["profile"] = json!(E5_SMALL);
        let binding = &mut file["manifest"]["bindings"][0];
        binding["status"] = json!("ready");
        binding["vector_digest"] = json!(hex::encode(Sha256::digest(bytes)));
        binding["vector"] = json!(STANDARD.encode(bytes));
        row
    }

    #[test]
    fn production_only_falls_back_for_absent_query_fields() {
        let mut row = production("rail");
        assert!(encode(E5_SMALL, "rail").is_none());
        for field in ["query_digest", "query_vector"] {
            let mut partial = row.clone();
            partial.as_object_mut().expect("row").remove(field);
            assert!(recall("rail", MAX_BUDGET, partial).is_none());
        }
        for (path, bad) in [
            ("/query_enabled", json!(false)),
            ("/query_digest", json!("A".repeat(64))),
            ("/query_digest", Value::Null),
            ("/query_vector", Value::Null),
            ("/query_vector", json!("_".repeat(2048))),
            ("/query_vector", json!(STANDARD.encode([0; 1535]))),
            ("/query_vector", json!(STANDARD.encode([0; 1536]))),
            ("/query_vector", json!(STANDARD.encode([255; 1536]))),
            (
                "/query_vector",
                json!(STANDARD.encode(2_f32.to_le_bytes().repeat(384))),
            ),
            ("/files/0/manifest/partition", json!("other")),
            ("/files/0/source/profile", json!(V1)),
            (
                "/files/0/manifest/bindings/0/vector_digest",
                json!("0".repeat(64)),
            ),
        ] {
            let mut invalid = row.clone();
            *invalid.pointer_mut(path).expect("field") = bad;
            assert!(recall("rail", MAX_BUDGET, invalid).is_none(), "{path}");
        }
        for profile in [V1, V2] {
            let mut fixture = snapshot();
            fixture["profile"] = json!(profile);
            fixture["files"][0]["source"]["profile"] = json!(profile);
            fixture["files"][0]["manifest"]["profile"] = json!(profile);
            fixture["query_enabled"] = json!(true);
            assert!(recall("rail", MAX_BUDGET, fixture.clone()).is_some());
            fixture["query_digest"] = row["query_digest"].clone();
            fixture["query_vector"] = row["query_vector"].clone();
            assert!(recall("rail", MAX_BUDGET, fixture).is_none());
        }
        row.as_object_mut().expect("row").remove("query_digest");
        row.as_object_mut().expect("row").remove("query_vector");
        for enabled in [true, false] {
            row["query_enabled"] = json!(enabled);
            let lexical = recall("rail", MAX_BUDGET, row.clone()).expect("lexical");
            assert_eq!(lexical.items[0].reasons, ["lexical"]);
            assert_eq!(lexical.omissions, [Omission::QueryEncoder]);
        }
    }

    #[test]
    fn full_production_snapshot_is_bounded_at_256_kib_including_the_query() {
        let mut row = production("destination");
        row.as_object_mut().expect("row").remove("memories");
        let body = "# Outbound\nRail λ\n# Return\nRail λ\n".repeat(32);
        let file = &mut row["files"][0];
        let content = format!("sha256:{:x}", Sha256::digest(&body));
        file["source"]["excerpt"] = json!(body);
        file["source"]["citation"]["byte_end"] = json!(body.len());
        file["source"]["citation"]["content_id"] = json!(content);
        file["manifest"]["content_id"] = json!(content);
        let template = &file["manifest"]["bindings"][0];
        let bindings = chunk_body(&body)
            .iter()
            .map(|c| {
                let mut binding = template.clone();
                binding["ordinal"] = json!(c.ordinal);
                binding["byte_start"] = json!(c.byte_start);
                binding["byte_end"] = json!(c.byte_end);
                binding["input_digest"] =
                    json!(hex::encode(Sha256::digest(embedding_text("Timetable", c))));
                binding
            })
            .collect();
        file["manifest"]["bindings"] = Value::Array(bindings);
        assert_eq!(
            file["manifest"]["bindings"]
                .as_array()
                .expect("bindings")
                .len(),
            64
        );
        row["graph"]["nodes"][0]["description"] = json!("");
        let remaining = 256 * 1024 - row.to_string().len();
        row["graph"]["nodes"][0]["description"] = json!("x".repeat(remaining));
        assert!(recall("destination", MAX_BUDGET, row.clone()).is_some());
        row["graph"]["nodes"][0]["description"] = json!("x".repeat(remaining + 1));
        assert!(recall("destination", MAX_BUDGET, row).is_none());
    }

    #[test]
    fn resource_evidence_requires_the_marker_on_the_bounded_graph_only() {
        let mut row = snapshot();
        row["graph"]["nodes"][0]["kind"] = json!("Resource");
        assert!(recall("rail", MAX_BUDGET, row.clone()).is_none());
        let mut misplaced = row.clone();
        misplaced["owner_projection"] = json!(true);
        assert!(recall("rail", MAX_BUDGET, misplaced).is_none());
        for bad in [
            json!(false),
            json!(null),
            json!(1),
            json!("true"),
            json!({}),
        ] {
            row["graph"]["owner_projection"] = bad;
            assert!(recall("rail", MAX_BUDGET, row.clone()).is_none());
        }
        row["graph"]["owner_projection"] = json!(true);
        let packet = recall("rail", MAX_BUDGET, row.clone()).expect("cited resource");
        assert!(packet.fits());
        assert_eq!(packet.items[0].excerpt.as_deref(), Some("Rail λ"));
        assert!(!json!(packet).to_string().contains("owner_projection"));
        for kind in ["Vocabulary", "Tag", "Guidance", "unknown:Kind"] {
            row["graph"]["nodes"][0]["kind"] = json!(kind);
            assert!(recall("rail", MAX_BUDGET, row.clone()).is_none(), "{kind}");
        }
        row["graph"]["nodes"][0]["kind"] = json!("Resource");
        row["graph"]["nodes"][0]["title"] = json!("x".repeat(131072));
        assert!(recall("rail", MAX_BUDGET, row).is_none());
    }

    #[test]
    fn memory_only_enters_matching_assembly_independently_of_source_hits() {
        let row = snapshot();
        let packet = recall("CAFÉ?", MAX_BUDGET, row.clone()).expect("statement");
        assert_eq!(json!(packet.memories), row["memories"]);
        assert!(packet.items.is_empty());
        let packet = recall("rail", MAX_BUDGET, row.clone()).expect("topic");
        assert_eq!(packet.items.len(), 1);
        assert_eq!(packet.memories.len(), 1);
        let mut legacy = row.clone();
        legacy.as_object_mut().expect("object").remove("memories");
        assert_eq!(
            json!(packet.items),
            json!(recall("rail", MAX_BUDGET, legacy).expect("legacy").items)
        );
        for request in [
            Request::Assemble {
                query: "rails".into(),
                limit: 1,
                budget: MAX_BUDGET,
            },
            Request::Search {
                query: "rail".into(),
                limit: 1,
                budget: MAX_BUDGET,
            },
            Request::Expand {
                handle: packet.items[0].handle.clone(),
                budget: MAX_BUDGET,
            },
            Request::Related {
                predicate: Relation {
                    root: ROOT.into(),
                    relation: "contains".into(),
                    direction: "out".into(),
                },
                budget: MAX_BUDGET,
            },
        ] {
            let answer = assemble("demo", "run", &request, row.clone()).expect("valid request");
            assert!(json!(answer).get("memories").is_none());
            assert!(!answer.omissions.contains(&Omission::MemoryBudget));
        }
    }

    #[test]
    fn memory_must_cite_the_current_source_and_valid_utf8_even_when_unmatched() {
        for (field, value) in [
            ("entry_id", json!(ROOT)),
            ("revision", json!("2")),
            ("content_id", json!(format!("sha256:{}", "0".repeat(64)))),
            ("byte_start", json!(6)),
            ("byte_end", json!(8)),
            ("byte_end", json!(5)),
            ("domain", json!("demo")),
        ] {
            let mut row = snapshot();
            row["memories"][0]["citation"][field] = value;
            assert!(recall("unrelated", MAX_BUDGET, row).is_none(), "{field}");
        }
        for memories in [
            json!([]),
            Value::Null,
            json!([snapshot()["memories"][0], snapshot()["memories"][0]]),
        ] {
            let mut row = snapshot();
            row["memories"] = memories;
            assert!(recall("rail", MAX_BUDGET, row).is_none());
        }
    }

    #[test]
    fn memory_budget_trims_deterministically_and_preserves_source_handles() {
        let mut row = snapshot();
        let mut second = row["memories"][0].clone();
        second["id"] = json!("00000000-0000-4000-8000-000000000004");
        second["topic"] = json!("rail.early");
        row["memories"] = json!([snapshot()["memories"][0], second]);
        let full = recall("rail", MAX_BUDGET, row.clone()).expect("full");
        assert_eq!(full.memories.len(), 2);
        let budget = full.serialized_cost().expect("whole envelope") as u32 - 1;
        let cut = recall("rail", budget, row.clone()).expect("truncated");
        assert!(cut.fits() && !cut.complete);
        assert_eq!(cut.items[0].handle, full.items[0].handle);
        assert!(cut.items[0].excerpt.is_none());
        assert_eq!(json!(cut.memories), json!([second]));
        assert!(cut
            .omissions
            .ends_with(&[Omission::ExcerptBudget, Omission::MemoryBudget]));
        row["memories"].as_array_mut().expect("array").reverse();
        assert_eq!(
            json!(cut),
            json!(recall("rail", budget, row.clone()).expect("reordered"))
        );
        let small = recall("café", 1024, row.clone()).expect("no memory fits");
        assert!(small.memories.is_empty() && small.omissions.contains(&Omission::MemoryBudget));
        assert!(small.fits() && !small.complete);
        assert!(recall("rail", 128, row).is_none());
    }

    #[test]
    fn private_notes_and_nodes_are_left_out_of_evidence() {
        let make_file = |entry: &str, node: &str, title: &str, body: &str| {
            let content = format!("sha256:{:x}", Sha256::digest(body));
            let input = embedding_text(title, &chunk_body(body)[0]);
            json!({
                "entry_id": entry,
                "node_id": node,
                "source": {"partition": "demo", "profile": V1, "excerpt": body, "citation": {
                    "domain": "demo", "entry_id": entry, "revision": "1", "content_id": content,
                    "byte_start": 0, "byte_end": body.len()
                }},
                "manifest": {"version": 1, "domain": "demo", "partition": "demo", "entry_id": entry,
                    "revision": "1", "content_id": content, "title": title, "profile": V1,
                    "can_publish": false, "bindings": [{"ordinal": 1, "byte_start": 0,
                    "byte_end": body.len(), "input_digest": format!("{:x}", Sha256::digest(input)),
                    "status": "missing", "vector_digest": null, "vector": null}]}
            })
        };
        let n_open = "00000000000000000000000010";
        let n_props = "00000000000000000000000011";
        let n_text = "00000000000000000000000012";
        let n_node = "00000000000000000000000013";
        let e_open = "00000000000000000000000020";
        let e_props = "00000000000000000000000021";
        let e_text = "00000000000000000000000022";
        let e_node = "00000000000000000000000023";
        let props_body = "---\ntags: [private]\n---\nneedle secret-props";
        let props_content = format!("sha256:{:x}", Sha256::digest(props_body));
        let row = json!({
            "version": 1, "domain": "demo", "revision": "1".repeat(64), "partition": "demo",
            "profile": V1, "query_enabled": false, "max_tokens": MAX_BUDGET,
            "graph": {
                "domain": "demo",
                "revision": "00000000-0000-4000-8000-000000000001",
                "nodes": [
                    {"id": n_open, "revision": "1", "kind": "Collection", "title": "Open", "description": null, "tags": []},
                    {"id": n_props, "revision": "1", "kind": "Collection", "title": "Props", "description": null, "tags": []},
                    {"id": n_text, "revision": "1", "kind": "Collection", "title": "Text", "description": null, "tags": []},
                    {"id": n_node, "revision": "1", "kind": "Collection", "title": "Node", "description": null, "tags": ["private"]},
                ],
                "edges": [],
                "vocabulary": []
            },
            "files": [
                make_file(e_open, n_open, "Open", "needle open-note"),
                make_file(e_props, n_props, "Props", props_body),
                make_file(e_text, n_text, "Text", "needle secret-text #private/x"),
                make_file(e_node, n_node, "Node", "needle secret-node"),
            ],
            "memories": [{
                "id": "00000000-0000-4000-8000-000000000003",
                "kind": "preference",
                "topic": "needle.priv",
                "statement": "secret-props memory",
                "citation": {"entry_id": e_props, "revision": "1", "content_id": props_content,
                             "byte_start": 0, "byte_end": props_body.len()}
            }]
        });
        let packet = assemble(
            "demo",
            "run",
            &Request::Assemble {
                query: "needle".into(),
                limit: 5,
                budget: MAX_BUDGET,
            },
            row,
        )
        .expect("packet");
        let wire = json!(packet).to_string();
        assert_eq!(packet.items.len(), 1, "{wire}");
        assert_eq!(packet.items[0].citation.entry_id, e_open);
        assert!(packet.memories.is_empty(), "{wire}");
        for omitted in [
            "secret-props",
            "secret-text",
            "secret-node",
            e_props,
            e_text,
            e_node,
        ] {
            assert!(!wire.contains(omitted), "evidence named {omitted}: {wire}");
        }
    }
}
