//! A query stops at its limits with a sentence, wherever they are met, and
//! takes no memory in proportion to what it would have found (E05-REQ-10).
//! The drive here has 5 000 nodes and 20 000 relations.

mod common;

use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::{ask, ask_with, drive, Drawing, Limits, LIMITS, NOW};
use keeper_cypher::{Budget, Cause, Graph, NoProcedures, Params, LONGEST};
use serde_json::json;

const NODES: usize = 5_000;
const RELATIONS: usize = 20_000;
const FOLDERS: usize = 500;

/// The same numbers every time (an LCG).
struct Chance(u64);

impl Chance {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap_or(0) % n
    }
}

/// Folders in folders, files in them, and links between the files.
fn large() -> &'static Graph {
    static LARGE: OnceLock<Graph> = OnceLock::new();
    LARGE.get_or_init(|| {
        let mut chance = Chance(11);
        let mut d = Drawing::new();
        let id = |i: usize| format!("n{i}");
        for i in 0..NODES {
            let (kind, extension) = if i < FOLDERS {
                ("Collection", json!(null))
            } else {
                ("Resource", json!(["md", "pdf", "png", "txt"][i % 4]))
            };
            let status = ["draft", "done"][i % 2];
            d.node(
                &id(i),
                kind,
                &format!("Thing {i}"),
                json!({"extension": extension, "okf:status": status,
                       "date": format!("20{:02}-0{}-1{}", i % 27, 1 + i % 9, i % 10)}),
            );
        }
        for i in 1..NODES {
            let holder = chance.below(i.min(FOLDERS));
            d.relation("contains", &id(holder), &id(i), json!({"order_key": "a"}));
        }
        for _ in NODES..=RELATIONS {
            let file = |chance: &mut Chance| FOLDERS + chance.below(NODES - FOLDERS);
            let (from, to) = (file(&mut chance), file(&mut chance));
            d.relation("okf:links_to", &id(from), &id(to), json!({}));
        }
        d.0.build()
    })
}

/// The most memory this process has had since [`forget_peak`], in MiB.
fn peak() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib / 1024)
}

/// Count the peak from here on (Linux; `proc(5)`, `clear_refs`).
fn forget_peak() {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

const STEPS: &str = "This looks at too much: the query was stopped after 5 000 000 steps. Say more about what you look for.";
const TIME: &str =
    "This takes too long: the query was stopped after 5 seconds. Say more about what you look for.";
const ROWS: &str = "This keeps too many rows at once: the query was stopped at 50 000. Ask for fewer, or count them.";
const MEMORY: &str = "This needs too much memory: the query was stopped at 160 MB. Ask for fewer rows, or for less in each.";
const PRINTED: &str = "The answer is larger than 16 MB: ask for fewer rows, or for less in each.";
const HOPS: &str = "This goes on past 15 relations: say how far, as in `*1..5`, or ask only what it reaches with `RETURN DISTINCT`.";

/// `marked` is stopped with `says`, placed inside its marks, in time and
/// within the story's 256 MB of the whole process.
fn stops(graph: &Graph, marked: &str, says: &str, bytes: usize) -> Result<(), String> {
    // From the first mark to the last.
    let start = marked.find('«').unwrap_or(0);
    let end = marked.rfind('»').map_or(usize::MAX, |end| {
        marked[..end].replace(['«', '»'], "").len()
    });
    let query = marked.replace(['«', '»'], "");
    let limits = Limits {
        answers: 200,
        bytes,
        ..LIMITS
    };
    forget_peak();
    let begun = Instant::now();
    let answer = ask_with(graph, &query, &Params::new(), &NoProcedures, &limits);
    let took = begun.elapsed();
    let peak = peak();
    println!("{took:>10.1?} {:>4} MB  {query}", peak.unwrap_or(0));
    let problem = match answer {
        Err(problem) => *problem,
        Ok(table) => return Err(format!("{query}: answered {} rows", table.rows.len())),
    };
    let placed = problem.span.start >= start && problem.span.end <= end;
    let words = &query[problem.span.start..problem.span.end];
    for (right, what) in [
        (problem.cause == Cause::Limit, "no limit".to_owned()),
        (
            // A slow machine meets the clock where a quick one runs out of
            // steps.
            problem.message == says || (says == STEPS && problem.message == TIME),
            problem.message.clone(),
        ),
        (placed, format!("placed on {words:?}")),
        (took < Duration::from_millis(5_500), format!("{took:?}")),
        (peak.is_none_or(|peak| peak < 256), format!("{peak:?} MB")),
    ] {
        if !right {
            return Err(format!("{query}: {what}"));
        }
    }
    Ok(())
}

fn all_stop<'q>(
    graph: &Graph,
    queries: impl IntoIterator<Item = (&'q str, &'q str)>,
    bytes: usize,
) {
    let wrong: Vec<String> = queries
        .into_iter()
        .filter_map(|(marked, says)| stops(graph, marked, says, bytes).err())
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Every query that would never end does, with the sentence of the limit it
/// met and the words that met it.
#[test]
fn a_runaway_query_stops_within_its_time_and_memory() {
    let g = large();
    let queries = [
        ("«MATCH (a),(b),(c),(d)» RETURN count(*)", STEPS),
        ("MATCH p=(a)-[«*»]-(b) RETURN p", HOPS),
        ("«MATCH p=(a)-[*..15]-(b)» RETURN count(p)", STEPS),
        (
            "«MATCH p=(a)-[*..15]-(b)» RETURN p ORDER BY length(p) DESC",
            STEPS,
        ),
        (
            "MATCH (a), (b) «RETURN DISTINCT a, b» ORDER BY a.title",
            ROWS,
        ),
        ("MATCH (a), (b) RETURN «collect(a.title)» AS all", ROWS),
        (
            "MATCH (a), (b) «WITH a, b» ORDER BY b.title RETURN count(*)",
            ROWS,
        ),
        (
            "MATCH (a), (b) «RETURN a.title + b.title AS t, count(*)»",
            ROWS,
        ),
        (
            "MATCH (a), (b) RETURN «count(DISTINCT a.title + b.title)» AS c",
            ROWS,
        ),
        (
            "UNWIND range(1, 5000) AS x UNWIND «range(1, 5000)» AS y RETURN count(*)",
            STEPS,
        ),
        (
            "MATCH p = allShortestPaths((a)-[*]-(b)) RETURN count(p)",
            STEPS,
        ),
        // Rows kept outside a query inside are not forgotten when it ends.
        (
            "UNWIND range(1, 1000) AS i CALL { UNWIND range(1, 100) AS j RETURN j } «WITH DISTINCT i, j» RETURN count(*)",
            ROWS,
        ),
        (
            "UNWIND range(1, 1000) AS i CALL { UNWIND range(1, 100) AS j RETURN j } RETURN «collect(i + j)» AS all",
            ROWS,
        ),
    ];
    all_stop(g, queries, LIMITS.bytes);
}

/// Whatever can grow is asked for before it is made: each way a query could
/// take the machine's memory ends at the query's own limit.
#[test]
fn memory_is_stopped_before_it_is_taken() {
    // A text of 6 400 letters made anew in each row, and one of 2 MB.
    let letters = "abcdefghijklmnopqrstuvwxyz".repeat(4);
    let text = format!("reduce(s = '{letters}', i IN range(1, 6) | s + s)");
    let big = "WITH reduce(s = 'aaaaaaaaaaaaaaaa', i IN range(1, 17) | s + s) AS big";
    let many = "UNWIND range(1, 49000) AS x";
    #[rustfmt::skip]
    let queries = [
        // Texts put together and taken apart.
        ("RETURN «reduce(s = 'ab', x IN range(1, 60) | s + s)» AS s".to_owned(), MEMORY),
        (format!("{big} RETURN «replace(big, 'a', big)» AS s"), MEMORY),
        (format!("{big} RETURN size(«split(big, '')») AS s"), MEMORY),
        // Lists: made at once, a thing at a time, from one another.
        ("RETURN «reduce(l = [1, 2], x IN range(1, 60) | l + l)» AS s".to_owned(), STEPS),
        ("UNWIND «range(1, 1000000000000)» AS x RETURN count(x)".to_owned(), MEMORY),
        ("RETURN «[x IN range(1, 5000) | [y IN range(1, 5000) | [x, y]]]» AS s".to_owned(), MEMORY),
        // Held once, but printed or compared a thousand times over.
        ("RETURN «reduce(l = [1], x IN range(1, 40) | [l, l])» AS s".to_owned(), MEMORY),
        (format!("{big} RETURN [x IN «[y IN range(1, 1000) | big]» | 1] AS s"), MEMORY),
        (format!("{big} UNWIND range(1, 1000) AS x RETURN «collect(big)» AS s"), MEMORY),
        (format!("{big} UNWIND range(1, 1000) AS x «RETURN big»"), PRINTED),
        ("UNWIND «range(1, 40000)» AS x WITH x, reduce(l = [x % 2], i IN range(1, 16) | [l, l]) AS l RETURN DISTINCT l".to_owned(), STEPS),
        // Rows, and what is in them.
        (format!("{many} «WITH x, {text} AS t» ORDER BY x RETURN count(t)"), MEMORY),
        (format!("{many} «WITH DISTINCT x, {text} AS t» RETURN count(t)"), MEMORY),
        (format!("{many} «RETURN x, {text} AS t, count(*)»"), MEMORY),
        (format!("{many} RETURN «collect({text})» AS all"), MEMORY),
        (format!("{many} RETURN «count(DISTINCT toString(x) + {text})» AS all"), MEMORY),
        (format!("«CALL {{ {many} RETURN x, {text} AS t UNION RETURN 0 AS x, '' AS t }}» RETURN count(t)"), MEMORY),
        ("MATCH (n) WITH collect(n {.*}) AS all UNWIND range(1, 1000) AS x «WITH x, [n IN all | n {.*, x: x}] AS more» ORDER BY x RETURN count(more)".to_owned(), MEMORY),
    ];
    let queries = queries
        .iter()
        .map(|(marked, says)| (marked.as_str(), *says));
    all_stop(large(), queries, LIMITS.bytes);
}

/// `=~` cannot be stopped while it looks, so what it may look at is bounded
/// by the pattern and the text together: at worst every part of the pattern
/// is tried at every letter.
#[test]
fn a_pattern_is_given_no_more_than_it_can_look_at_in_time() {
    let g = drive();
    // No two pieces of it are alike, or the pattern would be quick.
    let mut chance = Chance(3);
    let letters: String = (0..64 * 1024)
        .map(|_| ["a", "b"][chance.below(2)])
        .collect();
    let ask = |query: &str, text: &str| {
        let params: Params = [("text".to_owned(), text.into())].into();
        let begun = Instant::now();
        let answer = ask_with(&g, query, &params, &NoProcedures, &LIMITS);
        (answer, begun.elapsed())
    };
    let slow =
        "UNWIND range(1, 100000) AS x RETURN count(x + $text =~ '[ab0-9]*a[ab]{1000}c') AS c";
    for text in [&letters[..16 * 1024], &letters[..1024], &letters[..60]] {
        let (answer, took) = ask(slow, text);
        println!("{took:?} for {} letters", text.len());
        assert!(took < Duration::from_millis(5_500), "{took:?}");
        if text.len() > 100 {
            assert_eq!(answer.expect_err("too much").cause, Cause::Limit);
        }
    }
    let (answer, _) = ask("RETURN $text =~ '[ab]*a[ab]{1000}c' AS c", &letters);
    assert_eq!(
        answer.expect_err("too long").message,
        "This text is too long for this pattern: `=~` looks at 32 KB of it at most. `CONTAINS` has no such limit."
    );
    // What people write is small, and looks through any text of the graph.
    for (pattern, holds) in [
        ("(?i).*ABBA.*", true),
        (".*(plan|report|diary).*", false),
        ("[a-ząćęłńóśźż ]+", true),
        (r"\\w+", true),
    ] {
        let (answer, took) = ask(&format!("RETURN $text =~ '{pattern}' AS c"), &letters);
        let answer = answer.unwrap_or_else(|p| panic!("{pattern}: {p:?}"));
        assert_eq!(
            answer.rows[0][0].to_text(&g),
            holds.to_string(),
            "{pattern}"
        );
        assert!(took < Duration::from_secs(2), "{pattern}: {took:?}");
    }
}

/// The same with little room, so each thing a query keeps is what fills it:
/// a path, the marks of a search, a group, an answer.
#[test]
fn everything_a_query_keeps_is_counted() {
    let says = "This needs too much memory: the query was stopped at 2 MB. Ask for fewer rows, or for less in each.";
    #[rustfmt::skip]
    let queries = [
        "«MATCH p = (a)-[*..150]-(b) WITH p» ORDER BY length(p) RETURN count(p)",
        "«MATCH p = (a)-[r*..150]-(b) RETURN collect(p)» AS all",
        "«MATCH (a)-[r*..150]-(b) WITH r» ORDER BY size(r) RETURN count(r)",
        "«MATCH p = shortestPath((a:Folder)-[*]-(b)) RETURN [1, collect(p)]» AS all",
        "MATCH (a) «RETURN a, count(*) AS c, min(a.title) AS m, collect(a.title) AS l»",
        "MATCH (a), (b) «WITH DISTINCT a, b» RETURN count(*)",
        "MATCH (a), (b) «WITH a, b» ORDER BY a.title RETURN count(*)",
        "MATCH (a)-->(b) RETURN «collect(a {.*, b: b.title})» AS all",
        "MATCH (a)-->(b) RETURN «count(DISTINCT a.title + b.title)» AS all",
        "RETURN COUNT { MATCH (a), (b) «RETURN DISTINCT a, b» } AS all",
        "MATCH (a) RETURN collect(«COLLECT { MATCH (b) RETURN b.title + 'x' }») AS all",
        "MATCH (a) RETURN «collect([(a)--(b)--(c)--(d) | b.title + c.title])» AS all",
        "MATCH (a), (b) RETURN «percentileCont(size(a.title), 0.5)» AS p, «collect(a.title + 'x')» AS all",
        "UNWIND range(1, 20) AS x WITH toString(x) AS x MATCH (a) WHERE «a.title =~ (x + '\\\\w*\\\\w*')» RETURN count(a)",
    ];
    all_stop(large(), queries.map(|q| (q, says)), 2 << 20);
}

/// A query is checked at every key a person presses, so the check takes no
/// more than the text is worth, however it is nested: a plan inside a plan
/// is held once.
#[test]
fn checking_takes_no_more_than_the_text() {
    let g = drive();
    let nest = |open: &str, middle: &str, close: &str, times: usize| {
        format!("{}{middle}{}", open.repeat(times), close.repeat(times))
    };
    for query in [
        format!(
            "RETURN {} AS x",
            nest("EXISTS { MATCH (a) WHERE ", "true", " }", 24)
        ),
        format!(
            "RETURN {} AS x",
            nest("COUNT { MATCH (a) WHERE 1 = ", "1", " }", 24)
        ),
        format!(
            "RETURN {} AS x, count(*) ORDER BY x",
            nest("COLLECT { MATCH (a) RETURN ", "1", " }", 24)
        ),
        format!(
            "RETURN {} AS x",
            nest("[(a)-->(b) WHERE true | ", "1", "]", 35)
        ),
        format!(
            "RETURN {} AS x, count(*) AS c ORDER BY x + c",
            nest("[(a)-->(b) | ", "a.title", "]", 35)
        ),
        format!(
            "MATCH (n) WHERE {} RETURN n",
            nest("(n)-->() AND EXISTS { (n)-->(m) WHERE ", "true", " }", 24)
        ),
        format!(
            "RETURN {} AS x",
            nest("CASE WHEN true THEN ", "1", " ELSE 0 END", 45)
        ),
        format!(
            "{}RETURN 1 AS x{}",
            "CALL { ".repeat(40),
            " } RETURN 1 AS x".repeat(40)
        ),
        format!(
            "MATCH (n) RETURN {} AS x",
            vec!["count(n)"; 1400].join(" + ")
        ),
        format!(
            "MATCH (n) RETURN {}",
            (0..700)
                .map(|i| format!("n.title AS c{i}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        format!(
            "MATCH (n) WHERE {} RETURN n",
            vec!["n.title = 'x'"; 900].join(" OR ")
        ),
    ] {
        assert!(query.len() <= LONGEST, "{} bytes", query.len());
        forget_peak();
        let begun = Instant::now();
        let answer = keeper_cypher::check(&query, &g, &Params::new(), &NoProcedures);
        let took = begun.elapsed();
        let start = &query[..60];
        let peak = peak();
        println!("{took:>10.1?} {:>4} MB  {start}", peak.unwrap_or(0));
        assert!(answer.is_ok(), "{start}: {answer:?}");
        assert!(took < Duration::from_secs(2), "{start}: {took:?}");
        assert!(peak.is_none_or(|peak| peak < 64), "{start}: {peak:?} MB");
    }
}

/// Rows are handed on as they are found: what only the first of many need is
/// quick.
#[test]
fn the_first_rows_of_very_many_come_at_once() {
    let g = large();
    let mut limits = LIMITS;
    limits.steps = 200_000;
    for query in [
        "MATCH (a), (b), (c) RETURN a, b, c",
        "MATCH (a), (b), (c) RETURN a, b, c LIMIT 1000",
        "MATCH (a)-[*..10]-(b) RETURN b LIMIT 1000",
        "UNWIND range(1, 100000) AS x RETURN x",
        "MATCH (a) WHERE EXISTS { (a)-[*..15]-(b) } RETURN a LIMIT 1000",
        // Reached once is reached: no way is gone twice.
        "MATCH (a {title: 'Thing 600'})-[:links_to*]-(b) RETURN DISTINCT b.title LIMIT 1000",
        "MATCH (a {title: 'Thing 600'})-[*]-(b) RETURN count(DISTINCT b) AS c",
        "MATCH p = shortestPath((a {title: 'Thing 600'})-[*]-(b {title: 'Thing 4999'})) RETURN p",
        "MATCH (a {title: 'Thing 600'})-[:links_to]->(b) MATCH (b)-[:links_to*]->(c) RETURN count(DISTINCT c) AS c",
    ] {
        ask_with(g, query, &Params::new(), &NoProcedures, &limits)
            .unwrap_or_else(|p| panic!("{query}: {p:?}"));
    }
}

/// Sorting many rows for a few keeps only a few.
#[test]
fn a_sorted_answer_keeps_what_it_needs() {
    let g = large();
    let mut limits = LIMITS;
    limits.rows = 5_000;
    limits.answers = 10;
    for query in [
        "MATCH (a)-[r]->(b) RETURN a.title, b.title ORDER BY b.title",
        "MATCH (a)-[r]->(b) RETURN a.title, b.title ORDER BY b.title SKIP 5 LIMIT 20",
        "MATCH (a)-[r]->(b) WITH a, b ORDER BY b.title LIMIT 20 RETURN count(*)",
    ] {
        ask_with(g, query, &Params::new(), &NoProcedures, &limits)
            .unwrap_or_else(|p| panic!("{query}: {p:?}"));
    }
}

#[test]
fn the_clock_and_the_flag_are_the_caller_s() {
    let g = drive();
    let off = AtomicBool::new(false);
    let run = |elapsed: u64, off: &AtomicBool| {
        let clock = || Duration::from_secs(elapsed);
        let budget = Budget {
            steps: 1_000_000,
            rows: 1000,
            bytes: 1 << 20,
            answers: 10,
            printed: 1 << 20,
            hops: 15,
            deadline: Duration::from_secs(5),
            clock: &clock,
            cancelled: Some(off),
            now_ms: NOW,
            seed: 1,
        };
        let query = "MATCH (n) RETURN n LIMIT 3";
        keeper_cypher::run(query, &g, &Params::new(), &NoProcedures, &budget)
    };
    assert!(run(5, &off).is_ok());
    let late = run(6, &off).expect_err("late");
    assert_eq!(late.cause, Cause::Limit);
    assert_eq!(late.message, TIME);
    off.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        run(0, &off).expect_err("off").message,
        "The query was called off."
    );
}

/// Neither the length of a query nor how deep it goes takes the stack.
#[test]
fn long_and_deep_queries_are_answered_or_refused() {
    let g = drive();
    let nested = |open: &str, middle: &str, close: &str, times: usize| {
        format!(
            "RETURN {}{middle}{} AS x",
            open.repeat(times),
            close.repeat(times)
        )
    };
    // As deep as may be, and one deeper.
    for (query, fine) in [
        (nested("(", "1", ")", 48), true),
        (nested("(", "1", ")", 5000), false),
        (nested("[", "1", "]", 48), true),
        (nested("[", "1", "]", 5000), false),
        (nested("NOT ", "true", "", 48), true),
        (nested("NOT ", "true", "", 4000), false),
        (nested("- ", "1", "", 5000), false),
        (nested("{a: ", "1", "}", 3000), false),
        (nested("CASE WHEN true THEN ", "1", " END", 45), true),
        (nested("", "[1]", "[0]", 4000), false),
        (nested("size([", "1", "])", 22), true),
        (format!("RETURN 1{} AS x", " + 1".repeat(3000)), true),
        (
            format!("RETURN true{} AS x", " AND true".repeat(1500)),
            true,
        ),
        (format!("RETURN 1{} AS x", " = 1".repeat(3000)), false),
        (format!("RETURN [{}1] AS x", "1, ".repeat(5000)), true),
        (format!("MATCH (a){} RETURN a", "--()".repeat(180)), true),
        (format!("MATCH (a){} RETURN a", "--()".repeat(3000)), false),
        (
            format!("{}RETURN 1 AS x", "UNWIND [1] AS x WITH 1 AS y ".repeat(90)),
            true,
        ),
        (
            format!(
                "{}RETURN 1 AS x",
                "UNWIND [1] AS x WITH 1 AS y ".repeat(400)
            ),
            false,
        ),
        (
            format!("MATCH (n:{}File) RETURN n", "!".repeat(5000)),
            false,
        ),
        // A list may not hold itself without end either.
        (
            "RETURN reduce(l = [], x IN range(1, 50000) | [l]) AS x".to_owned(),
            false,
        ),
    ] {
        assert!(query.len() <= LONGEST, "{} bytes", query.len());
        let answer = ask(&g, &query);
        let start = &query[..query.len().min(60)];
        // `1 = 1 = 1` is right, only not what one may think.
        let known = answer.is_ok() || !fine;
        assert!(known, "{start}: {:?}", answer.map(|t| t.rows.len()));
        if let (Err(problem), false) = (&answer, fine) {
            assert_ne!(problem.cause, Cause::Unfinished, "{start}: {problem:?}");
        }
    }
    let long = format!("RETURN '{}'", "x".repeat(LONGEST));
    let problem = ask(&g, &long).expect_err("too long");
    assert_eq!(problem.message, "A query has at most 16 KiB of text.");
}

/// JS/AD-4's measure: one relation with a condition over 5 000 nodes, the
/// graph already in memory. The limit is a release build's; a debug build
/// only prints.
#[test]
fn one_hop_with_a_condition_is_quick() {
    let g = large();
    for query in [
        "MATCH (f:Folder)-[:contains]->(n:File) WHERE n.extension = 'pdf' AND n.date > '2010' RETURN f.title, n.title ORDER BY n.title",
        "MATCH (a:File)-[:links_to]->(b:File) WHERE a.status = 'draft' AND toLower(b.title) CONTAINS '99' RETURN a.title, b.title",
        "MATCH (f:Folder)-[:contains]->(n:File) RETURN f.title AS folder, count(n) AS files ORDER BY files DESC LIMIT 10",
        "MATCH (n:File) WHERE NOT (n)-[:links_to]-() RETURN n.title",
    ] {
        let mut times: Vec<Duration> = (0..100)
            .map(|_| {
                let begun = Instant::now();
                ask(g, query).unwrap_or_else(|p| panic!("{query}: {p:?}"));
                begun.elapsed()
            })
            .collect();
        times.sort_unstable();
        println!("p50 {:?} p95 {:?} {query}", times[50], times[95]);
        if !cfg!(debug_assertions) {
            assert!(times[95] <= Duration::from_millis(50), "{query}: {:?}", times[95]);
        }
    }
}
