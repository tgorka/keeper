//! What a caller adds to `CALL` (JS/AD-5): its nodes go on in the query, its
//! mistakes stand on the words at fault, and its time and texts are the
//! query's.

use super::common;

use std::cell::{Cell, RefCell};
use std::time::Duration;

use common::{ask_by, ask_with, called_wrong_with, drive, rows, Drawing, Limits, LIMITS};
use keeper_cypher::{
    Budget, Cause, Column, Graph, NodeId, Params, Problem, Procedure, Procedures, Refusal, Room,
    Share, Table, Unanswered, Value,
};
use serde_json::json;

const NEAR: &[Procedure] = &[Procedure {
    name: "find.near",
    takes: &["text", "most"],
    least: 1,
    yields: &[
        Column {
            name: "node",
            node: true,
        },
        Column {
            name: "score",
            node: false,
        },
        Column {
            name: "passage",
            node: false,
        },
    ],
    signature: "find.near(text[, most]) YIELD node, score, passage",
    summary: "What is near a text.",
}];

/// Answers the graph's first nodes, `most` of them, each less near than the
/// one before.
#[derive(Default)]
struct Near {
    /// The values of every call.
    calls: RefCell<Vec<Vec<String>>>,
    /// The time, of which each call takes `takes`.
    now: Cell<Duration>,
    takes: Duration,
    /// The memory each call takes while it looks, and what it keeps of it.
    looks: usize,
    keeps: usize,
    kept: RefCell<Vec<Share>>,
    /// How many bytes each passage has beside its words.
    wide: usize,
}

impl Near {
    fn wrong(values: &[Option<&Value>]) -> Result<(), Refusal> {
        let refusal = |value, message: &str, replacement: Option<&str>| {
            Err(Refusal {
                value,
                message: message.to_owned(),
                replacement: replacement.map(str::to_owned),
            })
        };
        match values.first() {
            Some(Some(Value::Text(text))) if &**text == "nowhere" => {
                return refusal(None, "Nothing is near here.", Some("db.labels"));
            }
            Some(Some(Value::Text(_)) | None) | None => {}
            Some(Some(_)) => return refusal(Some(0), "Near what?", None),
        }
        match values.get(1) {
            Some(Some(Value::Int(1..=9))) | Some(None) | None => Ok(()),
            _ => refusal(Some(1), "At most 9.", Some("9")),
        }
    }
}

impl Procedures for Near {
    fn list(&self) -> &[Procedure] {
        NEAR
    }

    fn check(&self, name: &str, values: &[Option<&Value>]) -> Result<(), Refusal> {
        assert_eq!(name, "find.near", "the language's own are not the caller's");
        Self::wrong(values)
    }

    fn call(
        &self,
        name: &str,
        values: &[Value],
        graph: &Graph,
        room: &Room<'_>,
    ) -> Result<Vec<Vec<Value>>, Unanswered> {
        assert_eq!(name, "find.near");
        let given = values.iter().map(|value| value.to_text(graph)).collect();
        self.calls.borrow_mut().push(given);
        self.now.set(self.now.get() + self.takes);
        let _looking = room.take(self.looks)?;
        self.kept.borrow_mut().push(room.take(self.keeps)?);
        Self::wrong(&values.iter().map(Some).collect::<Vec<_>>())?;
        let most = match values.get(1) {
            Some(Value::Int(most)) => u32::try_from(*most).expect("few"),
            _ => 3,
        };
        Ok((0..most)
            .map(|i| {
                vec![
                    Value::Node(NodeId(i)),
                    Value::Float(1.0 - f64::from(i) / 10.0),
                    Value::from("passage ".repeat(40) + &" ".repeat(self.wide)),
                ]
            })
            .collect())
    }
}

fn ask(near: &Near, graph: &Graph, query: &str) -> Result<Table, Box<Problem>> {
    ask_with(graph, query, &Params::new(), near, &LIMITS)
}

fn check(near: &Near, graph: &Graph, query: &str) -> Result<(), Box<Problem>> {
    keeper_cypher::check(query, graph, &Params::new(), near)
}

#[test]
fn what_a_procedure_yields_goes_on_in_the_query() {
    let (g, near) = (drive(), Near::default());
    let table = ask(
        &near,
        &g,
        "CALL find.near('fee') YIELD node AS n, score WHERE score < 1 MATCH (n)-[:contains]->(x) \
         RETURN n.title, score, count(x) AS c ORDER BY score",
    )
    .expect("an answer");
    assert_eq!(
        rows(&g, &table),
        [json!(["Work", 0.8, 2]), json!(["Notes", 0.9, 3])]
    );
    assert_eq!(*near.calls.borrow(), [["fee"]]);
    ask(&near, &g, "CALL db.labels() YIELD label RETURN label").expect("an answer");
    // Without `YIELD` every column is there.
    let table = ask(&near, &g, "CALL FIND.near('fee', 1)").expect("an answer");
    assert_eq!(table.columns, ["node", "score", "passage"]);
    assert_eq!(table.rows.len(), 1);
}

/// `marked` is refused with its marks around the words at fault, by a check
/// too when `before` says so.
fn refused(marked: &str, says: &str, instead: Option<&str>, before: bool) {
    let (g, near) = (drive(), Near::default());
    let query = marked.replace(['«', '»'], "");
    let start = marked.find('«').expect("a mark");
    let end = marked.find('»').expect("a mark") - '«'.len_utf8();
    let problem = ask(&near, &g, &query).expect_err(marked);
    assert_eq!((problem.span.start, problem.span.end), (start, end));
    assert_eq!(
        (problem.message.as_str(), problem.cause),
        (says, Cause::Mistake)
    );
    assert_eq!(problem.replacement.as_deref(), instead);
    let calls = near.calls.borrow().len();
    assert_eq!(calls, usize::from(!before), "{marked}");
    let checked = check(&near, &g, &query);
    assert_eq!(near.calls.borrow().len(), calls, "a check calls nothing");
    assert_eq!(checked, if before { Err(problem) } else { Ok(()) });
}

#[test]
fn a_mistake_stands_on_the_words_at_fault() {
    let (nowhere, most) = ("Nothing is near here.", "At most 9.");
    for (marked, says, instead) in [
        (
            "CALL «find.near»('nowhere') YIELD node RETURN node",
            nowhere,
            Some("db.labels"),
        ),
        (
            "CALL find.near('fee', «10») YIELD node RETURN node",
            most,
            Some("9"),
        ),
        (
            "CALL find.near(«5», 3) YIELD node RETURN node",
            "Near what?",
            None,
        ),
        // Before the query is finished, and before a mistake after it.
        (
            "CALL find.near('fee', «10») YIELD titel RETURN node",
            most,
            Some("9"),
        ),
    ] {
        refused(marked, says, instead, true);
    }
    // What only a row tells is known when it is there.
    refused(
        "UNWIND ['nowhere'] AS w CALL «find.near»(w) YIELD node RETURN node",
        nowhere,
        Some("db.labels"),
        false,
    );
    refused(
        "MATCH (n:Folder) CALL find.near(n.title, «size(n.title) + 9») YIELD node RETURN node",
        most,
        Some("9"),
        false,
    );
}

#[test]
fn a_call_being_written_is_never_called_wrong() {
    let (g, near) = (drive(), Near::default());
    let query =
        "CALL find.near('fee', 7) YIELD node, score AS s WHERE s > 0.5 RETURN node.title, s";
    ask(&near, &g, query).expect("right");
    let wrong = called_wrong_with(&g, query, &near);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // A value at the end may still become another; one that is closed not.
    for (begun, cause) in [
        ("CALL find.near(5", Cause::Unfinished),
        ("CALL find.near('fee', 10", Cause::Unfinished),
        ("CALL find.near('fee', ", Cause::Unfinished),
        ("CALL find.near(5, ", Cause::Mistake),
        ("CALL find.near('fee', 10) YIE", Cause::Mistake),
    ] {
        let problem = check(&near, &g, begun).expect_err(begun);
        assert_eq!(problem.cause, cause, "{begun}: {problem:?}");
    }
}

/// The clock is looked at as soon as a call is over, not only before the
/// next one.
#[test]
fn the_time_a_procedure_takes_is_the_query_s() {
    let g = drive();
    let near = Near {
        takes: Duration::from_secs(2),
        ..Near::default()
    };
    let clock = || near.now.get();
    let budget = Budget {
        steps: LIMITS.steps,
        rows: LIMITS.rows,
        bytes: LIMITS.bytes,
        answers: LIMITS.answers,
        printed: LIMITS.bytes,
        hops: 15,
        deadline: Duration::from_secs(5),
        clock: &clock,
        cancelled: None,
        now_ms: 0,
        seed: 1,
    };
    let query = "UNWIND range(1, 3) AS i CALL find.near('fee') YIELD node RETURN node";
    let problem = keeper_cypher::run(query, &g, &Params::new(), &near, &budget)
        .expect_err("six seconds of five");
    assert_eq!(problem.cause, Cause::Limit);
    assert_eq!(
        problem.message,
        "This takes too long: the query was stopped after 5 seconds. Say more about what you look for."
    );
    let words = &query[problem.span.start..problem.span.end];
    assert_eq!(words, "CALL find.near('fee') YIELD node");
    assert_eq!(near.calls.borrow().len(), 3);
}

/// A text a procedure answers is counted for as long as the query keeps it,
/// and no longer.
#[test]
fn a_procedure_s_texts_are_counted() {
    let (g, near) = (drive(), Near::default());
    let little = Limits {
        bytes: 4 << 20,
        ..LIMITS
    };
    let kept = |what: &str| {
        let query = format!(
            "UNWIND range(1, 3000) AS i CALL find.near('fee') YIELD score, passage \
             WITH i, {what} AS kept ORDER BY i RETURN count(kept) AS c"
        );
        ask_with(&g, &query, &Params::new(), &near, &little)
    };
    let table = kept("score").expect("9 000 rows take 2 MB");
    assert_eq!(rows(&g, &table), [json!([9_000])]);
    // Not kept, however many there were.
    let table = kept("size(passage)").expect("numbers");
    assert_eq!(rows(&g, &table), [json!([9_000])]);
    let problem = kept("passage").expect_err("3 MB of texts more");
    assert_eq!(problem.cause, Cause::Limit);
    assert!(
        problem.message.starts_with("This needs too much memory"),
        "{problem:?}"
    );
}

/// What a procedure uses while it looks is the query's until it answers, and
/// what it keeps for the next call as long as it keeps it.
#[test]
fn a_procedure_s_own_memory_is_the_query_s() {
    let g = drive();
    let ask = |looks: usize, keeps: usize, times: usize| {
        let near = Near {
            looks,
            keeps,
            ..Near::default()
        };
        let query =
            format!("UNWIND range(1, {times}) AS i CALL find.near('fee', 1) YIELD node RETURN i");
        let answer = ask_with(&g, &query, &Params::new(), &near, &LIMITS);
        let calls = near.calls.borrow().len();
        answer.map(|table| table.rows.len()).map_err(|problem| {
            let words = query[problem.span.start..problem.span.end].to_owned();
            (problem.message, problem.cause, words, calls)
        })
    };
    let megabytes = |n: usize| n << 20;
    let stopped = |calls| {
        Err((
            "This needs too much memory: the query was stopped at 160 MB. Ask for fewer rows, or for less in each.".to_owned(),
            Cause::Limit,
            "CALL find.near('fee', 1) YIELD node".to_owned(),
            calls,
        ))
    };
    assert_eq!(ask(megabytes(150), 0, 9), Ok(9), "given back each time");
    assert_eq!(ask(megabytes(161), 0, 9), stopped(1));
    assert_eq!(ask(0, megabytes(30), 5), Ok(5));
    assert_eq!(ask(0, megabytes(30), 9), stopped(6));
    assert_eq!(ask(megabytes(90), megabytes(30), 9), stopped(3));
}

/// The rows a call answers are held until all are handed on, and so are the
/// texts in them, whichever columns the query takes.
#[test]
fn the_rows_a_procedure_answers_are_counted_with_their_texts() {
    let g = drive();
    let near = Near {
        wide: 300 << 10,
        ..Near::default()
    };
    let little = Limits {
        bytes: 2 << 20,
        ..LIMITS
    };
    let ask = |most: usize| {
        let query = format!("CALL find.near('fee', {most}) YIELD node RETURN count(node) AS c");
        ask_with(&g, &query, &Params::new(), &near, &little)
    };
    assert_eq!(rows(&g, &ask(5).expect("1.5 MB")), [json!([5])]);
    assert_eq!(ask(9).expect_err("2.7 MB").cause, Cause::Limit);
}

/// Once the time is up, that is what is said, whatever a call says of itself.
#[test]
fn a_call_that_ends_too_late_is_out_of_time() {
    let g = drive();
    let near = Near {
        takes: Duration::from_secs(6),
        ..Near::default()
    };
    let query = "UNWIND ['nowhere'] AS w CALL find.near(w) YIELD node RETURN node";
    let clock = || near.now.get();
    let answer = ask_by(&clock, &g, query, &Params::new(), &near, &LIMITS);
    assert_eq!(answer.expect_err("too late").cause, Cause::Limit);
}

/// A procedure is not charged for a walk of the graph that it does not make:
/// one can be called for each of many rows in a large drive.
#[test]
fn a_procedure_can_be_called_for_every_row() {
    let mut d = Drawing::new();
    for i in 0..3_000 {
        d.node(
            &format!("n{i}"),
            "Resource",
            &format!("Thing {i}"),
            json!({}),
        );
    }
    let g = d.0.build();
    let near = Near::default();
    let query = "MATCH (n), (m {title: 'Thing 7'}) CALL find.near(m.title) YIELD node WHERE node = n RETURN count(*) AS c";
    let table = ask(&near, &g, query).expect("an answer");
    assert_eq!(rows(&g, &table), [json!([3])]);
    assert_eq!(near.calls.borrow().len(), 3_000);
}
