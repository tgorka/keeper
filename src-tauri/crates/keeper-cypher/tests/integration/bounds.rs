//! A query stops at its limits with a sentence, wherever they are met, and
//! takes no memory in proportion to what it would have found (E05-REQ-10).
//! The drive here has 5 000 nodes and 20 000 relations.

use super::common;

use std::cell::Cell;
use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::{ask, ask_by, ask_with, drive, Drawing, Limits, LIMITS, NOW};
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
const PRINTED: &str = "One row of the answer is larger than 16 MB: return less in it, or count it.";
const HOPS: &str = "This goes on past 15 relations: say how far, as in `*1..5`, or ask only what it reaches with `RETURN DISTINCT`.";

/// `marked` is stopped with `says`, placed inside its marks, and within the
/// story's 256 MB of the whole process.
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
        (problem.message == says, problem.message.clone()),
        (placed, format!("placed on {words:?}")),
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
const RUNAWAY: [(&str, &str); 13] = [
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

#[test]
fn a_runaway_query_stops_within_its_steps_and_memory() {
    all_stop(large(), RUNAWAY, LIMITS.bytes);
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
        (format!("{big} UNWIND range(1, 1000) AS x «RETURN [big, big, big, big, big, big, big, big, big] AS s»"), PRINTED),
        ("UNWIND «range(1, 40000)» AS x WITH x, reduce(l = [x % 2], i IN range(1, 16) | [l, l]) AS l RETURN DISTINCT l".to_owned(), STEPS),
        // Rows, and what is in them.
        (format!("{many} «WITH x, {text} AS t» ORDER BY x RETURN count(t)"), MEMORY),
        (format!("{many} «WITH DISTINCT x, {text} AS t» RETURN count(t)"), MEMORY),
        (format!("{many} «RETURN x, {text} AS t, count(*)»"), MEMORY),
        (format!("{many} RETURN «collect({text})» AS all"), MEMORY),
        (format!("{many} RETURN «count(DISTINCT toString(x) + {text})» AS all"), MEMORY),
        (format!("«CALL {{ {many} RETURN x, {text} AS t UNION RETURN 0 AS x, '' AS t }}» RETURN count(t)"), MEMORY),
        ("MATCH (n) WITH collect(n {.*}) AS all UNWIND range(1, 1000) AS x «WITH x, [n IN all | {x: x}] AS more» ORDER BY x RETURN count(more)".to_owned(), MEMORY),
        ("«UNWIND range(1, 1000) AS x WITH x, [i IN range(1, 5000) | duration({days: 1}) * i] AS more» ORDER BY x RETURN count(more)".to_owned(), MEMORY),
        ("RETURN «[x IN range(1, 9900) | [y IN range(1, 1000) | [duration({days: x})]]]» AS s".to_owned(), MEMORY),
        ("RETURN «[x IN range(1, 1500000) | {a: x}]» AS s".to_owned(), MEMORY),
    ];
    let queries = queries
        .iter()
        .map(|(marked, says)| (marked.as_str(), *says));
    all_stop(large(), queries, LIMITS.bytes);
}

/// A pattern is walked with the clock in sight and no faster path to the
/// machine's memory than any other text: how long it is, how many groups it
/// has and what it is tried on are all charged.
#[test]
fn a_pattern_is_read_and_walked_within_the_limits() {
    let long = "This pattern is too long: `=~` reads at most 4 KiB. `CONTAINS` finds a text of any length.";
    let nothing = "This is not a pattern `=~` can read.";
    // No two pieces of it are alike, or the pattern would be quick.
    let mut chance = Chance(3);
    let letters: String = (0..64 * 1024)
        .map(|_| ["a", "b"][chance.below(2)])
        .collect();
    let g = drive();
    let ask = |query: &str, text: &str, pattern: &str| {
        let params: Params = [
            ("text".to_owned(), text.into()),
            ("pattern".to_owned(), pattern.into()),
        ]
        .into();
        forget_peak();
        let begun = Instant::now();
        let answer = ask_with(&g, query, &params, &NoProcedures, &LIMITS);
        let (took, peak) = (begun.elapsed(), peak());
        let said = answer.as_ref().map(|table| table.rows[0][0].to_text(&g));
        println!("{took:>9.1?} {peak:?} MB  {:.100} {said:.80?}", query);
        assert!(peak.is_none_or(|peak| peak < 256), "{query}: {peak:?} MB");
        answer
            .map(|table| table.rows[0][0].to_text(&g))
            .map_err(|problem| problem.message)
    };
    let stopped = |answer: &Result<String, String>| matches!(answer, Err(says) if says == STEPS);
    let says = |answer: &Result<String, String>, word: &str| answer.as_deref() == Ok(word);
    // One letter over, a text of 64 MB, and one that comes from outside.
    let made = "RETURN 'a' =~ reduce(s = 'a', i IN range(1, 26) | s + s) AS x";
    assert_eq!(ask(made, "", ""), Err(long.to_owned()));
    let given = "RETURN 'a' =~ $pattern AS x";
    assert_eq!(ask(given, "", &letters[..4097]), Err(long.to_owned()));
    assert_eq!(ask(given, "", &letters[..4096]), Ok("false".to_owned()));
    // Two thousand groups on each of sixteen patterns.
    let groups = r"UNWIND range(1, 16) AS k WITH k, reduce(s = '', i IN range(1, 1900) | s + '()') AS p, reduce(s = 'é', i IN range(1, 12) | s + s) AS t RETURN count(t =~ (p + '.*\\b.*' + k)) AS x";
    let answer = ask(groups, "", "");
    assert!(says(&answer, "16") || stopped(&answer), "{answer:?}");
    // Places that all wait at every letter, once and in every row.
    let maybe = format!("{}\\b", "(a|b)?".repeat(600));
    for text in [&letters[..8 * 1024], &letters] {
        for pattern in [&maybe, &format!(".*{maybe}c")] {
            let answer = ask("RETURN $text =~ $pattern AS x", text, pattern);
            assert!(says(&answer, "false") || stopped(&answer), "{answer:?}");
        }
    }
    let slow = "UNWIND range(1, 100000) AS x RETURN count(x + $text =~ $pattern) AS c";
    for text in [&letters[..16 * 1024], &letters[..1024]] {
        for pattern in ["[ab0-9]*a[ab]{1000}c", &format!(".*{maybe}c")] {
            let answer = ask(slow, text, pattern);
            assert!(stopped(&answer), "{answer:?}");
        }
    }
    // What people write is small, and looks through any text of the graph.
    for (pattern, holds) in [
        ("(?i).*ABBA.*", true),
        (".*(plan|report|diary).*", false),
        ("[a-ząćęłńóśźż ]+", true),
        (r"\w+", true),
        ("[ab]*", true),
        ("[ab]", false),
        ("", false),
        // The whole of it, whatever the pattern says of its ends.
        ("^[ab]*$", true),
        ("a|b|[ab]+", true),
        ("b|a", false),
        (r"(?m)^a", false),
        (r".*\b", true),
        (r".*\b.+", true),
        (r".+\b.+", false),
        ("(?x) [ab]* # any of the two", true),
    ] {
        let answer = ask("RETURN $text =~ $pattern AS c", &letters, pattern);
        assert_eq!(answer, Ok(holds.to_string()), "{pattern}");
    }
    for wrong in ["a)|(b", "(", "[", "a**{", r"\q", "(?-u:\\xff)"] {
        assert_eq!(ask(given, "", wrong), Err(nothing.to_owned()), "{wrong}");
    }
    for (text, pattern, holds) in [
        ("", "", true),
        ("", "a?", true),
        ("Żółć", "(?i)żÓŁĆ", true),
        ("Żółć", "....", true),
        ("a\nb", "a.b", false),
        ("a\nb", "(?s)a.b", true),
        ("no-one", r"no\b-\bone", true),
        ("żaba", r"\bżaba\b", true),
    ] {
        let answer = ask("RETURN $text =~ $pattern AS c", text, pattern);
        assert_eq!(answer, Ok(holds.to_string()), "{text:?} =~ {pattern}");
    }
}

/// Nothing can stop the reading of a pattern, so what takes long in it is
/// counted before: classes of many letters, above all in any case. What
/// people write is far below that, however long it is laid out.
#[test]
fn a_pattern_s_classes_are_counted_before_they_are_read() {
    let g = drive();
    let ask = |pattern: &str, steps: u64| {
        let params: Params = [("p".to_owned(), pattern.into())].into();
        let mut limits = LIMITS;
        limits.steps = steps;
        let answer = ask_with(&g, "RETURN 'x' =~ $p AS x", &params, &NoProcedures, &limits);
        answer
            .map(|table| table.rows[0][0].to_text(&g))
            .map_err(|p| p.message)
    };
    let large = Err(
        "This pattern is too large: let it repeat less, or find a text with `CONTAINS`.".to_owned(),
    );
    for piece in [
        r"[\S]",
        r"[\S&&\S]",
        r"\p{Any}",
        "[ -\u{10ffff}]",
        r"[^\s]",
        r"[\W~~\S]",
        r"\PL",
        r"[[\S]]",
        r"\D",
    ] {
        for case in ["(?i)", ""] {
            let all = format!("{case}{}", piece.repeat(4090 / piece.len()));
            assert_eq!(ask(&all, 9_000), large, "{case}{piece}");
        }
        // As many as may be are charged before they are read.
        let some = format!("(?i){}", piece.repeat(8));
        let says = ask(&some, 9_000);
        assert!(says.is_err() && says != large, "{piece}: {says:?}");
    }
    for ordinary in [
        r"\w{3,10} \w{3,10}",
        r"\w{1,100}",
        r"(\w+ ){0,12}\w+",
        r"(?i)(\w+[ -]){1,10}\w+",
        r"^\W*\w+(\W+\w+){0,30}\W*$",
        r"\p{Lu}\p{Ll}+( \p{Lu}\p{Ll}+)*",
        r"[\w.+-]+@[\w-]+\.[\w.-]+",
        ".{1,1000}",
        r"(?i).*\b(mon|tues|wednes|thurs|fri|satur|sun)day\b.*",
    ] {
        assert!(
            ask(ordinary, LIMITS.steps).is_ok(),
            "{ordinary}: {:?}",
            ask(ordinary, LIMITS.steps)
        );
    }
}

/// Whatever walks a text is charged for its length, so the clock is read
/// however few rows there are: every function, called with a long text in
/// every place it takes one, and every comparison. What is not stopped here
/// is named: it looks at no more than the first letters.
#[test]
fn a_long_text_is_never_walked_unseen() {
    let g = drive();
    let mut walks: Vec<String> = Vec::new();
    for word in keeper_cypher::functions().filter(|word| word.class != "procedure") {
        for args in [
            "$s",
            "$s, 1",
            "$s, $s",
            "$s, 1, 1",
            "$s, 'b', $s",
            "$s, $s, 'a'",
            "$s, 0.5",
            "[$s, $s]",
            "{a: $s}",
            "{year: 1, timezone: $s}",
        ] {
            walks.push(format!("{}({args})", word.name));
        }
    }
    for walk in [
        "$s = $s + ''",
        "$s < $s + '1'",
        "$s + '1' CONTAINS $s",
        "$s CONTAINS '1'",
        "$s STARTS WITH $s",
        "$s ENDS WITH $s",
        "$s =~ '.*1'",
        "$s IN [$s + '1', $s + '2']",
        "$s.year",
        "[$s] = [$s]",
        "[$s, 1] < [$s, 2]",
        "$s + duration('P1D')",
        "duration('P1D') + $s",
        "$s - duration('P1D')",
        "CASE $s WHEN $s THEN 1 END",
        "[x IN [$s] WHERE x > $s]",
        "reduce(a = '', x IN [$s] | a + x)",
    ] {
        walks.push(walk.to_owned());
    }
    let free = [
        "isEmpty",
        "coalesce",
        "exists",
        "head",
        "last",
        "tail",
        "count",
        "collect",
        "keys",
        "properties",
        "toString",
        "size([",
        "size({",
        "reverse([",
    ];
    let mut wrong = Vec::new();
    let mut ran = 0;
    for text in ["0", "ż"] {
        let text = text.repeat((16 << 20) / text.len());
        let params: Params = [("s".to_owned(), text.as_str().into())].into();
        let limits = Limits {
            steps: 200_000,
            ..LIMITS
        };
        for walk in &walks {
            let often: Vec<String> = (0..30).map(|i| format!("{walk} AS c{i}")).collect();
            let query = format!("RETURN {}", often.join(", "));
            let answer = ask_with(&g, &query, &params, &NoProcedures, &limits);
            match answer {
                Ok(_) if free.iter().any(|free| walk.starts_with(free)) => {}
                Ok(_) => wrong.push(format!("{walk} was not charged")),
                Err(problem) if problem.cause == Cause::Mistake => {}
                Err(_) => ran += 1,
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(ran > 60, "{ran} were stopped");
}

/// The slowest walks there are, and what they are slowest over.
const SLOWEST: [(&str, &str); 16] = [
    ("toInteger(s)", "0"),
    ("toFloat(s)", "0"),
    ("toFloat(s + '1')", "9"),
    ("toBoolean(s)", " "),
    ("size(s)", "ż"),
    ("trim(s)", " "),
    ("toLower(s)", "İ"),
    ("toUpper(s)", "ß"),
    ("reverse(s)", "ż"),
    ("substring(s, 1000)", "ż"),
    ("right(s, 1000)", "ż"),
    ("replace(s, '01', 'x')", "0"),
    ("size(split(s, '01'))", "0"),
    ("date('2026-12-22T10:00:00.' + s)", "0"),
    ("s CONTAINS '00000000000000001'", "0"),
    ("s =~ '(?i).*(0|1)*.*[a-z]'", "0"),
];

/// The clock is read before each walk over a long text, and as often over
/// many short ones: between two looks at it no more than 64 KiB are walked.
#[test]
fn the_clock_is_read_between_two_walks() {
    let g = drive();
    let mut wrong = Vec::new();
    for (walk, letter) in SLOWEST {
        for (long, times) in [(1 << 20, 8), (1 << 10, 8_000)] {
            let text = letter.repeat(long / letter.len());
            let params: Params = [("s".to_owned(), text.as_str().into())].into();
            let looks = Cell::new(0);
            let clock = || {
                looks.set(looks.get() + 1);
                Duration::ZERO
            };
            let mut limits = LIMITS;
            limits.steps = u64::MAX;
            let query =
                format!("WITH $s AS s UNWIND range(1, {times}) AS i RETURN count({walk}) AS c");
            let answer = ask_by(&clock, &g, &query, &params, &NoProcedures, &limits);
            let least = if long > 1 << 16 {
                times
            } else {
                (long * times) >> 16
            };
            if looks.get() < least || answer.is_err() {
                wrong.push(format!(
                    "{walk}: {} looks of {least}, {answer:?}",
                    looks.get()
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// And what is charged is enough: the slowest walks there are, in many rows
/// and said many times in one, and every query without an end stop in time.
/// Run by hand, on a machine that does little else:
/// `cargo nextest run --release -p keeper-cypher --run-ignored only`.
#[test]
#[ignore = "seconds of a release build"]
fn everything_that_is_stopped_is_stopped_in_time() {
    let small = drive();
    let mut queries: Vec<(&Graph, String)> = (RUNAWAY.iter())
        .map(|(query, _)| (large(), query.replace(['«', '»'], "")))
        .collect();
    for (walk, text) in SLOWEST {
        let made = format!("WITH reduce(s = '{text}', i IN range(1, 24) | s + s) AS s");
        let often: Vec<String> = (0..60).map(|i| format!("count({walk}) AS c{i}")).collect();
        let rows = "UNWIND range(1, 100000) AS i";
        queries.push((&small, format!("{made} {rows} RETURN count({walk}) AS c")));
        queries.push((&small, format!("{made} {rows} RETURN {}", often.join(", "))));
    }
    let mut wrong = Vec::new();
    for (graph, query) in &queries {
        // Each has the last of its five seconds: late by as much whatever
        // the limit is.
        let begun = Instant::now();
        let clock = || begun.elapsed() + Duration::from_secs(4);
        let answer = ask_by(&clock, graph, query, &Params::new(), &NoProcedures, &LIMITS);
        let took = begun.elapsed();
        let says = answer.err().map(|problem| problem.message);
        println!("{took:>9.1?}  {query:.100} {says:?}");
        if took > Duration::from_millis(1_500) {
            wrong.push(format!("{took:?} {query}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same for the clauses.
#[test]
fn a_clause_never_walks_a_long_text_unseen() {
    let g = drive();
    let s = "WITH reduce(s = '0', i IN range(1, 24) | s + s) AS s";
    #[rustfmt::skip]
    let queries = [
        "UNWIND range(1, 100000) AS i RETURN min(s) AS c",
        "UNWIND range(1, 100000) AS i RETURN max([s, i]) AS c",
        "UNWIND range(1, 100000) AS i WITH DISTINCT s RETURN count(*) AS c",
        "UNWIND range(1, 100000) AS i WITH s, count(*) AS c RETURN c",
        "UNWIND range(1, 100000) AS i RETURN count(DISTINCT s) AS c",
        "WITH [s + '1', s + '2', s + '3', s + '4'] AS all UNWIND range(1, 100000) AS i WITH all[i % 4] AS t ORDER BY t RETURN count(*) AS c",
        "UNWIND range(1, 100000) AS i MATCH (n) WHERE n.title = s RETURN count(*) AS c",
        "UNWIND range(1, 100000) AS i MATCH (n {title: s}) RETURN count(*) AS c",
        "UNWIND range(1, 100000) AS i MATCH (n) WHERE n.kind = s RETURN count(*) AS c",
        "UNWIND range(1, 1000000) AS i CALL db.propertyKeys() YIELD propertyKey WHERE propertyKey = s RETURN count(*) AS c",
    ];
    for query in queries {
        let begun = Instant::now();
        let answer = ask_with(
            &g,
            &format!("{s} {query}"),
            &Params::new(),
            &NoProcedures,
            &LIMITS,
        );
        let took = begun.elapsed();
        println!(
            "{took:>9.1?}  {query} {:?}",
            answer.as_ref().map(|t| t.rows.len())
        );
        assert!(
            !matches!(&answer, Err(p) if p.cause == Cause::Mistake),
            "{answer:?}"
        );
    }
    // Rows that are alike to their last letter, as many as may be kept.
    let g = large();
    for query in [
        "UNWIND range(1, 49000) AS i WITH i, [x IN range(1, 40) | 0] + i AS l ORDER BY l RETURN count(*) AS c",
        "WITH reduce(s = '0', i IN range(1, 11) | s + s) AS s UNWIND range(1, 40000) AS i WITH s + (i * 7919 % 40000) AS t ORDER BY t RETURN count(*) AS c",
    ] {
        let begun = Instant::now();
        let answer = ask_with(g, query, &Params::new(), &NoProcedures, &LIMITS);
        let took = begun.elapsed();
        println!("{took:>9.1?}  {query} {:?}", answer.as_ref().map(|t| t.rows.len()));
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
        "MATCH (a) WHERE «a.title =~ (a.title + '\\\\w{20}')» RETURN count(a)",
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
            (0..64)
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
        assert!(peak.is_none_or(|peak| peak < 64), "{start}: {peak:?} MB");
    }
}

/// A check is stopped like a run: by its steps, its time and whoever calls it
/// off. Two hundred places looked for by more properties than the graph keeps
/// indexes of are no more work than so many lookups.
#[test]
fn a_check_ends_like_a_run() {
    let mut drawing = Drawing::new();
    for i in 0..5_000 {
        let props = (0..20).map(|key| (format!("k{key}"), json!(format!("{key} of {i}"))));
        let props = serde_json::Value::Object(props.collect());
        drawing.node(&format!("n{i}"), "Resource", &format!("Thing {i}"), props);
    }
    let g = drawing.0.build();
    let places = |keys: usize, times: usize| {
        let all: Vec<String> = (0..times)
            .map(|i| format!("({{k{}: 1}})", i % keys))
            .collect();
        format!("MATCH {} RETURN 1 AS x", all.join(", "))
    };
    let check = |query: &str, steps: u64, spent: Duration, off: bool| {
        let (off, clock) = (AtomicBool::new(off), || spent);
        let budget = Budget {
            steps,
            rows: 0,
            bytes: LIMITS.bytes,
            answers: 0,
            printed: 0,
            hops: 15,
            deadline: Duration::from_secs(5),
            clock: &clock,
            cancelled: Some(&off),
            now_ms: NOW,
            seed: 1,
        };
        keeper_cypher::check_within(query, &g, &Params::new(), &NoProcedures, &budget)
            .map_err(|problem| (problem.cause, problem.message))
    };
    let begun = Instant::now();
    for keys in [1, 16, 17, 20] {
        let query = places(keys, 190);
        // One look at every node for each property, and a little for the rest.
        let enough = 12_000 * keys as u64 + 60_000;
        assert_eq!(
            check(&query, enough, Duration::ZERO, false),
            Ok(()),
            "{keys}"
        );
        assert!(
            check(&query, enough / 20, Duration::ZERO, false).is_err(),
            "{keys}"
        );
        let late = check(&query, enough, Duration::from_secs(6), false);
        assert_eq!(late, Err((Cause::Limit, TIME.to_owned())));
        let off = check(&query, enough, Duration::ZERO, true);
        assert_eq!(
            off,
            Err((Cause::Limit, "The query was called off.".to_owned()))
        );
        let answer = ask(&g, &query).unwrap_or_else(|p| panic!("{p:?}"));
        assert!(answer.rows.is_empty());
    }
    // More than may be is said before any of it is put in order.
    for query in [
        places(1, 1_300),
        places(20, 1_200),
        format!("MATCH (){} RETURN 1 AS x", ", ()".repeat(4_000)),
        format!("MATCH (){} RETURN 1 AS x", "--()".repeat(4_000)),
    ] {
        assert!(query.len() <= LONGEST, "{}", query.len());
        let says = "This query has more than 200 parts: ask in smaller ones.";
        let answer = check(&query, 20_000, Duration::ZERO, false);
        assert_eq!(answer, Err((Cause::Mistake, says.to_owned())));
    }
    // It took minutes when each place was looked for again in every round.
    assert!(
        begun.elapsed() < Duration::from_secs(60),
        "{:?}",
        begun.elapsed()
    );
}

/// A node is looked for where the fewest stand: by a value only a row tells
/// when few share it, and among its own kind when many do or when the index
/// cannot tell.
#[test]
fn a_node_is_looked_for_where_the_fewest_stand() {
    let mut drawing = Drawing::new();
    for i in 0..5_000 {
        let kind = if i < 40 { "Concept" } else { "Resource" };
        let status = ["draft", "done"][i % 2];
        drawing.node(
            &format!("n{i}"),
            kind,
            &format!("Thing {i}"),
            json!({"okf:status": status}),
        );
    }
    let g = drawing.0.build();
    for (query, steps, says) in [
        ("MATCH (d) MATCH (k:Concept {title: d.title}) RETURN count(*) AS c", 60_000, "40"),
        ("MATCH (d) MATCH (k:Concept) WHERE d.name = k.name RETURN count(*) AS c", 60_000, "40"),
        ("MATCH (d) WITH d LIMIT 1000 MATCH (k:Concept {status: d.status}) RETURN count(*) AS c", 100_000, "20000"),
        ("MATCH (d) WITH d LIMIT 1000 MATCH (k:Concept) WHERE k.title = d.kind RETURN count(*) AS c", 100_000, "0"),
    ] {
        let mut limits = LIMITS;
        limits.steps = steps;
        let answer = ask_with(&g, query, &Params::new(), &NoProcedures, &limits);
        let answer = answer.unwrap_or_else(|p| panic!("{query}: {p:?}"));
        assert_eq!(answer.rows[0][0].to_text(&g), says, "{query}");
    }
}

/// An answer has no more columns than a person can read.
#[test]
fn an_answer_has_64_columns_at_most() {
    let g = drive();
    let columns = |many: usize| {
        let all: Vec<String> = (0..many).map(|i| format!("{i} AS c{i}")).collect();
        all.join(", ")
    };
    let table = ask(&g, &format!("RETURN {}", columns(64))).unwrap_or_else(|p| panic!("{p:?}"));
    assert_eq!(table.columns.len(), 64);
    for (query, words) in [
        (format!("RETURN {}", columns(65)), "64"),
        (format!("WITH {} RETURN *, 7 AS one", columns(64)), "7"),
        (format!("WITH {} RETURN *", columns(65)), "RETURN *"),
    ] {
        let problem = ask(&g, &query).expect_err("too many");
        assert_eq!(
            problem.message,
            "`RETURN` answers at most 64 columns: return fewer, or several in one map as in `{a: …, b: …}`."
        );
        assert_eq!(&query[problem.span.start..problem.span.end], words);
    }
    // Between clauses there may be as many as there are.
    assert!(ask(&g, &format!("WITH {} RETURN c69", columns(70))).is_ok());
}

/// The patterns a query writes are read once, however many there are and
/// however many rows they judge.
#[test]
fn the_patterns_of_a_query_are_read_once() {
    let g = large();
    for many in [5, 40] {
        // Each holds for every node, so every one is asked of each.
        let all: Vec<String> = (0..many)
            .map(|i| format!("n.title =~ 'Thing .*|{i}'"))
            .collect();
        let query = format!("MATCH (n) WHERE {} RETURN count(n) AS c", all.join(" AND "));
        let table = ask(g, &query).unwrap_or_else(|p| panic!("{many}: {p:?}"));
        assert_eq!(table.rows[0][0].to_text(g), "5000");
    }
    // Those made anew for each row do not push out the one met in every row.
    let made = "MATCH (n) WITH n LIMIT 2000 WITH n, 'T.*' + (n.date IS NULL) + '|T.*' AS p WHERE n.title =~ p AND NOT n.title =~ (n.date + '.*') RETURN count(*) AS c";
    ask(g, made).unwrap_or_else(|p| panic!("{p:?}"));
}

/// What a query is given is looked at once, however often the query names it
/// and whatever its names are compared with.
#[test]
fn a_parameter_is_looked_at_once_however_often_it_is_named() {
    let g = drive();
    let words: Vec<String> = (0..100_000).map(|i| format!("w{i}")).collect();
    let (list, text) = (json!(words), json!("x".repeat(1 << 20)));
    let params: Params = [("a", &list), ("b", &list), ("c", &text), ("d", &text)]
        .map(|(name, value)| (name.to_owned(), keeper_cypher::Value::from_json(value)))
        .into();
    let many = |of: &dyn Fn(usize) -> String, times: usize, by: &str| {
        (0..times).map(of).collect::<Vec<_>>().join(by)
    };
    let columns = |of: &dyn Fn(usize) -> String| many(&|i| format!("{} AS x{i}", of(i)), 300, ", ");
    let named = |i: usize| ["$a", "$b", "$c", "$d"][i % 4].to_owned();
    for query in [
        format!("RETURN size([{}]) AS x", many(&named, 4000, ", ")),
        format!("WITH {}, count(*) AS c RETURN c", columns(&named)),
        format!(
            "WITH {}, count(*) AS c ORDER BY {} RETURN c",
            columns(&named),
            many(&named, 300, ", ")
        ),
        format!(
            "MATCH (n) WHERE {} RETURN n",
            many(&|_| "n.kind IN $a".to_owned(), 900, " OR ")
        ),
        format!(
            "MATCH (n)-[r]->() WHERE {} RETURN n",
            many(
                &|i| format!("(n.kind = {0} OR type(r) IN $b)", named(i)),
                300,
                " OR "
            )
        ),
    ] {
        forget_peak();
        let before = peak();
        let begun = Instant::now();
        let answer = keeper_cypher::check(&query, &g, &params, &NoProcedures);
        let (took, grown) = (begun.elapsed(), peak().zip(before).map(|(a, b)| a - b));
        println!("{took:>9.1?} {grown:?} MB more  {:.60}", query);
        assert!(answer.is_ok(), "{:.60}: {answer:?}", query);
        assert!(
            grown.is_none_or(|mb| mb < 32),
            "{:.60}: {grown:?} MB",
            query
        );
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

/// Rows that would come to more than an answer may are left out, and said to
/// be there.
#[test]
fn an_answer_ends_where_it_would_be_too_large() {
    let g = drive();
    let big = "WITH reduce(s = 'aaaaaaaaaaaaaaaa', i IN range(1, 17) | s + s) AS big";
    let answer = ask(
        &g,
        &format!("{big} UNWIND range(1, 1000) AS x RETURN x, big"),
    );
    let answer = answer.unwrap_or_else(|p| panic!("{p:?}"));
    assert_eq!((answer.rows.len(), answer.truncated), (7, true));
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
/// graph already in memory.
#[test]
#[ignore = "seconds of a release build"]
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
            assert!(times[95] <= Duration::from_millis(50), "{query}: {:?}", times[95]);
    }
}
