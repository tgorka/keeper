use super::*;
use derivation::{V1, V2};

fn axis(i: usize) -> Vec<f32> {
    let mut v = vec![0.; 16];
    v[i] = 1.;
    v
}

fn edge(id: &str, from: &str, to: &str) -> GraphEdge {
    GraphEdge {
        id: id.into(),
        from_id: from.into(),
        to_id: to.into(),
        relation: "contains".into(),
    }
}

fn graph() -> Graph {
    Graph {
        nodes: ["a", "b", "c"]
            .map(|id| GraphNode {
                id: id.into(),
                title: id.into(),
                description: None,
            })
            .to_vec(),
        links: ["a", "b", "c"]
            .map(|id| Link {
                entry_id: id.into(),
                node_id: id.into(),
            })
            .to_vec(),
        edges: vec![
            edge("2", "c", "b"),
            edge("1", "c", "b"),
            edge("1", "c", "b"),
            edge("3", "b", "c"),
            edge("4", "b", "a"),
            edge("5", "c", "missing"),
        ],
    }
}

#[test]
fn structural_is_exact_directional_and_independent_of_discovery() {
    let mut g = graph();
    let out = g.related("c", "contains", "out").expect("root");
    assert_eq!(out.edge_ids, ["1", "2"]);
    assert_eq!(out.neighbour_ids, ["b"]);
    assert_eq!(
        g.related("c", "contains", "in").expect("root").edge_ids,
        ["3"]
    );
    for relation in ["sources", "demo:empty"] {
        let empty = g.related("c", relation, "out").expect("valid relation");
        assert!(empty.edge_ids.is_empty() && empty.neighbour_ids.is_empty());
    }
    assert!(g.related("missing", "contains", "in").is_none());
    assert!(g.related("c", "contains", "both").is_none());
    assert!(g.related("c", "MATCH (n)", "out").is_none());
    g.edges.reverse();
    assert_eq!(g.related("c", "contains", "out"), Some(out));
}

#[test]
fn projected_tags_are_neither_exact_relations_nor_discovery_edges() {
    let mut g = graph();
    assert!(g.related("a", "HAS_TAG", "out").is_none());
    let mut forged = edge("6", "a", "c");
    forged.relation = "HAS_TAG".into();
    g.edges.push(forged);
    assert!(g.related("a", "HAS_TAG", "out").is_none());
    let admitted = BTreeSet::from(["a".into(), "b".into(), "c".into()]);
    assert_eq!(g.discovery("a", &admitted), ["a", "b"]);
}

#[test]
fn graph_folds_direct_matches_and_stops_after_one_hop() -> Result<(), Error> {
    let mut index = Index::memory("one", "allowed")?;
    for id in ["b", "c", "a"] {
        index.accept(id, "2", "title", "passage", V1, &BTreeMap::new())?;
    }
    let mut g = graph();
    g.nodes[2].description = Some("Łódź".into());
    g.links.push(g.links[2].clone());
    g.links.push(Link {
        node_id: "c".into(),
        entry_id: "unknown".into(),
    });
    let rows = rank(&index, "lodz", None, Some(&g), 5)?;
    assert_eq!(
        rows.iter().map(|h| h.entry_id.as_str()).collect::<Vec<_>>(),
        ["c", "b"]
    );
    assert!(rows
        .iter()
        .all(|h| h.graph && !h.semantic && !h.lexical && h.ordinal == 1));
    g.edges.reverse();
    assert_eq!(rank(&index, "lodz", None, Some(&g), 1)?, rows[..1]);
    assert!(rank(&index, "", None, Some(&g), 5)?.is_empty());
    index.purge("c")?;
    assert_eq!(rank(&index, "lodz", None, Some(&g), 5)?, rows[1..]);
    Ok(())
}

#[test]
fn isolated_memory_and_unavailable_queries_preserve_bm25() -> Result<(), Error> {
    assert!(matches!(Index::memory(" ", "x"), Err(Error::Identity)));
    let mut index = Index::memory("one", "allowed")?;
    assert!(index.db.conn.path().unwrap_or_default().is_empty());
    index.apply("only", "1", "Beacon", "other")?;
    index.encode_missing("only", "1", V1, |_| Some(axis(0)))?;
    let fresh = Index::memory("one", "allowed")?;
    assert!(rank(&fresh, "Beacon", None, None, 1)?.is_empty());
    let lexical = rank(&index, "Beacon", None, None, 5)?;
    assert_eq!(lexical.len(), 1);
    assert!(lexical[0].lexical && !lexical[0].semantic && !lexical[0].graph);
    assert_eq!(lexical[0].ordinal, 0);
    for (profile, q) in [
        (V2, axis(0)),
        ("unknown", axis(0)),
        (V1, vec![1.]),
        (V1, vec![0.; 16]),
        (V1, vec![f32::NAN; 16]),
    ] {
        assert_eq!(
            rank(&index, "Beacon", Some((profile, &q)), None, 5)?,
            lexical
        );
    }
    assert!(rank(&index, "Beacon", None, None, 0)?.is_empty());
    Ok(())
}

#[test]
fn positive_cosines_vote_once_before_pool_cutoff_and_ties_use_id() -> Result<(), Error> {
    let mut index = Index::memory("one", "allowed")?;
    for (id, vector) in [
        ("z", axis(0)),
        ("a", axis(0)),
        ("zero", axis(1)),
        ("negative", axis(0).into_iter().map(|n| -n).collect()),
    ] {
        index.apply(
            id,
            "1",
            "title",
            &"# Repeat\npassage\n".repeat(VECTOR_POOL + 1),
        )?;
        index.encode_missing(id, "1", V1, |_| Some(vector.clone()))?;
    }
    let hits = rank(&index, "absent", Some((V1, &axis(0))), None, 5)?;
    assert_eq!(
        hits.iter().map(|h| h.entry_id.as_str()).collect::<Vec<_>>(),
        ["a", "z"]
    );
    assert!(hits
        .iter()
        .all(|h| h.ordinal == 1 && h.semantic && !h.lexical && !h.graph));
    index.activate(V2)?;
    assert!(rank(&index, "absent", Some((V1, &axis(0))), None, 5)?.is_empty());
    Ok(())
}

#[test]
fn fusion_uses_current_utf8_range_even_with_partial_vectors() -> Result<(), Error> {
    let mut index = Index::memory("one", "allowed")?;
    let section = "# Light\nbeacon\n";
    let prefix = "# Ice\nśnieg\n";
    index.apply("a", "1", "beacon", "other")?;
    index.apply("c", "1", "title", section)?;
    index.encode_missing("c", "1", V1, |_| Some(axis(0)))?;
    index.apply("c", "2", "title", &format!("{prefix}{section}"))?;
    let mut g = graph();
    g.nodes[2].title = "Beacon".into();
    let hits = rank(&index, "beacon", Some((V1, &axis(0))), Some(&g), 1)?;
    assert_eq!(
        hits,
        [Ranked {
            entry_id: "c".into(),
            revision: "2".into(),
            ordinal: 2,
            byte_start: prefix.len(),
            byte_end: prefix.len() + section.len(),
            lexical: true,
            semantic: true,
            graph: true
        }]
    );
    Ok(())
}

#[test]
fn discovery_caps_do_not_cap_structural_counts() {
    let mut g = Graph::default();
    g.nodes.push(GraphNode {
        id: "root".into(),
        title: "delta".into(),
        description: None,
    });
    let mut admitted = BTreeSet::new();
    for i in (0..150).rev() {
        let id = format!("leaf{i:03}");
        g.nodes.push(GraphNode {
            id: id.clone(),
            title: "leaf".into(),
            description: None,
        });
        g.edges.push(edge(&id, "root", &id));
        g.links.push(Link {
            node_id: id.clone(),
            entry_id: id.clone(),
        });
        admitted.insert(id);
    }
    let hits = g.discovery("delta", &admitted);
    assert_eq!(hits.len(), 128);
    assert_eq!(hits[0], "leaf000");
    let exact = g.related("root", "contains", "out").expect("root");
    assert_eq!(exact.edge_ids.len(), 150);
    assert_eq!(exact.neighbour_ids.len(), 150);
}
