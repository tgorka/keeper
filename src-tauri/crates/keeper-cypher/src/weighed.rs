//! What things really take, beside what a query is charged for them: every
//! limit on memory is only as good as the numbers it adds up.
//!
//! The allocator of this crate's own tests counts the bytes asked of it, by
//! the whole process: nextest gives each test one, and elsewhere one lock
//! lets one test measure at a time, and what comes out wrong is weighed again
//! ([`always`]). The allocator's own share is no part of that count, nor of
//! the charge here ([`heap`](crate::budget::heap)). A list that grows is
//! counted at its new size alone, not with the old one it may be moved from;
//! what is charged for that is not seen.

use std::alloc::System;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use cap::Cap;
use serde_json::json;

use crate::budget::{Budget, Meter};
use crate::check::Against;
use crate::eval::Run;
use crate::graph::{Graph, Lookups};
use crate::problem::Fallible;
use crate::procedures::NoProcedures;
use crate::value::Value;
use crate::{ready, run, Params};

#[global_allocator]
static MEMORY: Cap<System> = Cap::new(System, usize::MAX);

/// Held by a test while it measures.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What is taken from here on. The most there has ever been cannot be
/// forgotten, so as much is asked for as is missing to it, and never touched:
/// whatever is taken now is more than ever before.
struct Since {
    before: usize,
    _filling: Vec<u8>,
}

impl Since {
    fn now() -> Self {
        let missing = MEMORY.max_allocated().saturating_sub(MEMORY.allocated());
        let filling = Vec::with_capacity(missing);
        Self {
            before: MEMORY.allocated(),
            _filling: filling,
        }
    }

    /// What is held now, and the most there was.
    fn taken(&self) -> (usize, usize) {
        let now = MEMORY.allocated().saturating_sub(self.before);
        (now, MEMORY.max_allocated().saturating_sub(self.before))
    }
}

/// What `weigh` finds wrong each time of five: under `cargo test` the crate's
/// other tests ask for memory and give it back meanwhile.
fn always(weigh: impl Fn() -> Option<String>) -> Option<String> {
    let mut wrong = weigh();
    for _ in 1..5 {
        wrong = wrong.and_then(|_| weigh());
    }
    wrong
}

/// Whether `counted` is `real`, but for one part in twenty.
fn as_much(counted: usize, real: usize) -> bool {
    counted.abs_diff(real) * 20 <= real
}

/// A folder with files that link to each other in a round.
fn graph() -> Graph {
    let mut graph = Graph::builder();
    let props = |i: i64| {
        let title = Value::from(format!("Thing {i}"));
        let tags = Value::from_json(&json!(["one", "two"]));
        [("id", Value::Int(i)), ("title", title), ("tags", tags)]
    };
    let folder = graph.node("Folder", props(0));
    let files: Vec<_> = (1..=60).map(|i| graph.node("File", props(i))).collect();
    for (i, file) in files.iter().enumerate() {
        graph.relation("holds", folder, *file, []);
        graph.relation("links", *file, files[(i + 1) % files.len()], []);
    }
    graph.build()
}

/// What `query` answers; then what it holds with its answer in hand, and the
/// most it held: by the allocator, and by the query's own count.
fn measure(graph: &Graph, query: &str, params: &Params) -> (Fallible<usize>, [(usize, usize); 2]) {
    let clock = || Duration::ZERO;
    let budget = Budget {
        steps: u64::MAX,
        rows: usize::MAX,
        bytes: 1 << 30,
        answers: usize::MAX,
        printed: usize::MAX,
        hops: 15,
        deadline: Duration::MAX,
        clock: &clock,
        cancelled: None,
        now_ms: 0,
        seed: 1,
    };
    let against = Against {
        graph,
        params,
        procedures: &NoProcedures,
    };
    let (mut meter, mut lookups) = (Meter::new(&budget), Lookups::default());
    let checked = ready(query, against, &mut meter, &mut lookups);
    let checked = checked.unwrap_or_else(|p| panic!("{query}: {p:?}"));
    let mut running = Run::new(graph, &NoProcedures, (meter, lookups));
    let since = Since::now();
    let table = run::answer(&mut running, &checked);
    let ((held, highest), (now, most)) = (since.taken(), running.meter.held());
    let weighed = [(held, now), (highest, most)];
    (table.map(|table| table.rows.len()), weighed)
}

fn weigh(graph: &Graph, query: &str) -> [(usize, usize); 2] {
    let (answer, weighed) = measure(graph, query, &Params::new());
    answer.unwrap_or_else(|p| panic!("{query}: {p:?}"));
    weighed
}

/// What is wrong with the charge for `value`, many of which `query` keeps.
fn kept(graph: &Graph, query: &str, value: &str) -> Option<String> {
    always(|| {
        let [(real, counted), _] = weigh(graph, query);
        println!("{real:>9} {counted:>9}  {value}");
        (!as_much(counted, real)).then(|| format!("{value}: {counted} for {real}"))
    })
}

/// Whatever a query makes is charged for as what it asks of the allocator.
#[test]
fn a_value_is_charged_what_it_takes() {
    let _alone = alone();
    let graph = graph();
    let mut wrong = Vec::new();
    for value in [
        "toString(x)",
        "'abcdefghijklmnopqrstuvwxyz' + x",
        "reduce(s = 'ab', i IN range(1, 10) | s + s)",
        "toUpper('straße' + x)",
        "reverse('zażółć ' + x)",
        "substring('zażółć gęślą jaźń', x % 7, 9)",
        "replace('abab' + x, 'a', 'xyz')",
        "[x]",
        "[x, x, x]",
        "[x] + x + [x, x]",
        "[[x], [x, [x]]]",
        "range(1, x % 40)",
        "tail(range(0, x % 40))",
        "[i IN range(1, x % 40) WHERE i % 2 = 0]",
        "split('a b c d e', ' ')",
        "{a: x}",
        "{a: x, b: x}",
        "{a: x, b: x, c: x, d: x, e: x, f: x, g: x}",
        "{a: {b: {c: x}}}",
        "[{a: x}, {a: x}]",
        "duration({days: x})",
        "duration('P3D') * x",
        "duration('P3D') + duration('P3D')",
        "-duration('P3D')",
        "duration.between(date(), date() + duration({days: x}))",
        "[duration({days: x})]",
        "date() + duration({days: x})",
        "datetime()",
    ] {
        let query = format!("RETURN [x IN range(1, 2000) | {value}] AS all");
        wrong.extend(kept(&graph, &query, value));
    }
    for value in [
        "p",
        "nodes(p)",
        "relationships(p)",
        "r",
        "labels(a)",
        "keys(a)",
        "properties(a)",
        "a {.*}",
        "a {.*, b: b.title}",
        "a {.title}",
        "[(b)-[:links]->(c) | c.title]",
    ] {
        let query =
            format!("MATCH p = (a:File)-[r:links*0..4]->(b) RETURN collect({value}) AS all");
        wrong.extend(kept(&graph, &query, value));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What a query is given counts too: the shortest JSON there is grows most.
#[test]
fn a_parameter_is_charged_what_it_takes() {
    let _alone = alone();
    let mut wrong = Vec::new();
    for item in [
        "1",
        "[]",
        "{}",
        r#""""#,
        r#""a longer text than that""#,
        r#"{"a":1}"#,
        "[[1,2],3]",
    ] {
        let json = format!("[{}]", vec![item; 5_000].join(","));
        let json: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
        wrong.extend(always(|| {
            let since = Since::now();
            let value = Value::from_json(&json);
            let (real, counted) = (since.taken().0, value.weight());
            println!("{real:>9} {counted:>9}  {item}");
            (!as_much(counted, real)).then(|| format!("{item}: {counted} for {real}"))
        }));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same for what the clauses keep, and at the moment there is most of
/// it: a table is made anew as it grows, and both are there meanwhile. No
/// less is charged, and often more: a table is never full.
#[test]
fn a_clause_is_charged_the_most_it_ever_takes() {
    let _alone = alone();
    let graph = graph();
    let mut wrong = Vec::new();
    for query in [
        "UNWIND range(1, 20000) AS x WITH x ORDER BY -x RETURN count(x)",
        // The list of rows has just grown, and is half empty.
        "UNWIND range(1, 16400) AS x WITH x ORDER BY -x RETURN count(x)",
        "UNWIND range(1, 20000) AS x WITH x, {a: x} AS m ORDER BY m, x, -x RETURN count(x)",
        "UNWIND range(1, 20000) AS x WITH DISTINCT x RETURN count(x)",
        "UNWIND range(1, 20000) AS x WITH DISTINCT x, x + 1 AS y, 'a' + x AS z RETURN count(x)",
        "UNWIND range(1, 20000) AS x WITH x, count(*) AS c RETURN count(c)",
        "UNWIND range(1, 20000) AS x WITH x, count(*) AS c, sum(x) AS s, avg(x) AS a, min(x) AS l RETURN count(c)",
        "UNWIND range(1, 20000) AS x WITH x, collect(x) AS c RETURN count(c)",
        "UNWIND range(1, 20000) AS x WITH x, collect(DISTINCT x) AS c RETURN count(c)",
        "UNWIND range(1, 20000) AS x WITH x % 10 AS k, collect(x) AS c RETURN count(c)",
        "UNWIND range(1, 20000) AS x RETURN count(DISTINCT x) AS c, count(DISTINCT 'a' + x) AS d",
        "UNWIND range(1, 20000) AS x RETURN percentileCont(x, 0.3) AS c, max({a: x}) AS m",
        "UNWIND range(1, 20000) AS x WITH toString(x) AS s RETURN size(collect(s)) AS c",
        "CALL { UNWIND range(1, 20000) AS x RETURN x UNION UNWIND range(5, 20050) AS x RETURN x } RETURN count(x)",
        "RETURN size([x IN range(1, 100000) | toString(x)]) AS s",
        "RETURN size(split(reduce(s = 'a b ', i IN range(1, 14) | s + s), ' ')) AS s",
        "RETURN size(toUpper(reduce(s = 'straße', i IN range(1, 14) | s + s))) AS s",
        "RETURN size(toLower(reduce(s = 'İİİİ', i IN range(1, 14) | s + s))) AS s",
        "RETURN size(reverse(reduce(s = 'gęśl', i IN range(1, 14) | s + s))) AS s",
        "MATCH p = shortestPath((a)-[*]-(b)) WITH p ORDER BY length(p) RETURN count(p)",
        "MATCH p = (a)-[:links*..12]->(b) WITH p, nodes(p) AS n ORDER BY length(p) RETURN count(p)",
        "MATCH (a)-[*]-(b) RETURN count(DISTINCT b) AS c",
        "UNWIND range(1, 50) AS x MATCH (n) WHERE n.title =~ ('(?i).*g ' + x + '\\\\w?') RETURN count(n)",
        "WITH reduce(s = '', i IN range(1, 1000) | s + '()') AS p, reduce(s = 'é', i IN range(1, 6) | s + s) AS t UNWIND range(1, 16) AS k RETURN count(t =~ (p + '.*\\\\b.*' + k)) AS x",
    ] {
        wrong.extend(always(|| {
            let [_, (real, counted)] = weigh(&graph, query);
            println!("{real:>9} {counted:>9}  {query}");
            // A few hundred bytes are the row's and the answer's.
            (counted + 4_000 < real).then(|| format!("{query}: {counted} for {real}"))
        }));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A pattern is read with no more than is asked for before, whatever is in
/// its 4 KiB, and as many classes of many letters as it may have: nothing can
/// stop it meanwhile. How long that takes is printed.
#[test]
fn reading_a_pattern_takes_what_is_asked_for() {
    let _alone = alone();
    let graph = graph();
    let mut wrong = Vec::new();
    for (first, piece) in [
        ("", "a"),
        ("", "ż"),
        ("", "()"),
        ("", r"\w"),
        ("", r"\W"),
        ("(?i)", r"\W"),
        ("(?i)", r"\w"),
        ("", r"\D"),
        ("", r"\PL"),
        ("(?i)", r"\PL"),
        ("", r"[\w--a]"),
        ("", r"[^\pL&&\w]"),
        ("(?i)", "[a-ż]"),
        ("(?i)", "k"),
        ("", r"\b"),
        ("", "(a|b)?"),
        ("", "a|"),
        ("", "(ab|cd|[x-z]){9}"),
        ("", "(?:a*)*"),
        ("", "((((a{9}){9}){9}){9})"),
        ("", "(?:){999999999}"),
        ("(?x)", "a # b\n"),
        ("", "((((((("),
        ("", "["),
        ("(?i)", r"[\S]"),
        ("(?i)", r"[\S&&\S]"),
        ("(?i)", r"\p{Any}"),
        ("(?i)", "[ -\u{10ffff}]"),
        ("(?i)", r"[\W~~\S]"),
        ("(?i)", r"[^\s]"),
        ("", r"\w{40}"),
        ("", r"(\w{9}\W{9}){9}"),
        ("(?i)", r"(\w{9}\W{9}){9}"),
    ] {
        let most = (4096 - first.len()) / piece.len();
        for times in [most, 100, 25, 12, 8, 1] {
            let pattern = format!("{first}{}", piece.repeat(times.min(most)));
            let params: Params = [("p".to_owned(), Value::from(pattern))].into();
            wrong.extend(always(|| {
                let begun = Instant::now();
                let (answer, [_, (real, counted)]) =
                    measure(&graph, "RETURN 'a' =~ $p AS x", &params);
                let took = begun.elapsed();
                let said = answer.map(|_| "read").unwrap_or_else(|p| p.message.leak());
                println!(
                    "{real:>9} {counted:>9} {took:>9.1?}  {first}{piece:?} {times} times: {said}"
                );
                (counted + 4_000 < real)
                    .then(|| format!("{piece} {times} times: {counted} for {real}"))
            }));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
