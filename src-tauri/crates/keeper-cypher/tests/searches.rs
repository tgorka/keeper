//! The quick searches answer what trying every way answers: over small
//! graphs drawn by chance, what is reached and what is shortest is compared
//! with all the ways written out.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{ask_with, Drawing, Limits, LIMITS};
use keeper_cypher::{Graph, NoProcedures, Params};
use serde_json::json;

fn by_chance(seed: u64) -> Graph {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut below = |n: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(state >> 33).unwrap_or(0) % n
    };
    let mut d = Drawing::new();
    let nodes = 2 + below(5);
    for i in 0..nodes {
        d.node(
            &format!("n{i}"),
            "Resource",
            &format!("N{i}"),
            json!({"n": i}),
        );
    }
    // Loops, doubles and rounds are all likely.
    for i in 0..below(9) {
        let (from, to) = (below(nodes), below(nodes));
        let name = ["contains", "okf:links_to"][below(2)];
        d.relation(
            name,
            &format!("n{from}"),
            &format!("n{to}"),
            json!({"k": i % 3}),
        );
    }
    let known =
        d.0.knows_relation("contains")
            .knows_relation("okf:links_to");
    known.knows_relation_key("k").build()
}

fn answers(graph: &Graph, query: &str) -> Vec<Vec<String>> {
    // Writing every way out takes its steps.
    let limits = Limits {
        steps: 100_000_000,
        seconds: 60,
        ..LIMITS
    };
    let table = ask_with(graph, query, &Params::new(), &NoProcedures, &limits)
        .unwrap_or_else(|p| panic!("{query}: {p:?}"));
    assert!(!table.truncated, "{query}");
    table
        .rows
        .iter()
        .map(|row| row.iter().map(|v| v.to_text(graph)).collect())
        .collect()
}

#[test]
fn what_is_reached_is_what_some_way_ends_on() {
    for seed in 0..300 {
        let g = by_chance(seed);
        for (left, right) in [("-", "->"), ("<-", "-"), ("-", "-")] {
            for (length, all) in [
                ("*", "*1..9"),
                ("*0..", "*0..9"),
                ("*..3", "*1..3"),
                ("*0..2", "*0..2"),
                ("*..1", "*1..1"),
                (":links_to*", ":links_to*1..9"),
                ("* {k: 1}", "*1..9 {k: 1}"),
            ] {
                let quick = format!("MATCH (a){left}[{length}]{right}(b) RETURN DISTINCT a.n, b.n");
                // Named and read, every way is gone.
                let slow = format!("MATCH p = (a){left}[{all}]{right}(b) WITH a, b, length(p) AS l RETURN DISTINCT a.n, b.n, l");
                let quick: BTreeSet<_> = answers(&g, &quick).into_iter().collect();
                let slow: BTreeSet<_> = answers(&g, &slow)
                    .into_iter()
                    .map(|row| row[..2].to_vec())
                    .collect();
                assert_eq!(quick, slow, "seed {seed}: {left}[{length}]{right}");
                // The same between two nodes that are known, and as a
                // condition.
                for asked in [
                    format!("MATCH (a), (b) MATCH (a){left}[{length}]{right}(b) RETURN DISTINCT a.n, b.n"),
                    format!("MATCH (a), (b) WHERE EXISTS {{ (a){left}[{length}]{right}(b) }} RETURN a.n, b.n"),
                ] {
                    let known: BTreeSet<_> = answers(&g, &asked).into_iter().collect();
                    assert_eq!(known, slow, "seed {seed}: {asked}");
                }
            }
        }
    }
}

#[test]
fn the_shortest_way_is_no_longer_than_any_other() {
    for seed in 0..300 {
        let g = by_chance(seed);
        for (left, right) in [("-", "->"), ("<-", "-"), ("-", "-")] {
            for (length, filter) in [
                ("*", ""),
                ("*..2", ""),
                (":contains*", ""),
                ("*", "WHERE none(n IN nodes(p) WHERE n.n = 1)"),
                ("*", "WHERE all(r IN relationships(p) WHERE r.k < 2)"),
                ("*..9", "WHERE size([n IN nodes(p) WHERE n.n = 0]) = 1"),
                (
                    "*..1000000",
                    "WHERE size([n IN nodes(p) WHERE n.n = 0]) = 2",
                ),
            ] {
                let every = length.replace('*', if length.contains("..") { "*1" } else { "*1..9" });
                let slow = format!("MATCH p = (a){left}[{every}]{right}(b) {filter} WITH a, b, p WHERE a <> b RETURN a.n, b.n, length(p), count(*)");
                let mut least: BTreeMap<Vec<String>, (usize, usize)> = BTreeMap::new();
                for row in answers(&g, &slow) {
                    let number = |i: usize| -> usize { row[i].parse().expect("a number") };
                    let entry = least.entry(row[..2].to_vec()).or_insert((usize::MAX, 0));
                    *entry = (*entry).min((number(2), number(3)));
                }
                for (all, name) in [(false, "shortestPath"), (true, "allShortestPaths")] {
                    let quick = format!("MATCH p = {name}((a){left}[{length}]{right}(b)) {filter} RETURN a.n, b.n, length(p) AS l, count(*) AS c");
                    let quick: BTreeMap<Vec<String>, (usize, usize)> = answers(&g, &quick)
                        .into_iter()
                        .map(|row| {
                            let number = |i: usize| row[i].parse().expect("a number");
                            (row[..2].to_vec(), (number(2), number(3)))
                        })
                        .collect();
                    let expected: BTreeMap<_, _> = least
                        .iter()
                        .map(|(ends, (long, many))| {
                            (ends.clone(), (*long, if all { *many } else { 1 }))
                        })
                        .collect();
                    assert_eq!(
                        quick, expected,
                        "seed {seed}: {name} {left}[{length}]{right} {filter}"
                    );
                }
            }
        }
    }
}

/// The order a pattern is searched in never changes its answer: written from
/// either end, in one clause or in two, with its conditions anywhere.
#[test]
fn a_pattern_answers_the_same_however_it_is_written() {
    let same = [
        [
            "MATCH (a)-[r]->(b)-[s]->(c) WHERE a.n < c.n RETURN a.n, b.n, c.n",
            "MATCH (c)<-[s]-(b)<-[r]-(a) WHERE a.n < c.n RETURN a.n, b.n, c.n",
            "MATCH (a)-[r]->(b), (b)-[s]->(c) WHERE a.n < c.n RETURN a.n, b.n, c.n",
            "MATCH (b)-[s]->(c), (a)-[r]->(b) WITH a, b, c WHERE a.n < c.n RETURN a.n, b.n, c.n",
        ],
        [
            "MATCH (a)-->(b {n: 1}) RETURN a.n, b.n, 0",
            "MATCH (b {n: 1})<--(a) RETURN a.n, b.n, 0",
            "MATCH (a)-->(b) WHERE b.n = 1 RETURN a.n, b.n, 0",
            "MATCH (a), (b) WHERE b.n = 1 MATCH (a)-->(b) RETURN a.n, b.n, 0",
        ],
        [
            "MATCH (a)-[*1..2]-(b), (c) WHERE c.n = b.n + 1 RETURN a.n, b.n, c.n",
            "MATCH (c), (b)-[*1..2]-(a) WHERE b.n + 1 = c.n RETURN a.n, b.n, c.n",
            "MATCH (a)-[*1..2]-(b) MATCH (c {n: b.n + 1}) RETURN a.n, b.n, c.n",
            "MATCH (b) MATCH (c) WHERE c.n = b.n + 1 MATCH (b)-[*1..2]-(a) RETURN a.n, b.n, c.n",
        ],
    ];
    for seed in 0..200 {
        let g = by_chance(seed);
        for forms in &same {
            let mut first = answers(&g, forms[0]);
            first.sort();
            for form in &forms[1..] {
                let mut other = answers(&g, form);
                other.sort();
                assert_eq!(first, other, "seed {seed}: {form}");
            }
        }
    }
}
