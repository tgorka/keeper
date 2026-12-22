//! What things really take, beside what a query is charged for them: every
//! limit on memory is only as good as the numbers it adds up. The allocator
//! of this crate's own tests counts what a thread holds.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::budget::{heap, Budget, Meter};
use crate::check::Against;
use crate::eval::Run;
use crate::graph::{Graph, Lookups};
use crate::problem::Fallible;
use crate::procedures::NoProcedures;
use crate::value::Value;
use crate::{ready, run, Params};

struct Counting;

thread_local! {
    static HELD: Cell<usize> = const { Cell::new(0) };
    static MOST: Cell<usize> = const { Cell::new(0) };
}

fn add(bytes: usize) {
    let _ = HELD.try_with(|held| {
        held.set(held.get().wrapping_add(bytes));
        let _ = MOST.try_with(|most| most.set(most.get().max(held.get())));
    });
}

fn give(bytes: usize) {
    let _ = HELD.try_with(|held| held.set(held.get().wrapping_sub(bytes)));
}

// SAFETY: every call goes to `System` as it came; the counters are the
// thread's own, need no allocation and are left alone while it ends.
#[allow(unsafe_code)] // The one way to count, and only in these tests.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        add(heap(layout.size()));
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        give(heap(layout.size()));
        System.dealloc(at, layout);
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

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
    let before = HELD.get();
    MOST.set(before);
    let table = run::answer(&mut running, &checked);
    let (now, most) = running.meter.held();
    let weighed = [(HELD.get() - before, now), (MOST.get() - before, most)];
    (table.map(|table| table.rows.len()), weighed)
}

fn weigh(graph: &Graph, query: &str) -> [(usize, usize); 2] {
    let (answer, weighed) = measure(graph, query, &Params::new());
    answer.unwrap_or_else(|p| panic!("{query}: {p:?}"));
    weighed
}

/// Whatever a query makes is charged for as what the allocator gives for
/// it: not a quarter less, and not twice as much.
#[test]
fn a_value_is_charged_what_it_takes() {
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
        let [(real, counted), _] = weigh(&graph, &query);
        println!("{real:>9} {counted:>9}  {value}");
        if counted * 5 < real * 4 || counted > real * 2 {
            wrong.push(format!("{value}: {counted} for {real}"));
        }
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
        let [(real, counted), _] = weigh(&graph, &query);
        println!("{real:>9} {counted:>9}  {value}");
        if counted * 5 < real * 4 || counted > real * 2 {
            wrong.push(format!("{value}: {counted} for {real}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What a query is given counts too: the shortest JSON there is grows most.
#[test]
fn a_parameter_is_charged_what_it_takes() {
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
        let before = HELD.get();
        let value = Value::from_json(&json);
        let (real, counted) = (HELD.get() - before, value.weight());
        println!("{real:>9} {counted:>9}  {item}");
        if counted * 5 < real * 4 || counted > real * 2 {
            wrong.push(format!("{item}: {counted} for {real}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same for what the clauses keep, and at the moment there is most of
/// it: a table is moved as it grows, and both are there meanwhile.
#[test]
fn a_clause_is_charged_the_most_it_ever_takes() {
    let graph = graph();
    let mut wrong = Vec::new();
    for query in [
        "UNWIND range(1, 20000) AS x WITH x ORDER BY -x RETURN count(x)",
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
        let [_, (real, counted)] = weigh(&graph, query);
        println!("{real:>9} {counted:>9}  {query}");
        // A few thousand bytes are the plan's and the row's.
        if (counted + 16_000) * 5 < real * 4 {
            wrong.push(format!("{query}: {counted} for {real}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A pattern is read with no more than is asked for before, whatever is in
/// its 4 KiB, and as many classes of many letters as it may have: nothing can
/// stop it meanwhile. How long that takes is printed.
#[test]
fn reading_a_pattern_takes_what_is_asked_for() {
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
            let begun = Instant::now();
            let (answer, [_, (real, counted)]) = measure(&graph, "RETURN 'a' =~ $p AS x", &params);
            let took = begun.elapsed();
            let said = answer.map(|_| "read").unwrap_or_else(|p| p.message.leak());
            println!("{real:>9} {counted:>9} {took:>9.1?}  {first}{piece:?} {times} times: {said}");
            if counted * 5 < real * 4 {
                wrong.push(format!("{piece} {times} times: {counted} for {real}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
