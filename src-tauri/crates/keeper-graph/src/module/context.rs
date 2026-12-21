//! Pure reads over one execution's bounded, authorized snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use keeper_graph_api::{self as api, ContextCoverage, ContextScope, ContextVocabularyOf};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::protocol::{is_decimal, is_ulid, tag::normalise, vocabulary, walk::canonical_len};

const MAX_BYTES: usize = 131_072;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    domain: String,
    revision: String,
    #[serde(default)]
    owner_projection: vocabulary::OwnerProjection,
    nodes: Vec<api::ContextNode>,
    edges: Vec<api::ContextEdge>,
    vocabulary: Vec<api::ContextVocabulary>,
}

fn uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn valid_entity(id: &str, revision: &str) -> bool {
    is_ulid(id) && is_decimal(revision) && revision != "0"
}

impl Snapshot {
    fn read(
        row: Map<String, Value>,
        target: &api::Target,
        execution_id: &str,
        revision: Option<&str>,
    ) -> Option<Self> {
        for id in [&target.server, &target.domain, execution_id] {
            if id.is_empty() || id.contains(char::is_whitespace) || id.contains(char::is_control) {
                return None;
            }
        }
        // Serde also accepts positional arrays for structs. Only named rows belong here.
        for (key, max) in [("nodes", 64), ("edges", 128), ("vocabulary", 32)] {
            let entries = row.get(key)?.as_array()?;
            if entries.len() > max || !entries.iter().all(Value::is_object) {
                return None;
            }
        }
        if canonical_len(&row) > MAX_BYTES {
            return None;
        }
        let mut graph: Self = serde_json::from_value(Value::Object(row)).ok()?;
        if graph.domain != target.domain
            || !uuid(&graph.revision)
            || revision.is_some_and(|r| r != graph.revision)
        {
            return None;
        }

        let mut tags = BTreeSet::new();
        let mut nodes = BTreeMap::new();
        graph.nodes.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        for node in &mut graph.nodes {
            vocabulary::stored_node_kind(&node.kind).ok()?;
            node.tags.sort_unstable();
            if !valid_entity(&node.id, &node.revision)
                || node.title.is_empty()
                || node.tags.windows(2).any(|pair| pair[0] == pair[1])
                || nodes.insert(&node.id, &*node).is_some()
            {
                return None;
            }
            for tag in &node.tags {
                if normalise(tag)? != *tag {
                    return None;
                }
                tags.insert(tag);
            }
        }
        if tags.len() > 32 {
            return None;
        }
        let mut edge_ids = BTreeSet::new();
        graph.edges.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        for edge in &graph.edges {
            vocabulary::stored_edge_type(&edge.r#type).ok()?;
            if !valid_entity(&edge.id, &edge.revision)
                || !edge_ids.insert(&edge.id)
                || !nodes.contains_key(&edge.from_id)
                || !nodes.contains_key(&edge.to_id)
            {
                return None;
            }
        }
        let mut definitions = BTreeSet::new();
        let mut kinds = BTreeSet::new();
        let mut relations = BTreeSet::new();
        graph.vocabulary.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        for entry in &graph.vocabulary {
            let names = match entry.of {
                ContextVocabularyOf::Kind => &mut kinds,
                ContextVocabularyOf::Relation => &mut relations,
            };
            if !valid_entity(&entry.id, &entry.revision)
                || !definitions.insert(&entry.id)
                || !vocabulary::is_custom_name(&entry.defines)
                || entry.alias.trim().is_empty()
                || nodes.contains_key(&entry.id)
                || !names.insert(&entry.defines)
            {
                return None;
            }
        }
        // An incomplete vocabulary must not turn an unknown kind or relation
        // into a valid exact query just because a data row mentions its name.
        if graph.nodes.iter().any(|node| {
            !graph.owner_projection.permits_kind(&node.kind)
                || (vocabulary::is_custom_name(&node.kind) && !kinds.contains(&node.kind))
        }) || graph.edges.iter().any(|edge| {
            vocabulary::is_custom_name(&edge.r#type) && !relations.contains(&edge.r#type)
        }) {
            return None;
        }
        Some(graph)
    }

    /// Collect one entire breadth at a time, breaking ties by node ID.
    fn neighbourhood(
        &self,
        root: Option<&str>,
        depth: Option<u32>,
    ) -> Option<Vec<&api::ContextNode>> {
        let Some(root) = root else {
            (depth.unwrap_or(0) == 0).then_some(())?;
            return Some(
                self.nodes
                    .iter()
                    .filter(|n| n.kind == "Collection")
                    .collect(),
            );
        };
        let depth = depth.unwrap_or(1);
        if !(1..=2).contains(&depth) {
            return None;
        }
        let first = self.nodes.iter().find(|n| n.id == root)?;
        let mut ordered = vec![first];
        let mut seen = BTreeSet::from([&first.id]);
        for _ in 0..depth {
            let mut next = BTreeSet::new();
            for edge in &self.edges {
                if seen.contains(&edge.from_id) {
                    next.insert(&edge.to_id);
                }
                if seen.contains(&edge.to_id) {
                    next.insert(&edge.from_id);
                }
            }
            ordered.extend(
                self.nodes
                    .iter()
                    .filter(|n| next.contains(&n.id) && seen.insert(&n.id)),
            );
        }
        Some(ordered)
    }

    /// Only admitted names and builtins can resolve. Shared titles
    /// cannot select between distinct definitions in the same namespace.
    fn resolve<'a>(&'a self, of: ContextVocabularyOf, name: &'a str) -> Option<&'a str> {
        if name.trim().is_empty() || name.contains(char::is_control) {
            return None;
        }
        let canonical = match of {
            ContextVocabularyOf::Kind => {
                name != "Tag" && vocabulary::RESERVED_KINDS.contains(&name)
            }
            ContextVocabularyOf::Relation => {
                name != "HAS_TAG" && vocabulary::RESERVED_RELATIONS.contains(&name)
            }
        };
        let mut result = canonical.then_some(name);
        for def in &self.vocabulary {
            if def.of == of && (def.defines == name || def.alias == name) {
                if result.is_some_and(|prior| prior != def.defines) {
                    return None;
                }
                result = Some(&def.defines);
            }
        }
        result
    }
}

struct Page {
    range: Range<usize>,
    coverage: ContextCoverage,
    continuation: Option<String>,
}

/// Fingerprint the exact request, pinning even the initial collection page to
/// its returned revision. With at most 128 rows we can match only real page
/// boundaries without exposing an offset or accepting one from the caller.
fn page(
    input: &impl Serialize,
    revision: &str,
    limit: Option<u32>,
    continuation: Option<&str>,
    count: usize,
) -> Option<Page> {
    let limit = limit.unwrap_or(16) as usize;
    if !(1..=32).contains(&limit) {
        return None;
    }
    let mut args = serde_json::to_value(input).ok()?;
    let args = args.as_object_mut()?;
    args.remove("continuation");
    args.insert("limit".into(), Value::from(limit));
    if args.get("depth").is_some_and(Value::is_null) {
        let depth = u32::from(args.get("root").is_some_and(Value::is_string));
        args.insert("depth".into(), Value::from(depth));
    }
    args.insert("revision".into(), Value::String(revision.into()));
    let binding = Sha256::new().chain_update(serde_json::to_vec(args).ok()?);
    let cursor = |offset: usize| {
        let hash = binding
            .clone()
            .chain_update((offset as u64).to_be_bytes())
            .finalize();
        format!("{hash:x}")
    };
    let start = match continuation {
        None => 0,
        Some(token) => (limit..count)
            .step_by(limit)
            .find(|&i| cursor(i) == token)?,
    };
    let end = count.min(start + limit);
    let (coverage, continuation) = if end < count {
        (ContextCoverage::Partial, Some(cursor(end)))
    } else {
        (ContextCoverage::Complete, None)
    };
    Some(Page {
        range: start..end,
        coverage,
        continuation,
    })
}

pub(super) fn map(
    input: &api::ContextMapInput,
    row: Map<String, Value>,
) -> Option<api::ContextMapAnswer> {
    if (input.root.is_some() || input.continuation.is_some()) && input.revision.is_none() {
        return None;
    }
    let graph = Snapshot::read(
        row,
        &input.target,
        &input.execution_id,
        input.revision.as_deref(),
    )?;
    let ordered = graph.neighbourhood(input.root.as_deref(), input.depth)?;
    let page = page(
        input,
        &graph.revision,
        input.limit,
        input.continuation.as_deref(),
        ordered.len(),
    )?;
    // Emit each directed edge once, on the page that introduces the later
    // endpoint. This keeps links across page boundaries even at limit one.
    let mut edges = Vec::new();
    if input.root.is_some() {
        let positions: BTreeMap<_, _> = ordered
            .iter()
            .enumerate()
            .map(|(i, n)| (&n.id, i))
            .collect();
        for edge in &graph.edges {
            if let (Some(from), Some(to)) =
                (positions.get(&edge.from_id), positions.get(&edge.to_id))
            {
                if page.range.contains(from.max(to)) {
                    edges.push(edge.clone());
                }
            }
        }
    }
    let matched_nodes = u32::try_from(ordered.len()).ok()?;
    let nodes = ordered[page.range].iter().copied().cloned().collect();
    Some(api::ContextMapAnswer {
        domain: graph.domain,
        revision: graph.revision,
        scope: ContextScope::Authorized,
        coverage: page.coverage,
        continuation: page.continuation,
        matched_nodes,
        nodes,
        edges,
        vocabulary: graph.vocabulary,
    })
}

pub(super) fn query(
    input: &api::ContextQueryInput,
    row: Map<String, Value>,
) -> Option<api::ContextQueryAnswer> {
    if input.template != "related" || !matches!(input.direction.as_str(), "out" | "in") {
        return None;
    }
    let graph = Snapshot::read(
        row,
        &input.target,
        &input.execution_id,
        Some(&input.revision),
    )?;
    let nodes: BTreeMap<_, _> = graph.nodes.iter().map(|n| (&n.id, n)).collect();
    nodes.get(&input.root)?;
    let relation = graph.resolve(ContextVocabularyOf::Relation, &input.relation)?;
    let kind = match &input.kind {
        Some(name) => Some(graph.resolve(ContextVocabularyOf::Kind, name)?),
        None => None,
    };
    let tag = match &input.tag {
        Some(tag) if tag.len() <= MAX_BYTES && !tag.contains(char::is_control) => {
            Some(normalise(tag)?)
        }
        Some(_) => return None,
        None => None,
    };
    let mut rows = Vec::new();
    for edge in &graph.edges {
        let (root, neighbour) = if input.direction == "out" {
            (&edge.from_id, &edge.to_id)
        } else {
            (&edge.to_id, &edge.from_id)
        };
        if root != &input.root || edge.r#type != relation {
            continue;
        }
        let node = nodes.get(neighbour)?;
        if kind.is_some_and(|k| k != node.kind)
            || tag.as_ref().is_some_and(|t| !node.tags.contains(t))
        {
            continue;
        }
        rows.push(api::ContextQueryRow {
            edge_id: edge.id.clone(),
            from_id: edge.from_id.clone(),
            to_id: edge.to_id.clone(),
            relation: edge.r#type.clone(),
            direction: input.direction.clone(),
            edge_revision: edge.revision.clone(),
            node_id: node.id.clone(),
            node_revision: node.revision.clone(),
        });
    }
    let page = page(
        input,
        &graph.revision,
        input.limit,
        input.continuation.as_deref(),
        rows.len(),
    )?;
    Some(api::ContextQueryAnswer {
        domain: graph.domain,
        revision: graph.revision,
        scope: ContextScope::Authorized,
        coverage: page.coverage,
        continuation: page.continuation,
        rows: rows.drain(page.range).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REV: &str = "00000000-0000-4000-8000-000000000001";
    const OTHER: &str = "00000000-0000-4000-8000-000000000002";

    fn id(n: u32) -> String {
        format!("{n:026}")
    }

    fn node(n: u32, kind: &str) -> Value {
        json!({"id":id(n), "kind":kind, "title":format!("Node {n}"),
            "description":null, "revision":"2", "tags":[]})
    }

    fn edge(n: u32, from: u32, to: u32, relation: &str) -> Value {
        json!({"id":id(n), "from_id":id(from), "to_id":id(to), "type":relation, "revision":"3"})
    }

    fn snapshot() -> Map<String, Value> {
        let mut tagged = node(3, "test:Article");
        tagged["tags"] = json!(["z", "notes/new-post"]);
        serde_json::from_value(json!({
            "domain":"test", "revision":REV,
            "nodes":[node(6,"Collection"), tagged, node(4,"Concept"),
                     node(5,"Collection"), node(1,"Concept"), node(2,"Concept")],
            "edges":[edge(14,2,1,"test:links"), edge(12,5,4,"contains"),
                     edge(11,5,2,"contains"), edge(13,3,5,"test:links"),
                     edge(15,1,3,"test:links")],
            "vocabulary":[
                {"id":id(22),"of":"relation","defines":"test:links","alias":"Links to","revision":"4"},
                {"id":id(21),"of":"kind","defines":"test:Article","alias":"Article","revision":"5"}
            ]
        })).expect("snapshot")
    }

    fn collections() -> api::ContextMapInput {
        api::ContextMapInput {
            target: api::Target {
                server: "https://test.invalid".into(),
                domain: "test".into(),
            },
            execution_id: "test-exec".into(),
            root: None,
            depth: None,
            limit: None,
            revision: None,
            continuation: None,
        }
    }

    fn rooted() -> api::ContextMapInput {
        api::ContextMapInput {
            root: Some(id(5)),
            revision: Some(REV.into()),
            ..collections()
        }
    }

    fn related() -> api::ContextQueryInput {
        api::ContextQueryInput {
            target: collections().target,
            execution_id: "test-exec".into(),
            template: "related".into(),
            root: id(5),
            revision: REV.into(),
            relation: "contains".into(),
            direction: "out".into(),
            kind: None,
            tag: None,
            limit: None,
            continuation: None,
        }
    }

    fn node_ids(answer: &api::ContextMapAnswer) -> Vec<String> {
        answer.nodes.iter().map(|n| n.id.clone()).collect()
    }

    #[test]
    fn collections_are_pinned_and_empty_roots_survive() {
        let mut input = collections();
        input.limit = Some(1);
        let first = map(&input, snapshot()).expect("first");
        assert_eq!(node_ids(&first), [id(5)]);
        assert_eq!(first.coverage, ContextCoverage::Partial);
        assert!(first.edges.is_empty());
        assert_eq!(first.vocabulary[0].defines, "test:Article");
        let wire = json!(first);
        assert_eq!(wire["scope"], "authorized");
        assert_eq!(wire.as_object().expect("answer").len(), 9);
        assert_eq!(first.matched_nodes, 2);
        assert!(!wire.to_string().contains(&input.execution_id));

        input.continuation = first.continuation;
        assert!(map(&input, snapshot()).is_none());
        input.revision = Some(first.revision);
        let second = map(&input, snapshot()).expect("second");
        assert_eq!(node_ids(&second), [id(6)]);
        assert_eq!(second.matched_nodes, 2);
        assert_eq!(second.coverage, ContextCoverage::Complete);
        assert!(second.continuation.is_none());

        input.continuation = None;
        input.root = Some(id(6));
        let empty = map(&input, snapshot()).expect("isolated");
        assert_eq!(node_ids(&empty), [id(6)]);
        assert!(empty.edges.is_empty());
    }

    #[test]
    fn both_directions_breadth_first_once_per_cycle_even_on_single_node_pages() {
        let mut input = rooted();
        let one = map(&input, snapshot()).expect("default depth");
        assert_eq!(node_ids(&one), [id(5), id(2), id(3), id(4)]);
        assert_eq!(one.nodes[2].tags, ["notes/new-post", "z"]);
        assert_eq!(one.edges.len(), 3);
        input.depth = Some(2);
        let two = map(&input, snapshot()).expect("two hops");
        assert_eq!(node_ids(&two), [id(5), id(2), id(3), id(4), id(1)]);
        assert_eq!(two.edges.len(), 5);
        let mut shuffled = snapshot();
        for key in ["edges", "nodes", "vocabulary"] {
            shuffled[key].as_array_mut().expect("list").reverse();
        }
        assert_eq!(map(&input, shuffled.clone()), Some(two.clone()));
        input.limit = Some(1);
        let mut edges = Vec::new();
        for node in &two.nodes {
            let part = map(&input, shuffled.clone()).expect("page");
            assert_eq!(part.nodes, std::slice::from_ref(node));
            edges.extend(part.edges);
            input.continuation = part.continuation;
        }
        assert!(input.continuation.is_none());
        edges.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(edges, two.edges);
    }

    #[test]
    fn continuation_accepts_explicit_defaults() {
        let mut input = collections();
        let mut rows = snapshot();
        let nodes = rows["nodes"].as_array_mut().expect("nodes");
        nodes.extend((101..119).map(|n| node(n, "Collection")));
        let first = map(&input, rows.clone()).expect("first");
        assert_eq!(first.nodes.len(), 16);
        input.continuation = Some(first.continuation.expect("partial"));
        input.revision = Some(first.revision);
        input.limit = Some(16);
        input.depth = Some(0);
        let last = map(&input, rows).expect("rest");
        assert_eq!(last.nodes.len(), 4);
        assert_eq!(last.coverage, ContextCoverage::Complete);
    }

    #[test]
    fn map_refuses_stale_or_unbounded_requests_and_cursor_reuse() {
        let mut input = rooted();
        for (root, depth, revision) in [
            (None, Some(1), Some(REV)),
            (Some(id(5)), Some(0), Some(REV)),
            (Some(id(5)), Some(3), Some(REV)),
            (Some(id(5)), None, None),
            (Some(id(7)), None, Some(REV)),
            (None, None, Some(OTHER)),
        ] {
            let bad = api::ContextMapInput {
                root,
                depth,
                revision: revision.map(String::from),
                ..collections()
            };
            assert!(map(&bad, snapshot()).is_none());
        }
        for limit in [0, 33] {
            input.limit = Some(limit);
            assert!(map(&input, snapshot()).is_none());
        }
        input.limit = Some(1);
        input.continuation = map(&input, snapshot()).expect("page").continuation;
        let cursor = input.continuation.as_deref().expect("token");
        assert_eq!(cursor.len(), 64);
        assert!(!cursor.contains(&id(5)));
        let explicit_default = api::ContextMapInput {
            depth: Some(1),
            ..input.clone()
        };
        let expected = map(&input, snapshot()).expect("continuation");
        assert_eq!(map(&explicit_default, snapshot()), Some(expected));
        for change in [
            json!({"limit":2}),
            json!({"depth":2}),
            json!({"root":id(3)}),
            json!({"execution_id":"another"}),
            json!({"continuation":"bad"}),
        ] {
            let mut args = json!(input);
            args.as_object_mut()
                .expect("args")
                .extend(change.as_object().expect("changes").clone());
            assert!(map(&serde_json::from_value(args).expect("input"), snapshot()).is_none());
        }
        let mut changed = snapshot();
        changed.insert("revision".into(), json!(OTHER));
        input.revision = Some(OTHER.into());
        assert!(map(&input, changed).is_none());
    }

    #[test]
    fn incoming_resolves_names_and_normalises_tags_on_the_neighbour() {
        let mut input = related();
        input.direction = "in".into();
        input.relation = "Links to".into();
        input.kind = Some("Article".into());
        input.tag = Some(" #Notes / New Post ".into());
        let answer = query(&input, snapshot()).expect("incoming");
        assert_eq!(
            json!(answer),
            json!({
                "domain":"test","revision":REV,"scope":"authorized","coverage":"complete",
                "continuation":null,"rows":[{
                    "edge_id":id(13),"from_id":id(3),"to_id":id(5),"relation":"test:links",
                    "direction":"in","edge_revision":"3","node_id":id(3),"node_revision":"2"
                }]
            })
        );
        input.kind = Some("test:Article".into());
        input.relation = "test:links".into();
        assert_eq!(query(&input, snapshot()), Some(answer));
        input.tag = Some("notes".into());
        assert!(query(&input, snapshot())
            .expect("exact tag")
            .rows
            .is_empty());
        input.tag = None;
        input.kind = Some("Collection".into());
        assert!(query(&input, snapshot())
            .expect("wrong kind")
            .rows
            .is_empty());
    }

    #[test]
    fn outgoing_pages_bind_every_filter() {
        let mut input = related();
        input.kind = Some("Concept".into());
        input.limit = Some(1);
        let first = query(&input, snapshot()).expect("outgoing");
        assert_eq!(first.rows[0].node_id, id(2));
        assert_eq!(first.coverage, ContextCoverage::Partial);
        input.continuation = first.continuation;
        let last = query(&input, snapshot()).expect("next");
        assert_eq!(last.rows[0].node_id, id(4));
        assert_eq!(last.coverage, ContextCoverage::Complete);
        assert!(last.continuation.is_none());
        input.kind = None;
        assert!(query(&input, snapshot()).is_none());
    }

    #[test]
    fn query_refuses_ambiguous_aliases_wrong_namespaces_and_free_form_inputs() {
        let mut row = snapshot();
        row["vocabulary"]
            .as_array_mut()
            .expect("entries")
            .push(json!({
                "id":id(23),"of":"relation","defines":"test:other","alias":"Links to","revision":"1"
            }));
        for (field, value) in [
            ("relation", "Links to"),
            ("relation", "Article"),
            ("relation", "test:unknown"),
            ("kind", "Links to"),
            ("kind", "unknown"),
            ("direction", "both"),
            ("template", "MATCH"),
            ("root", "*"),
            ("revision", OTHER),
            ("tag", "###"),
        ] {
            let mut input = json!(related());
            input[field] = json!(value);
            assert!(
                query(&serde_json::from_value(input).expect("query"), row.clone()).is_none(),
                "{field}={value}"
            );
        }
        let mut input = related();
        input.relation = "test:links".into();
        assert!(query(&input, row).is_some());
    }

    #[test]
    fn only_the_hq_owner_projection_can_include_resources() {
        let mut row = snapshot();
        row["nodes"][2] = node(4, "Resource");
        let input = api::ContextQueryInput {
            kind: Some("Resource".into()),
            ..related()
        };
        assert!(map(&rooted(), row.clone()).is_none());
        assert!(query(&input, row.clone()).is_none());
        for bad in [
            json!(false),
            json!(null),
            json!(1),
            json!("true"),
            json!([]),
        ] {
            row.insert("owner_projection".into(), bad);
            assert!(map(&rooted(), row.clone()).is_none());
            assert!(query(&input, row.clone()).is_none());
        }
        row.insert("owner_projection".into(), json!(true));
        let page = map(&rooted(), row.clone()).expect("owner map");
        assert_eq!(page.nodes.last().expect("resource").kind, "Resource");
        let exact = query(&input, row.clone()).expect("owner query");
        assert_eq!(exact.rows.len(), 1);
        assert_eq!(exact.rows[0].node_id, id(4));
        assert!(!json!([page, exact])
            .to_string()
            .contains("owner_projection"));

        for kind in ["Tag", "Vocabulary", "Guidance", "unknown:Kind"] {
            row["nodes"][2] = node(4, kind);
            assert!(map(&rooted(), row.clone()).is_none(), "{kind}");
        }
        row["nodes"][2] = node(4, "Resource");
        row["nodes"][2]["locator"] = json!("private");
        assert!(map(&rooted(), row.clone()).is_none());
        row["nodes"][2] = node(4, "Resource");
        let padding = MAX_BYTES - canonical_len(&row);
        row["nodes"][2]["title"] = json!(format!("Node 4{}", "x".repeat(padding)));
        assert_eq!(canonical_len(&row), MAX_BYTES);
        assert!(map(&rooted(), row.clone()).is_some());
        row["nodes"][2]["title"] = json!(format!("Node 4!{}", "x".repeat(padding)));
        assert!(map(&rooted(), row).is_none());
    }

    #[test]
    fn malformed_snapshots_fail_closed_even_outside_the_page() {
        for (path, value) in [
            ("/domain", json!("elsewhere")),
            ("/revision", json!("123")),
            ("/nodes/1/id", json!(id(6))),
            ("/nodes/3/id", json!("bad")),
            ("/nodes/1/tags", json!(["z", "z"])),
            ("/nodes/1/revision", json!("0")),
            ("/nodes/1/title", json!("x".repeat(MAX_BYTES))),
            (
                "/nodes/1/tags",
                json!((0..33).map(|n| format!("t{n}")).collect::<Vec<_>>()),
            ),
            ("/edges/0/from_id", json!(id(99))),
            ("/edges/1/id", json!(id(13))),
            ("/edges/1/revision", json!("01")),
            ("/vocabulary/0/revision", json!(1)),
            ("/vocabulary/0/of", json!("property")),
            ("/vocabulary/0/defines", json!("test:missing")),
            ("/vocabulary/1/defines", json!("test:unrelated")),
            ("/nodes/0/kind", json!("Guidance")),
            ("/nodes/0/kind", json!("Resource")),
            ("/nodes/0/kind", json!("Vocabulary")),
            ("/vocabulary/1/id", json!(id(5))),
            ("/nodes/1", json!([id(3), "Concept", "Node", null, "2", []])),
        ] {
            let mut bad = json!(snapshot());
            *bad.pointer_mut(path).expect("fixture field") = value;
            let row = bad.as_object().expect("object");
            assert!(map(&collections(), row.clone()).is_none(), "{path}");
            assert!(query(&related(), row.clone()).is_none(), "{path}");
        }
        let mut bad = snapshot();
        bad["nodes"][1]["metadata"] = json!({});
        assert!(map(&collections(), bad).is_none());
    }
}
