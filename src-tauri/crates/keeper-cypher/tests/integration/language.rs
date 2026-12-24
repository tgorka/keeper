//! openCypher's reading language, a query a line (E05-REQ-09): what it
//! answers over the drive of [`common`], column by column and row by row.

use super::common;

use common::{ask, ask_with, drive, rows, LIMITS};
use keeper_cypher::{Graph, NoProcedures, Params, Value};
use serde_json::{json, Value as Json};

/// Every case whose answer is not as written, together: one wrong rule
/// shows in all of them.
#[derive(Default)]
struct Suite {
    asked: usize,
    wrong: Vec<String>,
}

impl Suite {
    /// `query` answers `expected` in this order.
    fn is(&mut self, graph: &Graph, query: &str, columns: &str, expected: Json) {
        self.compare(graph, query, columns, expected, true);
    }

    /// `query` answers `expected` in any order.
    fn has(&mut self, graph: &Graph, query: &str, columns: &str, expected: Json) {
        self.compare(graph, query, columns, expected, false);
    }

    /// `RETURN <expression>` answers one value.
    fn value(&mut self, graph: &Graph, expression: &str, expected: Json) {
        let query = format!("RETURN {expression} AS v");
        self.compare(graph, &query, "v", json!([[expected]]), true);
    }

    fn compare(&mut self, graph: &Graph, query: &str, columns: &str, expected: Json, order: bool) {
        self.asked += 1;
        let Json::Array(mut expected) = expected else {
            panic!("rows");
        };
        let columns: Vec<&str> = columns.split(", ").collect();
        match ask(graph, query) {
            Ok(table) => {
                self.wrong.extend(common::called_wrong(graph, query));
                let mut found = rows(graph, &table);
                if !order {
                    found.sort_by_key(Json::to_string);
                    expected.sort_by_key(Json::to_string);
                }
                if table.columns != columns || found != expected {
                    self.wrong.push(format!(
                        "{query}\n  expected {columns:?} {}\n  answered {:?} {}",
                        json!(expected),
                        table.columns,
                        json!(found)
                    ));
                }
            }
            Err(problem) => self.wrong.push(format!("{query}\n  {problem:?}")),
        }
    }

    fn done(mut self, at_least: usize) {
        self.wrong.sort_unstable();
        self.wrong.dedup();
        assert!(
            self.wrong.is_empty(),
            "{} of {} wrong:\n{}",
            self.wrong.len(),
            self.asked,
            self.wrong.join("\n")
        );
        assert!(self.asked >= at_least, "only {} asked", self.asked);
    }
}

#[test]
fn values_and_operators() {
    let g = drive();
    let mut s = Suite::default();
    for (expression, expected) in [
        // Constants and how they are written.
        ("1", json!(1)),
        ("-7", json!(-7)),
        ("0x1F", json!(31)),
        ("0o17", json!(15)),
        ("1_000", json!(1000)),
        ("1.5", json!(1.5)),
        (".5", json!(0.5)),
        ("2e3", json!(2000.0)),
        ("'it\\'s'", json!("it's")),
        ("\"two\\nlines\"", json!("two\nlines")),
        ("'\\u0141\\u00f3d\\u017a'", json!("Łódź")),
        ("true", json!(true)),
        ("FALSE", json!(false)),
        ("null", json!(null)),
        ("[1, 'a', [true]]", json!([1, "a", [true]])),
        (
            "{a: 1, `b c`: {d: null}}",
            json!({"a": 1, "b c": {"d": null}}),
        ),
        // Reckoning.
        ("1 + 2 * 3", json!(7)),
        ("(1 + 2) * 3", json!(9)),
        ("7 / 2", json!(3)),
        ("-7 / 2", json!(-3)),
        ("7.0 / 2", json!(3.5)),
        ("7 % 4", json!(3)),
        ("-7 % 4", json!(-3)),
        ("2 ^ 3", json!(8.0)),
        ("2 ^ 3 ^ 2", json!(64.0)),
        ("-2 ^ 2", json!(4.0)),
        ("10 - 3 - 2", json!(5)),
        ("1 + 1.5", json!(2.5)),
        ("- (3)", json!(-3)),
        ("toString(-0.0) + toString(-(0.0))", json!("0.00.0")),
        ("1 + null", json!(null)),
        // Texts and lists put together.
        ("'a' + 'b'", json!("ab")),
        ("'n' + 1", json!("n1")),
        ("1 + 'n'", json!("1n")),
        ("'a' || 'b'", json!("ab")),
        ("[1] + [2, 3]", json!([1, 2, 3])),
        ("[1] + 2", json!([1, 2])),
        ("0 + [1]", json!([0, 1])),
        // Comparing, with what cannot be known.
        ("1 = 1.0", json!(true)),
        ("1 = '1'", json!(false)),
        ("1 <> 2", json!(true)),
        ("null = null", json!(null)),
        ("null <> 1", json!(null)),
        ("1 < 2 < 3", json!(true)),
        ("1 < 3 < 2", json!(false)),
        ("1 < 2 = true", json!(false)),
        ("(1 < 2) = true", json!(true)),
        ("1 < 'a'", json!(null)),
        ("'a' < 'b'", json!(true)),
        ("false < true", json!(true)),
        ("[1, 2] < [1, 3]", json!(true)),
        ("[1] < [1, 0]", json!(true)),
        ("[1, null] = [1, null]", json!(null)),
        ("[1, null] = [2, null]", json!(false)),
        ("[1, 2] = [1]", json!(false)),
        ("{a: 1} = {a: 1.0}", json!(true)),
        ("{a: 1} = {b: 1}", json!(false)),
        ("{a: null} = {a: 1}", json!(null)),
        ("0.0 / 0.0 = 0.0 / 0.0", json!(false)),
        ("1 IS NULL", json!(false)),
        ("null IS NULL", json!(true)),
        ("null IS NOT NULL", json!(false)),
        // Yes, no and unknown.
        ("true AND null", json!(null)),
        ("false AND null", json!(false)),
        ("true OR null", json!(true)),
        ("false OR null", json!(null)),
        ("true XOR false", json!(true)),
        ("true XOR true", json!(false)),
        ("true XOR null", json!(null)),
        ("NOT true", json!(false)),
        ("NOT NOT null", json!(null)),
        ("NOT 1 = 2 AND true", json!(true)),
        ("true OR false AND false", json!(true)),
        ("true XOR true OR true", json!(true)),
        // Looking in lists and texts.
        ("2 IN [1, 2]", json!(true)),
        ("3 IN [1, 2]", json!(false)),
        ("3 IN [1, null]", json!(null)),
        ("1 IN [1, null]", json!(true)),
        ("null IN [1]", json!(null)),
        ("null IN []", json!(false)),
        ("1 IN null", json!(null)),
        ("[1] IN [[1], [2]]", json!(true)),
        ("1 IN [1] = true", json!(true)),
        ("NOT 1 IN [2]", json!(true)),
        ("'harbor' STARTS WITH 'har'", json!(true)),
        ("'harbor' ENDS WITH 'bor'", json!(true)),
        ("'harbor' CONTAINS 'rbo'", json!(true)),
        ("'harbor' CONTAINS null", json!(null)),
        ("'harbor' CONTAINS 1", json!(null)),
        ("'a' + 'b' STARTS WITH 'ab'", json!(true)),
        ("'Harbor' =~ 'har.*'", json!(false)),
        ("'Harbor' =~ '(?i)har.*'", json!(true)),
        ("'Harbor' =~ 'arb'", json!(false)),
        ("null =~ 'a'", json!(null)),
        ("[10, 20, 30][0]", json!(10)),
        ("[10, 20, 30][-1]", json!(30)),
        ("[10, 20, 30][5]", json!(null)),
        ("[10, 20, 30][null]", json!(null)),
        ("[10, 20, 30, 40][1..3]", json!([20, 30])),
        ("[10, 20, 30][..2]", json!([10, 20])),
        ("[10, 20, 30][1..]", json!([20, 30])),
        ("[10, 20, 30][-2..]", json!([20, 30])),
        ("[10, 20, 30][2..1]", json!([])),
        ("[10, 20][0..null]", json!(null)),
        ("{a: {b: 5}}.a.b", json!(5)),
        ("{a: 1}['a']", json!(1)),
        ("{a: 1}.z", json!(null)),
        ("null.anything", json!(null)),
        // Choosing.
        (
            "CASE 2 WHEN 1 THEN 'one' WHEN 2 THEN 'two' END",
            json!("two"),
        ),
        ("CASE 3 WHEN 1 THEN 'one' END", json!(null)),
        ("CASE 3 WHEN 1 THEN 'one' ELSE 'many' END", json!("many")),
        (
            "CASE WHEN null THEN 1 WHEN 2 > 1 THEN 2 ELSE 3 END",
            json!(2),
        ),
        ("CASE null WHEN null THEN 1 ELSE 2 END", json!(2)),
        // Lists made from lists.
        ("[x IN [1, 2, 3] WHERE x > 1 | x * 10]", json!([20, 30])),
        ("[x IN [1, 2, 3] WHERE x > 1]", json!([2, 3])),
        ("[x IN [1, 2] | x + 1]", json!([2, 3])),
        ("[x IN null | x]", json!(null)),
        (
            "[x IN [[1, 2], [3]] | [y IN x | y * 2]]",
            json!([[2, 4], [6]]),
        ),
        ("all(x IN [1, 2] WHERE x > 0)", json!(true)),
        ("all(x IN [1, null] WHERE x > 0)", json!(null)),
        ("all(x IN [0, null] WHERE x > 0)", json!(false)),
        ("all(x IN [] WHERE x > 0)", json!(true)),
        ("any(x IN [1, null] WHERE x > 0)", json!(true)),
        ("any(x IN [0, null] WHERE x > 0)", json!(null)),
        ("none(x IN [1, 2] WHERE x > 2)", json!(true)),
        ("none(x IN [3, null] WHERE x > 2)", json!(false)),
        ("single(x IN [1, 2, 3] WHERE x = 2)", json!(true)),
        ("single(x IN [2, 2] WHERE x = 2)", json!(false)),
        ("reduce(sum = 0, x IN [1, 2, 3] | sum + x)", json!(6)),
        ("reduce(s = '', x IN ['a', 'b'] | s + x)", json!("ab")),
        ("reduce(sum = 0, x IN null | sum + x)", json!(null)),
    ] {
        s.value(&g, expression, expected);
    }
    s.done(100);
}

#[test]
fn functions_of_one_value() {
    let g = drive();
    let mut s = Suite::default();
    for (expression, expected) in [
        ("toLower('ŁÓDŹ')", json!("łódź")),
        ("TOUPPER('łódź')", json!("ŁÓDŹ")),
        ("trim('  a ')", json!("a")),
        ("lTrim('  a ')", json!("a ")),
        ("rTrim('  a ')", json!("  a")),
        ("replace('a-b-c', '-', '+')", json!("a+b+c")),
        ("replace('abc', '', '+')", json!("abc")),
        ("split('a,b,,c', ',')", json!(["a", "b", "", "c"])),
        ("substring('harbor', 1, 3)", json!("arb")),
        ("substring('harbor', 3)", json!("bor")),
        ("substring('Łódź', 1, 2)", json!("ód")),
        ("substring('ab', 5)", json!("")),
        ("left('harbor', 3)", json!("har")),
        ("right('harbor', 3)", json!("bor")),
        ("right('ab', 5)", json!("ab")),
        ("toString(12)", json!("12")),
        ("toString(1.0)", json!("1.0")),
        ("toString(true)", json!("true")),
        ("toInteger('42')", json!(42)),
        ("toInteger('4.9')", json!(4)),
        ("toInteger(' 7 ')", json!(7)),
        ("toInteger('x')", json!(null)),
        ("toInteger(3.9)", json!(3)),
        ("toFloat('1.5')", json!(1.5)),
        ("toFloat(2)", json!(2.0)),
        ("toFloat('x')", json!(null)),
        ("toBoolean('TRUE')", json!(true)),
        ("toBoolean('maybe')", json!(null)),
        ("abs(-3)", json!(3)),
        ("abs(-1.5)", json!(1.5)),
        ("ceil(1.2)", json!(2.0)),
        ("floor(1.8)", json!(1.0)),
        ("round(1.5)", json!(2.0)),
        ("round(-1.5)", json!(-1.0)),
        ("round(2.71828, 2)", json!(2.72)),
        ("sign(-2)", json!(-1)),
        ("sign(0.0)", json!(0)),
        ("sqrt(9)", json!(3.0)),
        ("size([1, 2])", json!(2)),
        ("size('Łódź')", json!(4)),
        ("size([])", json!(0)),
        ("isEmpty([])", json!(true)),
        ("isEmpty('a')", json!(false)),
        ("head([1, 2])", json!(1)),
        ("head([])", json!(null)),
        ("last([1, 2])", json!(2)),
        ("tail([1, 2, 3])", json!([2, 3])),
        ("tail([])", json!([])),
        ("reverse([1, 2])", json!([2, 1])),
        ("reverse('abc')", json!("cba")),
        ("range(1, 4)", json!([1, 2, 3, 4])),
        ("range(0, 10, 5)", json!([0, 5, 10])),
        ("range(3, 1, -1)", json!([3, 2, 1])),
        ("range(3, 1)", json!([])),
        ("coalesce(null, null, 3)", json!(3)),
        ("coalesce(null)", json!(null)),
        ("keys({b: 1, a: 2})", json!(["a", "b"])),
        ("properties({a: 1})", json!({"a": 1})),
        ("toLower(null)", json!(null)),
        ("size(null)", json!(null)),
        ("exp(0)", json!(1.0)),
        ("log(1)", json!(0.0)),
        ("log10(1000)", json!(3.0)),
        ("round(pi(), 1)", json!(3.1)),
        ("atan2(0, 1)", json!(0.0)),
        ("0 <= rand() < 1", json!(true)),
        // Dates are text in ISO form.
        ("date()", json!("2026-12-22")),
        ("date('2026-12-22')", json!("2026-12-22")),
        ("date('20261222')", json!("2026-12-22")),
        ("date({year: 2026, month: 2, day: 3})", json!("2026-02-03")),
        ("date('2026-12-22T09:00:00Z')", json!("2026-12-22")),
        ("datetime()", json!("2026-12-22T10:00:00.000Z")),
        ("datetime('2026-12-22')", json!("2026-12-22T00:00:00.000Z")),
        (
            "datetime('2026-12-22T09:30:00+01:00')",
            json!("2026-12-22T09:30:00.000+01:00"),
        ),
        (
            "datetime({year: 2026, month: 12, day: 22, hour: 1, timezone: '+02:00'})",
            json!("2026-12-22T01:00:00.000+02:00"),
        ),
        (
            "datetime('2026-12-22T01:00:00+02:00') + duration('P1D')",
            json!("2026-12-23T01:00:00.000+02:00"),
        ),
        // A moment is the day and the hour of the clock it is written by.
        ("date('2026-12-22T01:00:00+02:00')", json!("2026-12-22")),
        ("datetime('2026-12-22T01:00:00+02:00').hour", json!(1)),
        ("'2026-12-22T01:00:00+02:00'.hour", json!(1)),
        ("datetime('2026-12-22T01:00:00+02:00').day", json!(22)),
        (
            "datetime('2026-12-22T01:00:00+02:00').epochMillis",
            json!(1_797_894_000_000_i64),
        ),
        // Two stand to each other as they happen, however many digits and
        // whatever clock each has.
        (
            "datetime('2026-12-22T10:00:00Z') < datetime('2026-12-22T10:00:00.5Z')",
            json!(true),
        ),
        (
            "'2026-12-22T10:00:00Z' < datetime('2026-12-22T10:00:00.001Z')",
            json!(true),
        ),
        (
            "'2026-12-22T10:00:00Z' = datetime('2026-12-22T10:00:00Z')",
            json!(true),
        ),
        (
            "'2026-12-22T10:00:00Z' >= datetime('2026-12-22T10:00:00Z')",
            json!(true),
        ),
        (
            "datetime('2026-12-22T01:00:00+02:00') < datetime('2026-12-21T23:30:00Z')",
            json!(true),
        ),
        (
            "datetime('2026-12-22T01:00:00+02:00') = datetime('2026-12-21T23:00:00Z')",
            json!(true),
        ),
        (
            "'2026-12-22T01:00:00+02:00' IN ['2026-12-21T23:00Z']",
            json!(true),
        ),
        (
            "duration.between('2026-12-22T01:00:00+02:00', '2026-12-21T23:30:00Z')",
            json!("PT30M"),
        ),
        ("date({year: 2026, month: 2, day: 30})", json!(null)),
        (
            "[d IN ['2026-01-05', 'soon'] | date(d)]",
            json!(["2026-01-05", null]),
        ),
        ("timestamp()", json!(1_797_933_600_000_i64)),
        ("date('2026-12-22') > date('2026-12-01')", json!(true)),
        ("date() - duration('P30D')", json!("2026-11-22")),
        (
            "date() - duration({months: 1, days: 2})",
            json!("2026-11-20"),
        ),
        ("date('2026-12-22').year", json!(2026)),
        ("date('2026-12-22').month", json!(12)),
        ("date('2026-12-22').dayOfWeek", json!(2)),
        (
            "duration.inDays('2026-12-01', '2026-12-22').days",
            json!(21),
        ),
        (
            "duration.between(date('2026-01-15'), date('2026-03-20'))",
            json!("P2M5D"),
        ),
    ] {
        s.value(&g, expression, expected);
    }
    s.done(75);
}

/// Moments written in many ways are put in order, grouped and found as the
/// moments they are.
#[test]
fn moments_are_sorted_grouped_and_found_as_they_happen() {
    let g = drive();
    let mut s = Suite::default();
    let all = "UNWIND ['2026-12-22T10:00:00.5Z', '2026-12-22T01:00:00+02:00', '2026-12-22T10:00:00Z', '2026-12-21T23:30Z', '2026-12-22', '2026-12-21T23:00:00.000Z', '2026-12-22T09:59:59.999Z'] AS t";
    s.is(
        &g,
        &format!("{all} RETURN t ORDER BY t, 1"),
        "t",
        json!([
            ["2026-12-22T01:00:00+02:00"],
            ["2026-12-21T23:00:00.000Z"],
            ["2026-12-21T23:30Z"],
            ["2026-12-22"],
            ["2026-12-22T09:59:59.999Z"],
            ["2026-12-22T10:00:00Z"],
            ["2026-12-22T10:00:00.5Z"]
        ]),
    );
    s.is(
        &g,
        &format!("{all} RETURN count(DISTINCT t) AS c, min(t) AS first, max(t) AS last"),
        "c, first, last",
        json!([[6, "2026-12-22T01:00:00+02:00", "2026-12-22T10:00:00.5Z"]]),
    );
    // A moment beside a day alone is of the day its own clock shows, and
    // beside another moment it is where it happens.
    let written = [
        "2025-12-31",
        "2025-12-31T23:30:00Z",
        "2026-01-01",
        "2026-01-01T00:30:00+02:00",
        "2026-01-01T00:00:00Z",
        "2026-01-01 10:00:00",
        "2026-01-01T23:59:59.999-08:00",
        "2026-01-02",
        "2026-01-02T00:00:00+14:00",
        "soon",
    ];
    let mut d = common::Drawing::new();
    for (i, date) in written.iter().enumerate() {
        d.node(&format!("d{i}"), "Resource", date, json!({"at": date}));
    }
    let dated = d.0.build();
    let first = json!(written[2..7].iter().map(|t| [t]).collect::<Vec<_>>());
    for query in [
        "MATCH (n) WHERE n.at >= '2026-01-01' AND n.at < '2026-01-02' RETURN n.at AS t",
        "MATCH (n) WHERE '2026-01-01' <= n.at < '2026-01-02' RETURN n.at AS t",
        "MATCH (n) WHERE n.at >= date('2026-01-01') AND NOT n.at >= date('2026-01-02') RETURN n.at AS t",
        "MATCH (n) WHERE [n.at] >= ['2026-01-01'] AND [n.at] < ['2026-01-02'] RETURN n.at AS t",
    ] {
        s.is(&dated, query, "t", first.clone());
    }
    for (moment, times) in [
        ("2026-01-01 00:00:00", 4),
        ("2025-12-31T22:30:00Z", 6),
        ("2026-01-01T11:00:00+01:00", 3),
    ] {
        s.is(
            &dated,
            &format!(
                "MATCH (n) WHERE n.at CONTAINS ':' AND n.at >= '{moment}' RETURN count(n) AS c"
            ),
            "c",
            json!([[times]]),
        );
    }
    s.value(
        &dated,
        "'2026-01-01 10:00:00' = '2026-01-01T12:00:00+02:00'",
        json!(true),
    );
    s.value(&dated, "date('2026-01-01 10:00:00')", json!("2026-01-01"));
    // With a blank and without seconds it is a title that begins with a time.
    s.is(
        &dated,
        "UNWIND ['2026-12-22 10:00', '2026-12-22 09:30 Harbor', '2026-12-22T10:00', '2026-12-22 08:15'] AS t RETURN DISTINCT t ORDER BY t",
        "t",
        json!([["2026-12-22 08:15"], ["2026-12-22 09:30 Harbor"], ["2026-12-22 10:00"], ["2026-12-22T10:00"]]),
    );
    // Found by its value and by looking at every node alike.
    let mut d = common::Drawing::new();
    d.node("a", "Resource", "A", json!({"at": "2026-12-22T10:00:00Z"}));
    d.node(
        "b",
        "Resource",
        "B",
        json!({"at": "2026-12-22T12:00:00.000+02:00"}),
    );
    d.node(
        "c",
        "Resource",
        "C",
        json!({"at": "2026-12-22T10:00:00.250Z"}),
    );
    let g = d.0.build();
    for query in [
        "MATCH (n) WHERE n.at = datetime('2026-12-22T10:00:00Z') RETURN n.title AS t ORDER BY t",
        "MATCH (n {at: '2026-12-22T05:00:00-05:00'}) RETURN n.title AS t ORDER BY t",
        "MATCH (n) WHERE NOT n.at <> datetime('2026-12-22T10:00:00Z') RETURN n.title AS t ORDER BY t",
        "MATCH (n) WHERE n.at < datetime('2026-12-22T10:00:00.001Z') RETURN n.title AS t ORDER BY t",
        "MATCH (n) WITH n ORDER BY n.at, n.title RETURN n.title AS t LIMIT 2",
    ] {
        s.is(&g, query, "t", json!([["A"], ["B"]]));
    }
    s.done(7);
}

/// A kind and a relation's type stay names under whatever name a query gives
/// them: what they are compared with is read as a query writes such names.
/// Each query is asked twice, with the short words and with the whole ones.
#[test]
fn a_name_stays_one_under_any_other() {
    let g = drive();
    let mut wrong = Vec::new();
    for query in [
        "MATCH (n) WITH n.kind AS k WHERE k = 'Folder' RETURN count(*) AS c",
        "MATCH (n) WITH labels(n) AS all WHERE all = ['Folder'] RETURN count(*) AS c",
        "MATCH (n) WITH labels(n)[0] AS k WITH k AS j WHERE 'Folder' = j RETURN count(*) AS c",
        "MATCH (n) WHERE any(k IN labels(n) WHERE k = 'Folder') RETURN count(*) AS c",
        "MATCH (n) WHERE [k IN labels(n) WHERE k <> 'Folder'] = [] RETURN count(*) AS c",
        "MATCH (n) UNWIND labels(n) AS k WITH k WHERE k IN ['Folder', 'File'] RETURN count(*) AS c",
        "MATCH ()-[r]->() WITH type(r) AS t WHERE t = 'links_to' RETURN count(*) AS c",
        "MATCH ()-[r]->() WITH DISTINCT type(r) AS t WHERE t <> 'links_to' RETURN collect(t) AS c",
        "MATCH ()-[r]->() WITH collect(type(r)) AS all WHERE 'links_to' IN all RETURN size(all) AS c",
        "MATCH p = (:File)-[*2]->() WHERE all(t IN [r IN relationships(p) | type(r)] WHERE t = 'links_to') RETURN count(*) AS c",
        "MATCH p = (:Folder)-->() WHERE nodes(p)[1].kind = 'File' RETURN count(*) AS c",
        "MATCH (n) WITH n.kind AS k RETURN sum(CASE k WHEN 'Folder' THEN 1 ELSE 0 END) AS c",
        "MATCH (n) WITH n.kind AS k, count(*) AS c ORDER BY k = 'Folder' DESC LIMIT 1 RETURN c",
        "MATCH (n) WITH coalesce(n.kind, 'x') AS k WHERE k = 'Folder' RETURN count(*) AS c",
        "MATCH (n) WITH CASE WHEN n:Folder THEN 'Folder' ELSE n.kind END AS k WHERE k = 'Folder' RETURN count(*) AS c",
        "MATCH (n) WITH n.kind AS k WHERE k IN ['Folder', n.title] RETURN count(*) AS c",
        "MATCH (n) WITH head(labels(n)) AS k WHERE k IN ['Folder'] RETURN count(*) AS c",
        "MATCH (n) WITH max(n.kind) AS k WHERE k >= 'Folder' RETURN k AS c",
        "CALL { MATCH (n) RETURN n.kind AS k } WITH k WHERE k = 'Folder' RETURN count(*) AS c",
        "CALL db.labels() YIELD label WHERE label = 'Folder' RETURN count(*) AS c",
        "CALL db.relationshipTypes() YIELD relationshipType AS t WHERE t = 'links_to' RETURN count(*) AS c",
        // What it is compared with may come from anywhere too.
        "UNWIND ['Folder', 'File'] AS k MATCH (n) WHERE n.kind = k RETURN k = n.kind AS same, count(*) AS c",
        "UNWIND ['Folder', 'File'] AS k MATCH (n {kind: k}) RETURN count(*) AS c",
        "WITH 'links_to' AS t MATCH ()-[r]->() WHERE type(r) = t RETURN count(*) AS c",
        "WITH ['Folder', 'Tag'] AS all MATCH (n) WHERE n.kind IN all RETURN count(*) AS c",
        "WITH 'Tag' AS one MATCH (n) WHERE n.kind IN ['Folder', one] RETURN count(*) AS c",
        "WITH {k: 'Folder'} AS m MATCH (n) WHERE m.k = n.kind RETURN count(*) AS c",
        "WITH 'Folder' AS k RETURN COUNT { MATCH (n) WHERE k IN labels(n) } AS c",
        // And it stays one in a map, in a list of many sorts and out of them.
        "MATCH (n) WITH n {.kind, .title} AS m WHERE m.kind = 'Folder' RETURN count(*) AS c",
        "MATCH (n) WITH collect(n {.*}) AS all UNWIND all AS m WITH m WHERE m.kind IN ['Folder', 'File'] RETURN count(*) AS c",
        "MATCH (n) WHERE n['kind'] = 'Folder' RETURN count(*) AS c",
        "MATCH (n) WHERE properties(n).kind = 'Folder' RETURN count(*) AS c",
        "MATCH (n) WHERE [n.title, n.kind, 1][1] = 'Folder' RETURN count(*) AS c",
        "MATCH (n) WHERE [n.kind, 1] = ['Folder', 1] RETURN count(*) AS c",
        "MATCH (n) WHERE {k: n.kind, l: [n.kind]} = {k: 'Folder', l: ['Folder']} RETURN count(*) AS c",
        "MATCH (n) WITH reduce(k = '', x IN [n.kind] | x) AS k WHERE 'Folder' = k RETURN count(*) AS c",
        "MATCH ()-[r]->() WITH {t: type(r)} AS m WHERE m.t = 'links_to' RETURN count(*) AS c",
        "MATCH ()-[r]->() WITH [type(r), 1] AS l WHERE 'links_to' IN l RETURN count(*) AS c",
    ] {
        let whole = query
            .replace("'Folder'", "'Collection'")
            .replace("'File'", "'Resource'")
            .replace("'links_to'", "'okf:links_to'");
        assert_ne!(query, whole);
        let answer = |query: &str| {
            let table = ask(&g, query).unwrap_or_else(|p| panic!("{query}: {p:?}"));
            rows(&g, &table)
        };
        let (short, whole) = (answer(query), answer(&whole));
        let nothing = short.is_empty() || short == [json!([0])];
        if short != whole || nothing {
            wrong.push(format!("{query}\n  {short:?}\n  {whole:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // However a node is looked for, by its value or among all.
    let mut d = common::Drawing::new();
    d.node("a", "Collection", "Folder", json!({}));
    d.node("b", "Resource", "Collection", json!({}));
    d.node("c", "Resource", "Other", json!({}));
    let titled = d.0.build();
    for query in [
        "MATCH (a:Folder) MATCH (b) WHERE b.title = a.kind RETURN b.title AS t ORDER BY t",
        "MATCH (a:Folder) MATCH (b {title: a.kind}) RETURN b.title AS t ORDER BY t",
        "MATCH (a:Folder), (b) WHERE NOT b.title <> a.kind RETURN b.title AS t ORDER BY t",
        "MATCH (a:Folder) WITH {k: a.kind} AS m MATCH (b) WHERE b.title = m.k RETURN b.title AS t ORDER BY t",
    ] {
        let table = ask(&titled, query).unwrap_or_else(|p| panic!("{query}: {p:?}"));
        let expected = [json!(["Collection"]), json!(["Folder"])];
        assert_eq!(rows(&titled, &table), expected, "{query}");
    }
    // A text that is only spelt so is itself.
    let mut s = Suite::default();
    s.value(&g, "'Folder' = 'Collection'", json!(false));
    s.is(&g, "MATCH (n {title: 'Plan'}) RETURN {kind: 'Folder'}.kind = 'Folder' AS a, 'x' + n.kind = 'xResource' AS b, reverse(n.kind) = 'File' AS c", "a, b, c", json!([[true, true, false]]));
    s.done(2);
}

#[test]
fn patterns_and_their_conditions() {
    let g = drive();
    let mut s = Suite::default();
    let titles = |all: &[&str]| -> Json { all.iter().map(|t| json!([t])).collect() };

    // Nodes.
    s.is(&g, "MATCH (n) RETURN count(*)", "count(*)", json!([[13]]));
    s.has(
        &g,
        "MATCH (n:Collection) RETURN n.title AS t",
        "t",
        titles(&["Drive", "Notes", "Work", "Archive", "Empty"]),
    );
    s.has(
        &g,
        "MATCH (n:Folder) WHERE n.title > 'M' RETURN n.title AS t",
        "t",
        titles(&["Notes", "Work"]),
    );
    s.has(
        &g,
        "MATCH (n:folder|concept) WHERE n.title STARTS WITH 'H' RETURN n.title AS t",
        "t",
        titles(&["Harbor"]),
    );
    s.has(
        &g,
        "MATCH (n:Tag|Concept) RETURN n.title AS t",
        "t",
        titles(&["Harbor", "work", "plan"]),
    );
    s.has(
        &g,
        "MATCH (n:!File&!Folder) RETURN n.title AS t",
        "t",
        titles(&["Harbor", "work", "plan"]),
    );
    s.is(&g, "MATCH (n:File:Folder) RETURN n", "n", json!([]));
    s.is(&g, "MATCH (n:%) RETURN count(n) AS c", "c", json!([[13]]));
    s.is(
        &g,
        "MATCH (n {title: 'Plan'}) RETURN n",
        "n",
        json!([["plan"]]),
    );
    s.is(
        &g,
        "MATCH (n:File {extension: 'md', `okf:status`: 'draft'}) RETURN n.title AS t ORDER BY t",
        "t",
        titles(&["Diary", "Plan"]),
    );
    s.is(
        &g,
        "MATCH (n:File WHERE n.extension = 'pdf') RETURN n.title",
        "n.title",
        titles(&["Report"]),
    );
    s.is(
        &g,
        "MATCH (n) WHERE id(n) = 'plan' RETURN n.title AS t",
        "t",
        titles(&["Plan"]),
    );
    s.is(
        &g,
        "MATCH (n) WHERE elementId(n) = 'plan' RETURN n.title AS t",
        "t",
        titles(&["Plan"]),
    );
    s.is(&g, "MATCH (n {title: null}) RETURN n", "n", json!([]));
    s.is(&g, "MATCH (n:Vocabulary) RETURN n", "n", json!([]));
    s.is(&g, "MATCH () RETURN count(*) AS c", "c", json!([[13]]));

    // Relations in every direction.
    s.has(
        &g,
        "MATCH (a {title: 'Plan'})-[:links_to]->(b) RETURN b.title AS t",
        "t",
        titles(&["Report", "Łódź"]),
    );
    s.has(
        &g,
        "MATCH (a {title: 'Plan'})<-[:links_to]-(b) RETURN b.title AS t",
        "t",
        titles(&["Diary"]),
    );
    s.has(
        &g,
        "MATCH (a {title: 'Plan'})-[:links_to]-(b) RETURN b.title AS t",
        "t",
        titles(&["Report", "Łódź", "Diary"]),
    );
    s.has(
        &g,
        "MATCH (a {title: 'Plan'})<-[:links_to]->(b) RETURN b.title AS t",
        "t",
        titles(&["Report", "Łódź", "Diary"]),
    );
    s.has(
        &g,
        "MATCH (a {title: 'Plan'})-->(b) RETURN b.title AS t",
        "t",
        titles(&["Report", "Łódź", "Harbor", "work", "plan"]),
    );
    s.has(
        &g,
        "MATCH (a {title: 'Plan'})<--(b) RETURN b.title AS t",
        "t",
        titles(&["Notes", "Diary"]),
    );
    s.is(
        &g,
        "MATCH (a {title: 'Plan'})--(b) RETURN count(b) AS c",
        "c",
        json!([[7]]),
    );
    s.is(
        &g,
        "MATCH ()-[r]->() RETURN count(r) AS c",
        "c",
        json!([[17]]),
    );
    s.is(
        &g,
        "MATCH ()-[r]-() RETURN count(r) AS c",
        "c",
        json!([[34]]),
    );
    s.is(
        &g,
        "MATCH (:Folder)-[r:contains]->(:File) RETURN count(r) AS c",
        "c",
        json!([[5]]),
    );
    s.has(
        &g,
        "MATCH (a)-[r:about|`okf:links_to`]->(b {title: 'Harbor'}) RETURN type(r) AS t",
        "t",
        titles(&["okf:about"]),
    );
    s.is(
        &g,
        "MATCH (a)-[r:okf:links_to]->(b) RETURN count(*) AS c",
        "c",
        json!([[4]]),
    );
    s.is(
        &g,
        "MATCH (a)-[r:links_to|:about]->(b) RETURN count(*) AS c",
        "c",
        json!([[5]]),
    );
    s.is(
        &g,
        "MATCH (a)-[r:!contains]->(b) RETURN count(*) AS c",
        "c",
        json!([[8]]),
    );
    s.is(
        &g,
        "MATCH (a)-[r {order_key: 'b'}]->(b) RETURN b.title AS t ORDER BY t",
        "t",
        titles(&["Archive", "Work", "Łódź"]),
    );
    s.is(
        &g,
        "MATCH (a)-[r:contains WHERE r.order_key > 'b']->(b) RETURN b.title AS t ORDER BY t",
        "t",
        titles(&["Diary", "Empty"]),
    );

    // Several relations, none of them twice in one match.
    s.is(&g, "MATCH (a:Folder)-->(b:Folder)-->(c:File) RETURN a.title AS a, b.title AS b, c.title AS c ORDER BY b, c", "a, b, c",
        json!([["Work", "Archive", "Old"], ["Drive", "Notes", "Diary"], ["Drive", "Notes", "Plan"], ["Drive", "Notes", "Łódź"], ["Drive", "Work", "Report"]]));
    s.has(
        &g,
        "MATCH (a {title: 'Notes'})-[:contains]->()<-[:contains]-(b) RETURN b",
        "b",
        json!([]),
    );
    s.is(&g, "MATCH (a {title: 'Notes'})-[:contains]->(x) MATCH (x)<-[:contains]-(b) RETURN count(b) AS c", "c", json!([[3]]));
    s.has(&g, "MATCH (a:File)-[:HAS_TAG]->(t)<-[:HAS_TAG]-(b:File) WHERE a.title < b.title RETURN a.title AS a, b.title AS b, t.text AS t", "a, b, t", json!([["Plan", "Report", "work"]]));
    s.is(
        &g,
        "MATCH (a {title: 'Plan'}), (b {title: 'Harbor'}) RETURN a.title + b.title AS t",
        "t",
        titles(&["PlanHarbor"]),
    );
    s.is(
        &g,
        "MATCH (a:Tag), (b:Tag) RETURN count(*) AS c",
        "c",
        json!([[4]]),
    );
    s.is(
        &g,
        "MATCH (a:Tag), (b:Tag) WHERE a <> b RETURN count(*) AS c",
        "c",
        json!([[2]]),
    );
    s.has(&g, "MATCH (a)-[:links_to]->(b), (b)-[:links_to]->(c), (c)-[:links_to]->(a) WHERE a.title = 'Plan' RETURN b.title AS b, c.title AS c", "b, c", json!([["Report", "Diary"]]));
    s.has(&g, "MATCH (a:Folder), (b:Folder) WHERE a.title = 'Drive' AND (a)-[:contains]->(b) RETURN b.title AS t", "t", titles(&["Notes", "Work", "Empty"]));
    s.is(&g, "MATCH (a)-[r]->(b) WHERE type(r) = 'contains' AND endNode(r).title = 'Old' RETURN startNode(r).title AS t", "t", titles(&["Archive"]));
    s.is(
        &g,
        "MATCH (a)-[r:links_to]->(b) MATCH (a)-[r]->(c) RETURN count(*) AS c",
        "c",
        json!([[4]]),
    );

    // As far as it goes.
    s.has(
        &g,
        "MATCH (f {title: 'Work'})-[:contains*]->(x) RETURN x.title AS t",
        "t",
        titles(&["Report", "Archive", "Old"]),
    );
    s.has(
        &g,
        "MATCH (f {title: 'Work'})-[:contains*2]->(x) RETURN x.title AS t",
        "t",
        titles(&["Old"]),
    );
    s.has(
        &g,
        "MATCH (f {title: 'Drive'})-[:contains*2..3]->(x:File) RETURN x.title AS t",
        "t",
        titles(&["Plan", "Łódź", "Diary", "Report", "Old"]),
    );
    s.has(
        &g,
        "MATCH (f {title: 'Work'})-[:contains*0..1]->(x) RETURN x.title AS t",
        "t",
        titles(&["Work", "Report", "Archive"]),
    );
    s.has(
        &g,
        "MATCH (f {title: 'Work'})-[:contains*..1]->(x) RETURN x.title AS t",
        "t",
        titles(&["Report", "Archive"]),
    );
    s.has(
        &g,
        "MATCH (x)<-[:contains*]-(f {title: 'Work'}) RETURN x.title AS t",
        "t",
        titles(&["Report", "Archive", "Old"]),
    );
    s.has(
        &g,
        "MATCH (f {title: 'Work'})-[:contains]->+(x) RETURN x.title AS t",
        "t",
        titles(&["Report", "Archive", "Old"]),
    );
    s.has(
        &g,
        "MATCH (f {title: 'Work'})-[:contains]->{2,2}(x) RETURN x.title AS t",
        "t",
        titles(&["Old"]),
    );
    s.has(
        &g,
        "MATCH (f {title: 'Work'})-[:contains]->*(x) RETURN x.title AS t",
        "t",
        titles(&["Work", "Report", "Archive", "Old"]),
    );
    s.is(
        &g,
        "MATCH (f {title: 'Work'})-[r:contains*2]->(x) RETURN [y IN r | y.order_key] AS k",
        "k",
        json!([[["b", "a"]]]),
    );
    s.is(
        &g,
        "MATCH (x)<-[r:contains*2]-(f {title: 'Work'}) RETURN [y IN r | y.order_key] AS k",
        "k",
        json!([[["a", "b"]]]),
    );
    s.is(
        &g,
        "MATCH (x {title: 'Old'})<-[r:contains*2]-(f) RETURN [y IN r | y.order_key] AS k",
        "k",
        json!([[["a", "b"]]]),
    );
    s.is(
        &g,
        "MATCH (a {title: 'Plan'})-[:links_to*]->(b {title: 'Plan'}) RETURN count(*) AS c",
        "c",
        json!([[1]]),
    );
    s.has(
        &g,
        "MATCH (a {title: 'Plan'})-[:links_to*]->(b) RETURN DISTINCT b.title AS t",
        "t",
        titles(&["Report", "Łódź", "Diary", "Plan"]),
    );
    s.has(
        &g,
        "MATCH (a {title: 'Plan'})-[:links_to*]-(b) RETURN DISTINCT b.title AS t",
        "t",
        titles(&["Report", "Łódź", "Diary", "Plan"]),
    );
    s.has(
        &g,
        "MATCH (a {title: 'Łódź'})-[:links_to*]-(b) RETURN DISTINCT b.title AS t",
        "t",
        titles(&["Report", "Diary", "Plan"]),
    );
    s.has(
        &g,
        "MATCH (a {title: 'Łódź'})-[:links_to*0..]-(b) RETURN DISTINCT b.title AS t",
        "t",
        titles(&["Report", "Diary", "Plan", "Łódź"]),
    );
    s.is(&g, "MATCH (f:Folder)-[:contains*]->(x:File) RETURN f.title AS f, count(DISTINCT x) AS c ORDER BY c DESC, f", "f, c",
        json!([["Drive", 5], ["Notes", 3], ["Work", 2], ["Archive", 1]]));

    // A condition on each relation of a way may read the node it ends on.
    s.has(&g, "MATCH (a {title: 'Drive'})-[r:contains* WHERE r.order_key <> 'b' OR b.extension = 'txt']->(b) RETURN b.title AS t", "t", titles(&["Notes", "Empty", "Plan", "Diary", "Old"]));
    s.has(
        &g,
        "MATCH (a {title: 'Notes'})-[:contains* {order_key: b.status}]->(b) RETURN b",
        "b",
        json!([]),
    );
    s.is(&g, "MATCH (a {title: 'Plan'})-[r:about]->()<-[s* {predicate: r.predicate}]-(b) RETURN count(*) AS c", "c", json!([[0]]));

    // Round and back to where it began.
    s.is(
        &g,
        "MATCH (a)-[:links_to*]->(a) RETURN count(DISTINCT a) AS c",
        "c",
        json!([[3]]),
    );
    s.is(
        &g,
        "MATCH (a)-[:links_to*3]->(a) RETURN a.title AS t ORDER BY t",
        "t",
        titles(&["Diary", "Plan", "Report"]),
    );
    s.is(&g, "MATCH (a)-[:links_to]->(a) RETURN a", "a", json!([]));

    // Paths by name.
    s.is(
        &g,
        "MATCH p = (a {title: 'Diary'})-[:links_to]->(b) RETURN p",
        "p",
        json!([[["diary", "r12", "plan"]]]),
    );
    s.is(
        &g,
        "MATCH p = (a {title: 'Plan'})<-[:links_to]-(b) RETURN p",
        "p",
        json!([[["plan", "r12", "diary"]]]),
    );
    s.is(&g, "MATCH p = (:Folder {title: 'Work'})-[:contains*]->(x:File) RETURN [n IN nodes(p) | n.title] AS t, length(p) AS l ORDER BY l", "t, l",
        json!([[["Work", "Report"], 1], [["Work", "Archive", "Old"], 2]]));
    s.is(&g, "MATCH p = (x {title: 'Old'})<-[:contains*]-(d {title: 'Drive'}) RETURN [n IN nodes(p) | n.title] AS t", "t", json!([[["Old", "Archive", "Work", "Drive"]]]));
    s.is(
        &g,
        "MATCH p = (n {title: 'Plan'}) RETURN length(p) AS l, size(nodes(p)) AS s",
        "l, s",
        json!([[0, 1]]),
    );
    s.is(
        &g,
        "MATCH p = ()-[:about]->() RETURN [r IN relationships(p) | type(r)] AS t",
        "t",
        json!([[["okf:about"]]]),
    );

    // A condition on a kind in brackets, with other brackets after it.
    for (condition, titles) in [
        ("(n:Folder AND NOT EXISTS { (n)-->() })", json!([["Empty"]])),
        (
            "(n:Folder AND NOT EXISTS { MATCH (n)-[:contains]->(m) WHERE m:File OR m:Folder })",
            json!([["Empty"]]),
        ),
        (
            "(n:Concept OR EXISTS { (n)<-[:about]-() })",
            json!([["Harbor"]]),
        ),
        (
            "(n:File AND COUNT { (n)-[:links_to]->() } > 1)",
            json!([["Plan"]]),
        ),
        ("(n:File AND n {.title}.title = 'Old')", json!([["Old"]])),
        (
            "(n:!(File|Folder|Tag) AND {a: 1}.a = 1)",
            json!([["Harbor"]]),
        ),
        (
            "(n:(File|Concept)&!File OR [x IN [{a: 1}] | x.a] = [2])",
            json!([["Harbor"]]),
        ),
        (
            "(n:`Concept` AND size([(n)<--(f) | f {.title}]) = 1)",
            json!([["Harbor"]]),
        ),
        ("(n:File {title: 'Old'})<--(:Folder)", json!([["Old"]])),
        ("(n:!Folder&File {title: 'Old'})<--()", json!([["Old"]])),
        (
            "((n:File) AND EXISTS { (n)-[:about]->() })",
            json!([["Plan"]]),
        ),
    ] {
        s.has(
            &g,
            &format!("MATCH (n) WHERE {condition} RETURN n.title AS t"),
            "t",
            titles,
        );
    }
    // The shortest way.
    s.is(&g, "MATCH p = shortestPath((a {title: 'Diary'})-[*]-(b {title: 'Harbor'})) RETURN [n IN nodes(p) | n.title] AS t", "t", json!([[["Diary", "Plan", "Harbor"]]]));
    s.is(
        &g,
        "MATCH p = shortestPath((a {title: 'Old'})-[*]-(b {title: 'Diary'})) RETURN length(p) AS l",
        "l",
        json!([[4]]),
    );
    s.is(&g, "MATCH p = shortestPath((a {title: 'Plan'})-[:links_to*]->(b {title: 'Diary'})) RETURN [n IN nodes(p) | n.title] AS t", "t", json!([[["Plan", "Report", "Diary"]]]));
    s.is(&g, "MATCH p = shortestPath((b {title: 'Diary'})<-[:links_to*]-(a {title: 'Plan'})) RETURN [n IN nodes(p) | n.title] AS t", "t", json!([[["Diary", "Report", "Plan"]]]));
    s.is(&g, "MATCH p = shortestPath((a {title: 'Plan'})-[:links_to*..1]->(b {title: 'Diary'})) RETURN p", "p", json!([]));
    s.is(
        &g,
        "MATCH p = shortestPath((a {title: 'Łódź'})-[:links_to*]->(b {title: 'Diary'})) RETURN p",
        "p",
        json!([]),
    );
    s.is(&g, "MATCH p = shortestPath((a {title: 'Diary'})-[*]-(b {title: 'Report'})) WHERE none(n IN nodes(p) WHERE n:Tag) AND length(p) > 1 RETURN length(p) AS l", "l", json!([[2]]));
    s.is(&g, "MATCH p = shortestPath((a {title: 'Plan'})-[*]-(b {title: 'Report'})) WHERE none(r IN relationships(p) WHERE type(r) = 'links_to') RETURN [n IN nodes(p) | n.title] AS t", "t", json!([[["Plan", "work", "Report"]]]));
    // No way meets it, however far one may go: that is an answer.
    for length in ["*..1000000", "*..20", "*2..4000000000"] {
        s.is(&g, &format!("MATCH p = shortestPath((a {{title: 'Plan'}})-[:links_to{length}]->(b {{title: 'Diary'}})) WHERE length(p) > 50 RETURN p"), "p", json!([]));
        s.is(&g, &format!("MATCH p = allShortestPaths((a {{title: 'Drive'}})-[:contains{length}]-(b {{title: 'Old'}})) WHERE any(n IN nodes(p) WHERE n:Tag) RETURN p"), "p", json!([]));
    }
    s.is(&g, "MATCH p = shortestPath((a {title: 'Plan'})-[*..6]-(b {title: 'Report'})) WHERE size([n IN nodes(p) WHERE n:Folder]) > 1 RETURN length(p) AS l", "l", json!([[4]]));
    s.is(&g, "MATCH p = shortestPath((a {title: 'Plan'})-[*]-(b)) WHERE b.title IN ['Old', 'Diary'] RETURN b.title AS b, length(p) AS l ORDER BY b", "b, l", json!([["Diary", 1], ["Old", 4]]));
    s.is(&g, "MATCH p = allShortestPaths((a {title: 'Diary'})-[*]-(b {title: 'Łódź'})) RETURN count(p) AS c, min(length(p)) AS l", "c, l", json!([[2, 2]]));
    s.is(&g, "MATCH p = shortestPath((a {title: 'Plan'})-[r*]-(b {title: 'Harbor'})) RETURN size(r) AS s", "s", json!([[1]]));
    s.is(
        &g,
        "MATCH p = shortestPath((a:Tag)-[*]-(b:Tag)) RETURN count(p) AS c",
        "c",
        json!([[2]]),
    );

    // Patterns as conditions and as lists.
    s.is(
        &g,
        "MATCH (n:File) WHERE NOT (n)-[:links_to]-() RETURN n.title AS t",
        "t",
        titles(&["Old"]),
    );
    s.is(
        &g,
        "MATCH (n:File) WHERE (n)-[:links_to]->({title: 'Plan'}) RETURN n.title AS t",
        "t",
        titles(&["Diary"]),
    );
    s.has(
        &g,
        "MATCH (n:File) WHERE exists((n)-[:HAS_TAG]->()) RETURN n.title AS t",
        "t",
        titles(&["Plan", "Report"]),
    );
    s.has(&g, "MATCH (n:File) WHERE EXISTS { (n)-[:HAS_TAG]->(t) WHERE t.text = 'plan' } RETURN n.title AS t", "t", titles(&["Plan"]));
    s.has(&g, "MATCH (n:File) WHERE EXISTS { MATCH (n)-[:links_to]->(m) MATCH (m)-[:links_to]->(n2) WHERE n2.title = 'Plan' RETURN m } RETURN n.title AS t", "t", titles(&["Report"]));
    s.is(
        &g,
        "MATCH (n:Folder) WHERE size((n)-[:contains]->()) > 2 RETURN n.title AS t ORDER BY t",
        "t",
        titles(&["Drive", "Notes"]),
    );
    s.is(&g, "MATCH (n:Folder) RETURN n.title AS t, COUNT { (n)-[:contains]->(:File) } AS c ORDER BY c DESC, t", "t, c",
        json!([["Notes", 3], ["Archive", 1], ["Work", 1], ["Drive", 0], ["Empty", 0]]));
    s.is(&g, "MATCH (n {title: 'Notes'}) RETURN COLLECT { MATCH (n)-[:contains]->(f) RETURN f.title ORDER BY f.title LIMIT 2 } AS c", "c", json!([[["Diary", "Plan"]]]));
    s.is(&g, "MATCH (n {title: 'Notes'}) RETURN [(n)-[:contains]->(f) WHERE f.extension = 'md' | f.title] AS c", "c", json!([[["Plan", "Łódź", "Diary"]]]));
    s.is(
        &g,
        "MATCH (n {title: 'Diary'}) RETURN [p = (n)-[:links_to*..2]->() | length(p)] AS c",
        "c",
        json!([[[1, 2, 2]]]),
    );
    s.is(&g, "MATCH (d {title: 'Drive'}), (o {title: 'Old'}) RETURN exists((d)-[:contains*]->(o)) AS a, exists((o)-[:contains*]->(d)) AS b", "a, b", json!([[true, false]]));
    s.is(
        &g,
        "MATCH (n) WHERE n:Tag OR n:Concept RETURN count(n) AS c",
        "c",
        json!([[3]]),
    );
    s.is(
        &g,
        "MATCH (n:File)-[r]->() WHERE r:HAS_TAG RETURN count(r) AS c",
        "c",
        json!([[3]]),
    );
    // The names a query uses are the graph's in any case.
    s.is(
        &g,
        "match (N:FILE)-[:LINKS_TO]->(m:resource) return count(*) as c",
        "c",
        json!([[4]]),
    );
    s.is(
        &g,
        "MATCH (n) WHERE n.STATUS = 'done' RETURN n.Title AS t",
        "t",
        titles(&["Report"]),
    );
    s.is(
        &g,
        "MATCH (n) WHERE n.kind = 'folder' RETURN count(*) AS c",
        "c",
        json!([[5]]),
    );
    s.is(
        &g,
        "MATCH (n) WHERE 'Folder' IN labels(n) RETURN count(*) AS c",
        "c",
        json!([[5]]),
    );
    s.is(
        &g,
        "MATCH ()-[r]->() WHERE type(r) IN ['links_to', 'about'] RETURN count(*) AS c",
        "c",
        json!([[5]]),
    );
    s.is(
        &g,
        "MATCH (n {title: 'Plan'}) RETURN n['status'] AS a, n['nothing'] AS b, n.extra.author AS c",
        "a, b, c",
        json!([["draft", null, "Ana"]]),
    );
    s.done(99);
}

#[test]
fn clauses() {
    let g = drive();
    let mut s = Suite::default();
    let titles = |all: &[&str]| -> Json { all.iter().map(|t| json!([t])).collect() };

    // RETURN and what it calls its columns.
    s.is(&g, "RETURN 1 + 2, 'a' AS b", "1 + 2, b", json!([[3, "a"]]));
    s.is(
        &g,
        "MATCH (n {title: 'Plan'}) RETURN n.title, n.`okf:status`",
        "n.title, n.`okf:status`",
        json!([["Plan", "draft"]]),
    );
    s.is(
        &g,
        "MATCH (n {title: 'Plan'})-[:about]->(h) RETURN *",
        "n, h",
        json!([["plan", "harbor"]]),
    );
    s.is(
        &g,
        "MATCH (n:Concept) RETURN *, n.title AS t",
        "n, t",
        json!([["harbor", "Harbor"]]),
    );
    s.is(
        &g,
        "MATCH (n:File) RETURN DISTINCT n.extension AS e ORDER BY e",
        "e",
        titles(&["md", "pdf", "txt"]),
    );
    s.is(
        &g,
        "UNWIND [1, 1.0, null, null, 'a'] AS x RETURN DISTINCT x",
        "x",
        json!([[1], [null], ["a"]]),
    );
    s.is(
        &g,
        "MATCH (n:Concept) RETURN n.title AS t; ",
        "t",
        titles(&["Harbor"]),
    );

    // ORDER BY, SKIP and LIMIT.
    s.is(
        &g,
        "UNWIND [2, 3, 1] AS x RETURN x ORDER BY x DESC",
        "x",
        json!([[3], [2], [1]]),
    );
    s.is(
        &g,
        "UNWIND [2, 3, 1] AS x RETURN x ORDER BY -x",
        "x",
        json!([[3], [2], [1]]),
    );
    s.is(
        &g,
        "UNWIND [2, 3, 1, 4] AS x RETURN x ORDER BY x SKIP 1 LIMIT 2",
        "x",
        json!([[2], [3]]),
    );
    s.is(
        &g,
        "UNWIND [2, 3, 1] AS x RETURN x SKIP 2",
        "x",
        json!([[1]]),
    );
    s.is(&g, "UNWIND [2, 3, 1] AS x RETURN x LIMIT 0", "x", json!([]));
    s.is(
        &g,
        "UNWIND [2, 3, 1] AS x RETURN x LIMIT 1 + 1",
        "x",
        json!([[2], [3]]),
    );
    s.is(
        &g,
        "UNWIND [3, null, 'b', true, 1.5, [1], {a: 1}] AS x RETURN x ORDER BY x",
        "x",
        json!([[{"a": 1}], [[1]], ["b"], [true], [1.5], [3], [null]]),
    );
    s.is(
        &g,
        "UNWIND [1, null, 2] AS x RETURN x ORDER BY x DESC",
        "x",
        json!([[null], [2], [1]]),
    );
    s.is(
        &g,
        "MATCH (n:File) RETURN n.title AS t ORDER BY n.date DESC, t LIMIT 3",
        "t",
        titles(&["Diary", "Plan", "Łódź"]),
    );
    s.is(
        &g,
        "MATCH (n:File) RETURN n.extension AS e, n.title AS t ORDER BY e DESC, t",
        "e, t",
        json!([
            ["txt", "Old"],
            ["pdf", "Report"],
            ["md", "Diary"],
            ["md", "Plan"],
            ["md", "Łódź"]
        ]),
    );
    s.is(
        &g,
        "MATCH (n:Tag) RETURN DISTINCT n ORDER BY n.text",
        "n",
        json!([["t-plan"], ["t-work"]]),
    );
    s.is(
        &g,
        "MATCH (n:File) RETURN DISTINCT n.extension ORDER BY n.extension DESC LIMIT 1",
        "n.extension",
        titles(&["txt"]),
    );

    // Groups.
    s.is(
        &g,
        "MATCH (n:File) RETURN n.extension AS e, count(*) AS c ORDER BY c DESC, e",
        "e, c",
        json!([["md", 3], ["pdf", 1], ["txt", 1]]),
    );
    s.is(
        &g,
        "MATCH (n:File) RETURN count(n.status) AS a, count(*) AS b, count(DISTINCT n.status) AS c",
        "a, b, c",
        json!([[3, 5, 2]]),
    );
    s.is(&g, "MATCH (n:File {title: 'x'}) RETURN count(*) AS c, collect(n) AS l, sum(n.importance) AS s, max(n.date) AS m, avg(n.importance) AS a", "c, l, s, m, a", json!([[0, [], 0, null, null]]));
    s.is(
        &g,
        "MATCH (n:File {title: 'x'}) RETURN n.title AS t, count(*) AS c",
        "t, c",
        json!([]),
    );
    s.is(
        &g,
        "MATCH (n:File) WITH n ORDER BY n.title RETURN collect(n.title) AS l",
        "l",
        json!([[["Diary", "Old", "Plan", "Report", "Łódź"]]]),
    );
    s.is(&g, "UNWIND [1, 2, null, 3] AS x RETURN sum(x) AS s, avg(x) AS a, min(x) AS n, max(x) AS m, collect(x) AS l", "s, a, n, m, l", json!([[6, 2.0, 1, 3, [1, 2, 3]]]));
    s.is(
        &g,
        "UNWIND [1, 2.5] AS x RETURN sum(x) AS s",
        "s",
        json!([[3.5]]),
    );
    s.is(
        &g,
        "UNWIND [1, 'a', [1, 2], 0.2, null] AS x RETURN min(x) AS n, max(x) AS m",
        "n, m",
        json!([[[1, 2], 1]]),
    );
    s.is(&g, "UNWIND [1, 1, 2] AS x RETURN count(DISTINCT x) AS c, collect(DISTINCT x) AS l, sum(DISTINCT x) AS s", "c, l, s", json!([[2, [1, 2], 3]]));
    s.is(
        &g,
        "UNWIND [2, 4, 4, 4, 5, 5, 7, 9] AS x RETURN stDevP(x) AS p, round(stDev(x), 3) AS s",
        "p, s",
        json!([[2.0, 2.138]]),
    );
    s.is(&g, "UNWIND [10, 20, 30, 40] AS x RETURN percentileCont(x, 0.5) AS c, percentileDisc(x, 0.5) AS d", "c, d", json!([[25.0, 20]]));
    s.is(
        &g,
        "MATCH (n:File) RETURN n.extension AS e, count(*) * 10 + 1 AS c ORDER BY e LIMIT 1",
        "e, c",
        json!([["md", 31]]),
    );
    s.is(&g, "MATCH (n:File) RETURN n.extension, n.extension + ' ' + count(*) AS c ORDER BY n.extension LIMIT 1", "n.extension, c", json!([["md", "md 3"]]));
    s.is(
        &g,
        "MATCH (n:File)-[:HAS_TAG]->(t) RETURN n, n.title + size(collect(t)) AS c ORDER BY n.title",
        "n, c",
        json!([["plan", "Plan2"], ["report", "Report1"]]),
    );
    s.is(&g, "MATCH (n:File) RETURN n.extension AS e, count(*) AS c ORDER BY count(*) DESC, n.extension LIMIT 2", "e, c", json!([["md", 3], ["pdf", 1]]));
    s.is(
        &g,
        "MATCH (n:File) RETURN n.extension AS e, count(*) AS c ORDER BY max(n.title) LIMIT 1",
        "e, c",
        json!([["txt", 1]]),
    );
    s.is(
        &g,
        "UNWIND [[1, 2], [1, 2], [2]] AS x RETURN x, count(*) AS c ORDER BY c",
        "x, c",
        json!([[[2], 1], [[1, 2], 2]]),
    );

    // WITH.
    s.is(&g, "MATCH (f:Folder)-[:contains]->(x) WITH f, count(x) AS many WHERE many > 1 RETURN f.title AS t, many ORDER BY t", "t, many", json!([["Drive", 3], ["Notes", 3], ["Work", 2]]));
    s.is(&g, "MATCH (n:File) WITH n ORDER BY n.title LIMIT 2 MATCH (n)<-[:contains]-(f) RETURN f.title AS f, n.title AS n ORDER BY n", "f, n", json!([["Notes", "Diary"], ["Archive", "Old"]]));
    s.is(
        &g,
        "MATCH (n:File) WITH n.title AS t WHERE n.status = 'done' RETURN t",
        "t",
        titles(&["Report"]),
    );
    s.is(&g, "MATCH (n:File) WITH n.title AS t, n ORDER BY n.date SKIP 1 LIMIT 1 WHERE n.status = 'done' RETURN t", "t", titles(&["Report"]));
    s.is(
        &g,
        "WITH 1 AS a, 2 AS b WITH a AS b, b AS a RETURN a, b",
        "a, b",
        json!([[2, 1]]),
    );
    s.is(
        &g,
        "WITH 1 AS a WITH *, a + 1 AS b RETURN a, b",
        "a, b",
        json!([[1, 2]]),
    );
    s.is(
        &g,
        "UNWIND [1, 1, 2] AS x WITH DISTINCT x RETURN count(*) AS c",
        "c",
        json!([[2]]),
    );
    s.is(
        &g,
        "MATCH (n:File) WITH n LIMIT 3 RETURN count(*) AS c",
        "c",
        json!([[3]]),
    );
    s.is(
        &g,
        "MATCH (n:File) WITH collect(n) AS all UNWIND all AS n RETURN count(n.title) AS c",
        "c",
        json!([[5]]),
    );
    s.is(
        &g,
        "MATCH (n:File) WITH count(*) AS c MATCH (t:Tag) RETURN c, t.text AS t ORDER BY t",
        "c, t",
        json!([[5, "plan"], [5, "work"]]),
    );

    // UNWIND.
    s.is(
        &g,
        "UNWIND [1, 2] AS x UNWIND ['a', 'b'] AS y RETURN x, y",
        "x, y",
        json!([[1, "a"], [1, "b"], [2, "a"], [2, "b"]]),
    );
    s.is(&g, "UNWIND [] AS x RETURN x", "x", json!([]));
    s.is(&g, "UNWIND null AS x RETURN x", "x", json!([]));
    s.is(&g, "UNWIND 5 AS x RETURN x", "x", json!([[5]]));
    s.is(
        &g,
        "UNWIND range(1, 3) AS i RETURN sum(i) AS s",
        "s",
        json!([[6]]),
    );

    // OPTIONAL MATCH.
    s.is(&g, "MATCH (n:File) OPTIONAL MATCH (n)-[:HAS_TAG]->(t) RETURN n.title AS n, count(t) AS c ORDER BY c DESC, n", "n, c", json!([["Plan", 2], ["Report", 1], ["Diary", 0], ["Old", 0], ["Łódź", 0]]));
    s.is(&g, "MATCH (n {title: 'Old'}) OPTIONAL MATCH (n)-[r:links_to]->(m) RETURN n.title AS n, r, m, m.title AS t, type(r) AS k", "n, r, m, t, k", json!([["Old", null, null, null, null]]));
    s.is(&g, "MATCH (n:Folder) OPTIONAL MATCH (n)-[:contains]->(f:File) WHERE f.extension = 'pdf' RETURN n.title AS n, f.title AS f ORDER BY n", "n, f", json!([["Archive", null], ["Drive", null], ["Empty", null], ["Notes", null], ["Work", "Report"]]));
    s.is(
        &g,
        "OPTIONAL MATCH (n {title: 'nobody'}) RETURN n",
        "n",
        json!([[null]]),
    );
    s.is(
        &g,
        "OPTIONAL MATCH (n {title: 'nobody'}) MATCH (n)-->(m) RETURN m",
        "m",
        json!([]),
    );
    s.is(
        &g,
        "OPTIONAL MATCH (n {title: 'nobody'}) OPTIONAL MATCH (n)-->(m) RETURN n, m",
        "n, m",
        json!([[null, null]]),
    );
    s.is(
        &g,
        "MATCH (n {title: 'Old'}) OPTIONAL MATCH p = (n)-[:links_to*]->() RETURN p, length(p) AS l",
        "p, l",
        json!([[null, null]]),
    );
    s.is(&g, "MATCH (n:File) OPTIONAL MATCH (n)-[:links_to]->(m) WHERE m IS NULL RETURN count(m) AS c, count(*) AS d", "c, d", json!([[0, 5]]));

    // UNION.
    s.is(
        &g,
        "MATCH (n:Tag) RETURN n.text AS t UNION MATCH (n:Concept) RETURN n.title AS t",
        "t",
        titles(&["work", "plan", "Harbor"]),
    );
    s.is(
        &g,
        "RETURN 1 AS x UNION RETURN 1 AS x UNION RETURN 2 AS x",
        "x",
        json!([[1], [2]]),
    );
    s.is(
        &g,
        "RETURN 1 AS x UNION ALL RETURN 1 AS x",
        "x",
        json!([[1], [1]]),
    );
    s.is(
        &g,
        "RETURN 1 AS a, 2 AS b UNION ALL RETURN 3 AS b, 4 AS a",
        "a, b",
        json!([[1, 2], [4, 3]]),
    );

    // CALL.
    s.is(
        &g,
        "CALL db.labels()",
        "label",
        titles(&["Collection", "Resource", "Tag", "Concept"]),
    );
    s.is(
        &g,
        "CALL db.labels() YIELD label AS kind WHERE kind STARTS WITH 'C' RETURN kind ORDER BY kind",
        "kind",
        titles(&["Collection", "Concept"]),
    );
    s.is(
        &g,
        "CALL db.relationshipTypes() YIELD relationshipType RETURN count(*) AS c",
        "c",
        json!([[4]]),
    );
    s.is(&g, "CALL db.propertyKeys() YIELD propertyKey WITH propertyKey WHERE propertyKey CONTAINS 'status' RETURN propertyKey", "propertyKey", titles(&["okf:status"]));
    s.is(&g, "MATCH (f:Folder) CALL { WITH f MATCH (f)-[:contains]->(x) RETURN count(x) AS c } RETURN f.title AS f, c ORDER BY c DESC, f LIMIT 2", "f, c", json!([["Drive", 3], ["Notes", 3]]));
    s.is(&g, "MATCH (f:Folder {title: 'Notes'}) CALL (f) { MATCH (f)-[:contains]->(x) RETURN x.title AS x ORDER BY x LIMIT 2 } RETURN x", "x", titles(&["Diary", "Plan"]));
    s.is(
        &g,
        "CALL { RETURN 1 AS x UNION RETURN 2 AS x } RETURN sum(x) AS s",
        "s",
        json!([[3]]),
    );

    // Maps made from things.
    s.is(
        &g,
        "MATCH (n {title: 'Plan'}) RETURN n {.title, .status, tags: size(n.tags)} AS m",
        "m",
        json!([[{"title": "Plan", "status": "draft", "tags": 2}]]),
    );
    s.is(
        &g,
        "MATCH (n:Tag {text: 'work'}) RETURN n {.*} AS m",
        "m",
        json!([[{"id": "t-work", "kind": "Tag", "name": "work", "text": "work", "title": "work"}]]),
    );
    s.is(
        &g,
        "MATCH (n:Tag {text: 'work'}) RETURN properties(n).text AS t, keys(n) AS k",
        "t, k",
        json!([["work", ["id", "kind", "name", "text", "title"]]]),
    );
    // A map's own `kind` is no kind of the graph.
    s.is(&g, "MATCH (n {title: 'Plan'}) WITH n {.title, kind: 'Folder'} AS row WHERE row.kind = 'Folder' RETURN row.title AS t", "t", titles(&["Plan"]));
    s.is(
        &g,
        "UNWIND [{kind: 'File'}] AS row RETURN row.kind = 'File' AS a, row.kind IN ['File'] AS b",
        "a, b",
        json!([[true, true]]),
    );
    s.is(
        &g,
        "WITH {a: 1, b: 2} AS m, 5 AS c RETURN m {.a, c} AS v",
        "v",
        json!([[{"a": 1, "c": 5}]]),
    );

    // Comments and blanks.
    s.is(
        &g,
        "// all of them\nMATCH (n:Tag) /* the\n tags */ RETURN count(n) AS c // end",
        "c",
        json!([[2]]),
    );
    s.is(
        &g,
        "MATCH(n:Tag)WHERE(n.text='work')RETURN(n.text)AS t",
        "t",
        titles(&["work"]),
    );
    s.is(
        &g,
        "MATCH (`my node`:Tag {text: 'plan'}) RETURN `my node`.text AS `the text`",
        "the text",
        titles(&["plan"]),
    );
    s.done(75);
}

/// The questions people ask of a drive.
#[test]
fn real_questions() {
    let g = drive();
    let mut s = Suite::default();
    s.has(
        &g,
        "MATCH (n)-[:links_to]->(:File {title: 'Plan'}) RETURN n.title",
        "n.title",
        json!([["Diary"]]),
    );
    s.has(
        &g,
        "MATCH (:Folder {title: 'Drive'})-[:contains*]->(f:File) RETURN f.title",
        "f.title",
        json!([["Plan"], ["Łódź"], ["Diary"], ["Report"], ["Old"]]),
    );
    s.is(&g, "MATCH (f:Folder)-[:contains]->(n:File) RETURN f.title AS folder, count(n) AS files ORDER BY files DESC, folder LIMIT 10", "folder, files", json!([["Notes", 3], ["Archive", 1], ["Work", 1]]));
    s.is(&g, "MATCH p = shortestPath((a:File {title: 'Old'})-[*]-(b:Concept {title: 'Harbor'})) RETURN [n IN nodes(p) | n.title] AS way", "way", json!([[["Old", "Archive", "Work", "Report", "Plan", "Harbor"]]]));
    s.is(&g, "MATCH (a:Tag)<-[:HAS_TAG]-(n)-[:HAS_TAG]->(b:Tag) WHERE a.text < b.text RETURN a.text AS a, b.text AS b, count(n) AS together ORDER BY together DESC", "a, b, together", json!([["plan", "work", 1]]));
    s.is(
        &g,
        "MATCH (n:File) WHERE NOT (n)-[:links_to]-() RETURN n.title AS alone ORDER BY alone",
        "alone",
        json!([["Old"]]),
    );
    s.is(&g, "MATCH (n:File) WHERE n.date >= date() - duration('P30D') RETURN n.title AS t ORDER BY n.date DESC", "t", json!([["Plan"], ["Łódź"]]));
    // A node without tags has none: that is no reason to leave it out.
    s.is(
        &g,
        "MATCH (n:File) WHERE NOT 'work' IN n.tags RETURN n.title AS t ORDER BY t",
        "t",
        json!([["Diary"], ["Old"], ["Łódź"]]),
    );
    s.is(&g, "MATCH (n:Folder) WHERE none(t IN n.tags WHERE t = 'work') AND size(n.tags) = 0 AND isEmpty(n.tags) RETURN count(n) AS c", "c", json!([[5]]));
    s.is(&g, "MATCH (n:File) WHERE n.date IS NOT NULL RETURN date(n.date).year AS year, count(*) AS files ORDER BY year", "year, files", json!([[2019, 1], [2026, 3]]));
    s.is(
        &g,
        "MATCH (n) WHERE toLower(n.title) CONTAINS 'łód' RETURN n.title AS t",
        "t",
        json!([["Łódź"]]),
    );
    s.done(9);
}

#[test]
fn parameters_are_values() {
    let g = drive();
    let params: Params = [
        ("title", json!("Plan")),
        ("few", json!(2)),
        ("titles", json!(["Plan", "Old"])),
        ("where", json!({"kind": "md"})),
        ("1", json!(1)),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), Value::from_json(&value)))
    .collect();
    for (query, expected) in [
        ("MATCH (n {title: $title}) RETURN n", json!([["plan"]])),
        (
            "MATCH (n) WHERE n.title IN $titles RETURN n ORDER BY n.title",
            json!([["old"], ["plan"]]),
        ),
        (
            "MATCH (n:File {extension: $where.kind}) RETURN count(n) AS c",
            json!([[3]]),
        ),
        (
            "UNWIND range(1, 5) AS x RETURN x LIMIT $few",
            json!([[1], [2]]),
        ),
        ("RETURN $1 + 1", json!([[2]])),
    ] {
        let table = ask_with(&g, query, &params, &NoProcedures, &LIMITS)
            .unwrap_or_else(|p| panic!("{query}: {p:?}"));
        assert_eq!(json!(rows(&g, &table)), expected, "{query}");
    }
}

#[test]
fn a_cell_reads_as_words() {
    let g = drive();
    let words = |query: &str| {
        let table = ask(&g, query).unwrap_or_else(|p| panic!("{query}: {p:?}"));
        table.rows[0][0].to_text(&g)
    };
    assert_eq!(words("MATCH (n {title: 'Plan'}) RETURN n"), "Plan");
    assert_eq!(
        words("MATCH (:File)-[r:links_to]->() RETURN r LIMIT 1"),
        "links to"
    );
    assert_eq!(
        words("MATCH p = (:File {title: 'Report'})<-[:links_to]-()-[:about]->() RETURN p"),
        "Report ← Plan → Harbor"
    );
    assert_eq!(words("RETURN [1, 2.0, 'x', null]"), "1, 2.0, x, ");
    assert_eq!(words("RETURN {b: true, a: 1}"), "a: 1, b: true");
    assert_eq!(words("RETURN null"), "");
}

#[test]
fn more_rows_than_asked_for_are_said_to_be_there() {
    let g = drive();
    let mut limits = LIMITS;
    limits.answers = 3;
    for (query, count, truncated) in [
        ("MATCH (n:File) RETURN n", 3, true),
        ("MATCH (n:File) RETURN n ORDER BY n.title", 3, true),
        ("MATCH (n:File) RETURN n LIMIT 3", 3, false),
        ("MATCH (n:Tag) RETURN n", 2, false),
        (
            "MATCH (n:Tag) RETURN n UNION ALL MATCH (n:Tag) RETURN n",
            3,
            true,
        ),
        ("MATCH (n:File) RETURN count(n)", 1, false),
    ] {
        let table = ask_with(&g, query, &Params::new(), &NoProcedures, &limits)
            .unwrap_or_else(|p| panic!("{query}: {p:?}"));
        assert_eq!(
            (table.rows.len(), table.truncated),
            (count, truncated),
            "{query}"
        );
    }
}
