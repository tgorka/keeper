//! Frozen synthetic discovery judgments. No human review or device qualification.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use keeper_core::notes::{
    chunk,
    derivation::{Index, V1, V2},
    evidence::encode,
    ranking::{rank, Graph, GraphEdge, GraphNode, Link, Ranked},
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

#[derive(Deserialize)]
struct Fixture {
    documents: Vec<Document>,
    questions: Vec<Question>,
    controls: Controls,
}

#[derive(Deserialize)]
struct Document {
    id: String,
    title: String,
    body: String,
    topic: String,
    description: String,
}

#[derive(Deserialize)]
struct Question {
    id: String,
    text: String,
    relevant: BTreeSet<String>,
}

#[derive(Deserialize)]
struct Controls {
    root: String,
    neighbour: String,
    edge: String,
    forbidden: String,
    adversarial: String,
    empty: String,
}

fn fixture() -> Fixture {
    let bytes = include_bytes!("../fixtures/evidence-v3.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "65c1d72c7bc8e80f4616522a6aeb3beb4591159e074c2eae923170986821c745"
    );
    let f: Fixture = serde_json::from_slice(bytes).expect("fixture schema");
    let mut ids = BTreeSet::new();
    let mut nodes = BTreeSet::new();
    let mut bodies = BTreeSet::new();
    assert_eq!(f.documents.len(), 16);
    for d in &f.documents {
        assert!(ids.insert(&d.id) && nodes.insert(&d.id) && nodes.insert(&d.topic));
        assert!(bodies.insert(&d.body) && chunk::chunk_body(&d.body).len() == 1);
    }
    assert_eq!(f.questions.len(), 100);
    let mut texts = BTreeSet::new();
    let mut cases = BTreeSet::new();
    for q in &f.questions {
        assert!(cases.insert(&q.id) && texts.insert(q.text.to_lowercase()));
        assert!(q.text.ends_with('?') && !q.relevant.is_empty());
        assert!(q.relevant.iter().all(|id| ids.contains(id)));
    }
    for lang in ["en", "pl"] {
        for i in 1..=50 {
            assert!(cases.contains(&format!("{lang}{i:02}")));
        }
    }
    f
}

fn graph(f: &Fixture) -> Graph {
    let mut g = Graph::default();
    for (i, d) in f.documents.iter().enumerate() {
        g.nodes.push(GraphNode {
            id: d.id.clone(),
            title: d.title.clone(),
            description: None,
        });
        g.nodes.push(GraphNode {
            id: d.topic.clone(),
            title: d.topic.clone(),
            description: Some(d.description.clone()),
        });
        g.edges.push(GraphEdge {
            id: format!("e{:02}", i + 1),
            from_id: d.id.clone(),
            to_id: d.topic.clone(),
            relation: "contains".into(),
        });
        g.links.push(Link {
            entry_id: d.id.clone(),
            node_id: d.id.clone(),
        });
    }
    g
}

fn admit(index: &mut Index, profile: &str, id: &str, title: &str, body: &str, count: usize) {
    let chunks = chunk::chunk_body(body);
    assert_eq!(chunks.len(), count);
    let artifacts: BTreeMap<_, _> = chunks
        .iter()
        .map(|c| {
            let input = chunk::embedding_text(title, c);
            (
                format!("{:x}", Sha256::digest(&input)),
                encode(profile, &input).expect("body vector"),
            )
        })
        .collect();
    assert_eq!(artifacts.len(), count);
    index
        .accept(id, "1", title, body, profile, &artifacts)
        .expect("admission");
    assert_eq!(
        index.vectors(id, "1", profile).expect("vectors").len(),
        count
    );
}

fn snapshot(f: &Fixture, profile: &str) -> Index {
    let mut index = Index::memory("synthetic", "festival").expect("memory index");
    for d in &f.documents {
        admit(&mut index, profile, &d.id, &d.title, &d.body, 1);
    }
    index
}

fn validate(f: &Fixture, rows: &[Ranked], mode: usize) {
    assert!(rows.len() <= 5);
    let mut seen = BTreeSet::new();
    for r in rows {
        assert!(seen.insert(&r.entry_id) && r.revision == "1");
        assert!(r.lexical || r.semantic || r.graph);
        assert!((mode > 0 || !r.semantic) && (mode == 2 || !r.graph));
        let d = f
            .documents
            .iter()
            .find(|d| d.id == r.entry_id)
            .expect("admitted source");
        if r.ordinal == 0 {
            assert_eq!((r.byte_start, r.byte_end), (0, 0));
        } else {
            assert!(chunk::chunk_body(&d.body).iter().any(|c| (
                c.ordinal,
                c.byte_start,
                c.byte_end
            ) == (
                r.ordinal,
                r.byte_start,
                r.byte_end
            )));
        }
    }
}

#[test]
fn separate_controls() {
    let f = fixture();
    let c = &f.controls;
    let mut g = graph(&f);
    let out = g.related(&c.root, "contains", "out").expect("known root");
    assert_eq!(out.edge_ids, [c.edge.as_str()]);
    assert_eq!(out.neighbour_ids, [c.neighbour.as_str()]);
    assert!(g
        .related(&c.root, "contains", "in")
        .expect("known root")
        .edge_ids
        .is_empty());
    assert!(g.related(&c.forbidden, "contains", "out").is_none());
    // A dangling link cannot admit a source even on a direct graph match.
    g.nodes.push(GraphNode {
        id: c.forbidden.clone(),
        title: c.forbidden.clone(),
        description: None,
    });
    g.links.push(Link {
        entry_id: c.forbidden.clone(),
        node_id: c.forbidden.clone(),
    });
    for profile in [V1, V2] {
        let index = snapshot(&f, profile);
        for text in [&c.empty, &c.forbidden, &c.adversarial] {
            let fallback = rank(&index, text, None, Some(&g), 5).expect("fallback");
            validate(&f, &fallback, 2);
            assert!(fallback.iter().all(|r| !r.semantic));
            if text != &c.adversarial {
                assert!(fallback.is_empty());
            }
            if !text.is_empty() {
                let v = encode(profile, text).expect("control vector");
                let rows = rank(&index, text, Some((profile, &v)), Some(&g), 5).expect("control");
                validate(&f, &rows, 2);
            }
        }
    }
}

fn emit(record: serde_json::Value) {
    writeln!(std::io::stdout().lock(), "{record}").expect("metrics");
}

#[test]
fn discovery_hit_at_five() {
    let f = fixture();
    let g = graph(&f);
    let mut baseline = BTreeMap::new();
    let mut regressions = Vec::new();
    for profile in [V1, V2] {
        let index = snapshot(&f, profile);
        let mut hits: [BTreeSet<&str>; 3] = Default::default();
        let mut contributed = [false; 3];
        for q in &f.questions {
            let vector = encode(profile, &q.text).expect("query vector");
            for (mode, set) in hits.iter_mut().enumerate() {
                let run = |limit| {
                    rank(
                        &index,
                        &q.text,
                        (mode > 0).then_some((profile, vector.as_slice())),
                        (mode == 2).then_some(&g),
                        limit,
                    )
                    .expect("rank")
                };
                let rows = run(5);
                assert!(rows == run(5), "unstable ranking");
                validate(&f, &rows, mode);
                contributed[mode] |= rows.iter().any(|r| [r.lexical, r.semantic, r.graph][mode]);
                if mode == 0 {
                    let prior = baseline.entry(&q.id).or_insert_with(|| rows.clone());
                    assert!(*prior == rows, "profile-dependent baseline");
                }
                if rows.iter().any(|r| q.relevant.contains(&r.entry_id)) {
                    set.insert(&q.id);
                } else if let Some(old) = baseline[&q.id]
                    .iter()
                    .position(|r| q.relevant.contains(&r.entry_id))
                {
                    let all = run(f.documents.len());
                    assert!(all.starts_with(&rows));
                    let (new, r) = all
                        .iter()
                        .enumerate()
                        .find(|(_, r)| q.relevant.contains(&r.entry_id))
                        .expect("retained lexical candidate");
                    emit(
                        json!({"case":q.id,"profile":profile,"mode":mode,"before":old+1,"after":new+1,"semantic":r.semantic,"graph":r.graph}),
                    );
                }
            }
        }
        assert!(contributed.into_iter().all(|v| v));
        for (mode, set) in hits.iter().enumerate() {
            for lang in ["en", "pl", "all"] {
                let subset = |s: &BTreeSet<&str>| {
                    s.iter()
                        .filter(|id| lang == "all" || id.starts_with(lang))
                        .map(|id| id.to_string())
                        .collect::<BTreeSet<_>>()
                };
                let actual = subset(set);
                let base = subset(&hits[0]);
                let n = if lang == "all" { 100 } else { 50 };
                let label = ["lexical", "vectors", "graph"][mode];
                let pct = 100 * actual.len() / n;
                // Keep both vector-only shortfalls visible. Full ranking must
                // also track improvements to the measured overall BM25 score.
                let minimum = match (mode, lang, profile) {
                    (0, "en", _) => 76,
                    (0, "pl", _) => 84,
                    (1, "en", V1) => 72,
                    (1, "pl", V1) => 84,
                    (1, "en", V2) => 70,
                    (1, "pl", V2) => 82,
                    (2, "all", _) => 80.max(100 * base.len() / n),
                    _ => 0,
                };
                if pct < minimum {
                    regressions.push(format!("{profile} {label} {lang} {pct}% below {minimum}%"));
                }
                emit(json!({"profile":profile,"mode":label,"lang":lang,"n":n,
                    "hit5_pct":pct,
                    "delta_pp":(actual.len() as i32-base.len() as i32)*100/n as i32,
                    "gains":actual.difference(&base).count(),"lost_ids":base.difference(&actual).collect::<Vec<_>>()}));
            }
        }
    }
    // Report both profiles even if the first one misses a floor.
    assert!(regressions.is_empty(), "Hit@5 regressions {regressions:?}");
}

// Fresh index per sample in one process. Include admission, graph creation,
// encoding and first full retrieval. Exclude teardown and result validation.
#[test]
#[ignore = "local cold snapshot measurements only, set V3_PROFILE"]
fn cold_snapshot() {
    use std::time::Instant;
    let profile = std::env::var("V3_PROFILE").expect("V3_PROFILE");
    let profile = profile.as_str();
    assert!(matches!(profile, V1 | V2));
    let f = fixture();
    let mut times = Vec::with_capacity(30);
    for i in 1..=30 {
        let text = &f.questions[i * 6 % 96 + i % 3 + 3 * (i % 2)].text;
        let start = Instant::now();
        let index = snapshot(&f, profile);
        let g = graph(&f);
        let vector = encode(profile, text).expect("query vector");
        let rows = rank(&index, text, Some((profile, &vector)), Some(&g), 5).expect("first rank");
        times.push(start.elapsed().as_nanos());
        assert!(!rows.is_empty());
        validate(&f, &rows, 2);
    }
    times.sort_unstable();
    emit(json!({
        "profile": profile, "chunks": f.documents.len(), "stage": "cold_snapshot",
        "n": times.len(), "p50_ns": times[14], "p95_ns": times[28]
    }));
}

// One profile and scale per process. Scale body chunks, keep the graph fixed.
// The 16 discovery sources stay intact alongside unrelated archive sections.
#[test]
#[ignore = "local warm measurements only, set V3_CHUNKS and V3_PROFILE"]
fn warm_index() {
    use std::time::Instant;
    let profile = std::env::var("V3_PROFILE").expect("V3_PROFILE");
    let profile = profile.as_str();
    assert!(matches!(profile, V1 | V2));
    let count: usize = std::env::var("V3_CHUNKS")
        .expect("V3_CHUNKS")
        .parse()
        .expect("scale");
    assert!(matches!(count, 1000 | 10000 | 100000));
    let f = fixture();
    let g = graph(&f);
    let mut index = snapshot(&f, profile);
    for start in (f.documents.len()..count).step_by(100) {
        let end = (start + 100).min(count);
        let body=(start..end).map(|i|format!("# Batch {i}\nArchived ceramic samples from kiln {i} passed the annual inspection.\n")).collect::<String>();
        admit(
            &mut index,
            profile,
            &format!("archive{start}"),
            "Inventory",
            &body,
            end - start,
        );
    }
    let mut samples: [Vec<u128>; 4] = Default::default();
    // Alternate languages, rotate mode order and discard the first round.
    for i in 0..=30 {
        let text = &f.questions[i * 6 % 96 + i % 3 + 3 * (i % 2)].text;
        let start = Instant::now();
        let vector = encode(profile, text).expect("query vector");
        let elapsed = start.elapsed();
        if i > 0 {
            samples[0].push(elapsed.as_nanos());
        }
        for j in 0..3 {
            let mode = (i + j) % 3;
            let start = Instant::now();
            let rows = rank(
                &index,
                text,
                (mode > 0).then_some((profile, &vector)),
                (mode == 2).then_some(&g),
                5,
            )
            .expect("warm rank");
            let elapsed = start.elapsed();
            assert!(rows.len() <= 5);
            if i > 0 {
                samples[mode + 1].push(elapsed.as_nanos());
            }
        }
    }
    for (label, mut times) in ["encode", "lexical", "vectors", "graph"]
        .into_iter()
        .zip(samples)
    {
        times.sort_unstable();
        emit(
            json!({"profile":profile,"chunks":count,"stage":label,"n":times.len(),
            "p50_ns":times[14],"p95_ns":times[28]}),
        );
    }
}

/// A search and one 32-section backfill start together on separate SQLite
/// connections in each round. The persistent local index is distinct from
/// the one-shot, online evidence packet. No model, network or real data.
#[test]
#[ignore = "local contention measurement only, set V3_PROFILE"]
fn concurrent_backfill() {
    use std::time::Instant;
    let profile = std::env::var("V3_PROFILE").expect("V3_PROFILE");
    let profile = profile.as_str();
    assert!(matches!(profile, V1 | V2));
    let f = fixture();
    let g = graph(&f);
    let dir = tempfile::tempdir().expect("disposable index");
    let open = || Index::open(dir.path(), "synthetic", "backfill").expect("local index");
    let mut writer = open();
    for d in &f.documents {
        admit(&mut writer, profile, &d.id, &d.title, &d.body, 1);
    }
    let reader = open();
    let mut times = Vec::with_capacity(30);
    for i in 0..=30 {
        let text = &f.questions[i * 6 % 96 + i % 3 + 3 * (i % 2)].text;
        let vector = encode(profile, text).expect("query vector");
        let body = (0..32)
            .map(|n| format!("# Batch {i}-{n}\nArchive inventory {i}-{n}.\n"))
            .collect::<String>();
        let start = std::sync::Barrier::new(2);
        let (elapsed, rows) = std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                admit(
                    &mut writer,
                    profile,
                    &format!("archive{i}"),
                    "Samples",
                    &body,
                    32,
                );
            });
            start.wait();
            let begin = Instant::now();
            let rows = rank(&reader, text, Some((profile, &vector)), Some(&g), 5)
                .expect("concurrent read");
            (begin.elapsed().as_nanos(), rows)
        });
        assert!(!rows.is_empty() && rows.iter().all(|hit| hit.revision == "1"));
        if i > 0 {
            times.push(elapsed);
        }
    }
    times.sort_unstable();
    emit(
        json!({"profile":profile,"stage":"concurrent_backfill","n":times.len(),
        "p50_ns":times[14],"p95_ns":times[28]}),
    );
}
