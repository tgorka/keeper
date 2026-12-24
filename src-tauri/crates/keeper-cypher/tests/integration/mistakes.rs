//! A query that cannot run says which words are wrong, why, and what was
//! probably meant (E05-REQ-11); one that writes is refused by its word
//! (E05-REQ-09); one still being written is not called wrong.

use super::common;

use common::{ask, called_wrong, check, drive, Drawing};
use keeper_cypher::{Cause, Graph, Problem};
use serde_json::json;

/// The mistake in `marked`, whose words at fault stand between `«` and `»`.
fn mistake(graph: &Graph, marked: &str) -> (Problem, String) {
    let start = marked
        .find('«')
        .unwrap_or_else(|| panic!("{marked}: no mark"));
    let end = marked
        .find('»')
        .unwrap_or_else(|| panic!("{marked}: no mark"))
        - '«'.len_utf8();
    let query = marked.replace(['«', '»'], "");
    let problem = match ask(graph, &query) {
        Err(problem) => *problem,
        Ok(table) => panic!("{query}: answered {} rows", table.rows.len()),
    };
    assert_eq!(
        (problem.span.start, problem.span.end),
        (start, end),
        "{query}: {:?} is marked, not {:?}: {}",
        query.get(problem.span.start..problem.span.end),
        &query[start..end],
        problem.message
    );
    assert_eq!(problem.cause, Cause::Mistake, "{query}: {problem:?}");
    assert!(problem.message.ends_with(['.', '?']), "{problem:?}");
    (problem, query)
}

/// The story's own cases (E05-REQ-11's table).
#[test]
fn the_exact_word_and_its_correction() {
    let g = drive();
    let (problem, query) = mistake(&g, "MATCH (n:«Colection») RETURN n");
    assert_eq!(problem.replacement.as_deref(), Some("Collection"));
    assert_eq!(problem.utf16(&query), (9, 18));
    let (problem, _) = mistake(&g, "MATCH (n) WHERE n.«titel» = 'x' RETURN n");
    assert_eq!(problem.replacement.as_deref(), Some("title"));
    let (problem, _) = mistake(&g, "MATCH (n) RETURN «m»");
    assert_eq!(problem.replacement.as_deref(), Some("n"));
    let problem = ask(&g, "MATCH (n").expect_err("unfinished");
    assert_eq!(problem.cause, Cause::Unfinished);
    assert_eq!((problem.span.start, problem.span.end), (8, 8));
    // `Ż` is two bytes and one unit, `😀` four and two.
    let (problem, query) = mistake(&g, "MATCH (n {title: 'Ż😀'}) RETURN n.«titel»+1");
    assert_eq!(problem.utf16(&query), (34, 39));
}

#[test]
fn a_name_the_graph_does_not_use() {
    let g = drive();
    for (marked, replacement) in [
        ("MATCH (n:«Foldr») RETURN n", Some("Folder")),
        ("MATCH (n:Folder|«Concep») RETURN n", Some("Concept")),
        ("MATCH (n:«`Colection`») RETURN n", Some("Collection")),
        ("MATCH (n)-[:«link_to»]->() RETURN n", Some("links_to")),
        (
            "MATCH (n)-[:contains|«conatins»*]->() RETURN n",
            Some("contains"),
        ),
        ("MATCH (n:File) WHERE n:«Fil» RETURN n", Some("File")),
        ("MATCH (n {«titl»: 'a'}) RETURN n", Some("title")),
        (
            "MATCH (n)-[r]->() RETURN r.«order_kye» AS k",
            Some("order_key"),
        ),
        (
            "MATCH (n) WITH n AS x RETURN x.«staus» AS s",
            Some("status"),
        ),
        (
            "MATCH p = (n)-->() RETURN [x IN nodes(p) | x.«titel»]",
            Some("title"),
        ),
        (
            "MATCH (n) RETURN head(collect(n)).«titel» AS t",
            Some("title"),
        ),
        // Nothing is near.
        ("MATCH (n:«Elephant») RETURN n", None),
        ("MATCH (n) RETURN n.«elephant» AS e", None),
        // A key a person wrote stands inside `extra`.
        ("MATCH (n) RETURN n.«author» AS a", Some("extra.author")),
        // A relation is no kind, and a kind no relation.
        ("MATCH (n:«links_to») RETURN n", None),
        ("MATCH (n)-[:«Folder»]->() RETURN n", None),
        // Functions, procedures and variables.
        ("MATCH (n) RETURN «cuont»(n)", Some("count")),
        ("MATCH (n) RETURN «upper»(n.title)", Some("toUpper")),
        ("MATCH (n) RETURN «elephant»(n)", None),
        (
            "CALL «db.lables»() YIELD label RETURN label",
            Some("db.labels"),
        ),
        ("CALL «apoc.help»('x')", None),
        ("CALL db.labels() YIELD «lable» RETURN 1", Some("label")),
        ("MATCH (note) RETURN «noet».title", Some("note")),
        ("MATCH (n) WHERE n.title = «Plan» RETURN n", None),
        (
            "MATCH (`my node`) RETURN «`my nod`» AS x",
            Some("`my node`"),
        ),
        ("MATCH (n) RETURN «timestamp» AS t", Some("timestamp()")),
        (
            "MATCH (note:File) WHERE («nota»)-->() RETURN note",
            Some("note"),
        ),
        ("MATCH (n) RETURN n.title = «$name» AS t", None),
    ] {
        let (problem, query) = mistake(&g, marked);
        assert_eq!(
            problem.replacement.as_deref(),
            replacement,
            "{query}: {problem:?}"
        );
        // What is offered is right, but for what else the query needs.
        if let Some(better) = &problem.replacement {
            let mut fixed = query.clone();
            fixed.replace_range(problem.span.start..problem.span.end, better);
            check(&g, &fixed).unwrap_or_else(|p| panic!("{fixed}: {p:?}"));
        }
    }
    let (problem, _) = mistake(&g, "MATCH (n:«Note») RETURN n");
    assert_eq!(
        problem.message,
        "No kind is called `Note` here: there are Collection, Resource, Tag and Concept."
    );
}

#[test]
fn a_short_name_two_names_end_with_names_both() {
    let mut d = Drawing::new();
    d.node(
        "a",
        "Concept",
        "A",
        json!({"okf:owner": "x", "keeper:owner": "y"}),
    );
    let g = d.0.build();
    let (problem, _) = mistake(&g, "MATCH (n) RETURN n.«owner» AS o");
    assert_eq!(
        problem.message,
        "`owner` could be `keeper:owner` or `okf:owner`: write the one you mean in backticks."
    );
    let table = ask(&g, "MATCH (n) RETURN n.`okf:owner` AS o").expect("one name");
    assert_eq!(table.rows[0][0].to_text(&g), "x");
}

#[test]
fn a_clause_that_writes_is_refused_by_its_word() {
    let g = drive();
    for (marked, name) in [
        ("«CREATE» (n:Folder)", "CREATE"),
        ("MATCH (n) «create» (n)-[:contains]->(m)", "CREATE"),
        ("«MERGE» (n:Folder {title: 'x'})", "MERGE"),
        ("MATCH (n) «SET» n.title = 'x'", "SET"),
        (
            "MATCH (n) WHERE n.title = 'x' «SET» n.title = 'y' RETURN n",
            "SET",
        ),
        ("MATCH (n) «DELETE» n", "DELETE"),
        ("MATCH (n) «DETACH DELETE» n", "DETACH DELETE"),
        ("MATCH (n) «REMOVE» n.title", "REMOVE"),
        ("«DROP» INDEX x", "DROP"),
        ("«LOAD CSV» FROM 'x' AS row RETURN row", "LOAD CSV"),
        (
            "MATCH (n) WITH collect(n) AS ns «FOREACH» (n IN ns | SET n.x = 1)",
            "FOREACH",
        ),
    ] {
        let (problem, query) = mistake(&g, marked);
        assert_eq!(
            problem.message,
            format!("A query here only reads the graph: `{name}` would change something."),
            "{query}"
        );
    }
    // The words of other languages say what to write instead.
    for (marked, says) in [
        ("«SELECT» * FROM nodes", "MATCH (n) RETURN"),
        ("MATCH (n) WHERE n.title «LIKE» '%x%' RETURN n", "CONTAINS"),
        (
            "MATCH (n) RETURN n.title «GROUP» BY n.title",
            "groups by itself",
        ),
        ("«SHOW» INDEXES", "db.labels"),
        ("«PROFILE» MATCH (n) RETURN n", "plans"),
    ] {
        let (problem, _) = mistake(&g, marked);
        assert!(problem.message.contains(says), "{problem:?}");
    }
}

#[test]
fn a_text_that_is_no_query() {
    let g = drive();
    for (marked, replacement) in [
        ("MATCH (n) «RETRUN» n", Some("RETURN")),
        ("«MTACH» (n) RETURN n", Some("MATCH")),
        ("MATCH (n) «WHRE» n.title = 'a' RETURN n", Some("WHERE")),
        ("MATCH (n) RETURN n «ODER» BY n.title", Some("ORDER")),
        ("MATCH «n» RETURN n", Some("(n)")),
        ("MATCH (n) WHERE n.title «==» 'a' RETURN n", Some("=")),
        ("MATCH (n) WHERE n.title «!=» 'a' RETURN n", Some("<>")),
        (
            "MATCH (n) WHERE n.title = 'a' «&&» true RETURN n",
            Some("AND"),
        ),
        ("MATCH (n) WHERE «!»true RETURN n", Some("NOT")),
        (
            "MATCH (n) WHERE «n.title NOT CONTAINS» 'a' RETURN n",
            Some("NOT n.title CONTAINS"),
        ),
        ("MATCH (n) WHERE n.title = «“a”» RETURN n", Some("'a'")),
        ("MATCH (a)«->»(b) RETURN a", Some("-->")),
        ("MATCH (n) RETURN n.title «n».date", None),
        ("MATCH (n) RETURN «)»", None),
        ("MATCH (n«]» RETURN n", None),
        ("MATCH (n) RETURN n; «MATCH» (m) RETURN m", None),
        ("MATCH (n) «RETURN» RETURN n", None),
        ("RETURN 'a«\\q»'", Some("\\\\q")),
        ("RETURN «99999999999999999999» + 1", None),
        ("RETURN 1 «#» 2", None),
        (
            "UNWIND [1] AS x «WHERE» x > 1 RETURN x",
            Some("WITH * WHERE"),
        ),
        ("MATCH «shortestPath((a))» RETURN 1", None),
        (
            "RETURN 1 AS x UNION RETURN 2 AS x «UNION ALL» RETURN 3 AS x",
            None,
        ),
        ("MATCH (a)-[«*3..1»]->(b) RETURN a", None),
        ("MATCH («(»a)-->(b)){1,3} RETURN a", None),
    ] {
        let marked = match marked {
            // The whole of it is meant, `RETURN` being a word of its own.
            "MATCH (n) «RETURN» RETURN n" => "MATCH (n) RETURN «RETURN» n",
            other => other,
        };
        let (problem, query) = mistake(&g, marked);
        assert_eq!(
            problem.replacement.as_deref(),
            replacement,
            "{query}: {problem:?}"
        );
    }
}

#[test]
fn what_cannot_be_asked() {
    let g = drive();
    for (marked, says) in [
        // Aggregates.
        ("MATCH (n) WITH n WHERE «count(*)» > 1 RETURN n", "WHERE many > 1"),
        ("MATCH (n) WHERE «count(*)» > 1 RETURN n", "WITH"),
        ("MATCH (n) RETURN sum(«count(n)») AS s", "inside another"),
        ("MATCH (n) RETURN [x IN [1] | «count(x)»] AS s", "one list"),
        (
            "MATCH (n) RETURN n.kind AS k ORDER BY «count(*)»",
            "ORDER BY",
        ),
        (
            "MATCH (n) RETURN «n.title» + count(*) AS c, n.kind AS k LIMIT 1",
            "whole group",
        ),
        (
            "MATCH (n) RETURN DISTINCT n.kind AS k ORDER BY «n.title»",
            "DISTINCT",
        ),
        (
            "MATCH (n) WITH n.kind AS k, count(*) AS c WHERE «n.title» = 'x' RETURN k",
            "DISTINCT",
        ),
        // Names given twice or left out.
        ("MATCH (n) WITH «n.title» RETURN 1 AS x", "AS"),
        ("UNWIND [1] AS x UNWIND [2] AS «x» RETURN x", "already"),
        (
            "MATCH (n) RETURN n.title AS t, n.date AS «t» ORDER BY t",
            "called `t`",
        ),
        ("MATCH (n)-[«n»]->(m) RETURN m", "not a relation"),
        ("MATCH ()-[r]->() MATCH («r») RETURN r", "not a node"),
        ("MATCH (a)-[r]->()-[«r»]->(b) RETURN r", "one relation"),
        (
            "«MATCH (a)-[r* WHERE r.order_key = size(s)]->()-[s* WHERE s.order_key = size(r)]->()» RETURN 1 AS x",
            "wait for each other",
        ),
        // What a thing is not.
        ("MATCH (n) RETURN «type»(n) AS t", "labels"),
        ("MATCH p = (n)-->() RETURN «size»(p) AS s", "length"),
        ("MATCH p = (n)-->() RETURN nodes(p).«title» AS s", "a list"),
        ("MATCH p = (n)-->() RETURN p.«title» AS s", "no properties"),
        ("MATCH (n) WHERE «'a'» RETURN n", "yes or no"),
        (
            "MATCH (n) WHERE n.title IN «'a'» RETURN n",
            "looks in a list",
        ),
        ("MATCH (n) RETURN n LIMIT «-1»", "from 0"),
        ("MATCH (n) RETURN n LIMIT «n.x»", "from a row"),
        (
            "RETURN «substring('a')» AS s",
            "substring(text, start[, length])",
        ),
        ("RETURN 1 AS a UNION «RETURN 2 AS b» LIMIT 1", "`a`"),
        ("RETURN «*»", "nothing"),
        ("RETURN date(«'2026-13-01'») AS d", "not a date"),
        ("RETURN date() - duration(«'30 days'») AS d", "'P30D'"),
        // What only the values show.
        ("RETURN date(«{year: 2026, week: 3}») AS d", "`week`"),
        ("RETURN datetime(«{year: 2026, timezone: 'Europe/Warsaw'}») AS d", "distance from UTC"),
        ("RETURN «1 / 0» AS x", "divides by 0"),
        ("RETURN «9223372036854775807 + 1» AS x", "too large"),
        ("RETURN «true + 1» AS x", "added up"),
        (
            "MATCH (n {title: 'Plan'}) WHERE «n.title» RETURN n",
            "yes or no",
        ),
        (
            "UNWIND [1, 'a'] AS x RETURN «sum(x)» AS s",
            "adds up numbers",
        ),
        ("RETURN 'a' =~ «'('» AS s", "pattern"),
        ("RETURN toLower(«5») AS s", "takes a text"),
        ("RETURN range(1, 2, «0») AS s", "never arrives"),
        ("RETURN [1, 2][«'a'»] AS s", "whole number"),
    ] {
        let (problem, query) = mistake(&g, marked);
        assert!(
            problem.message.contains(says),
            "{query}: {}",
            problem.message
        );
    }
}

/// Every beginning of a right query is unfinished or right itself: nothing
/// is underlined while a person writes it (story 5.5's live checking).
#[test]
fn a_query_being_written_is_never_called_wrong() {
    let g = drive();
    let mut wrong = Vec::new();
    for query in [
        "MATCH (n:Folder) WHERE n.title STARTS WITH 'No' AND NOT (n)-[:links_to]->() RETURN n.title AS title, count(*) AS many ORDER BY many DESC SKIP 1 LIMIT 10",
        "MATCH p = shortestPath((a:File {title: \"Plan\"})-[*..5]-(b:Concept)) RETURN [x IN nodes(p) WHERE x:File | x.title] AS way, length(p)",
        "MATCH (f:Folder)-[r:contains*1..3 {order_key: 'a'}]->(n:File) WITH f, collect(DISTINCT n.title) AS names WHERE size(names) >= 2 UNWIND names AS name RETURN f.title, toUpper(name)",
        "CALL db.labels() YIELD label AS kind WHERE kind <> 'Tag' RETURN kind UNION ALL MATCH (t:Tag) RETURN t.text AS kind",
        "MATCH (n) WHERE n.date >= date() - duration({days: 30}) AND n.title =~ '(?i)p.*' RETURN CASE WHEN n.status IS NOT NULL THEN n.status ELSE 'none' END AS s, n {.title, .*, x: 1.5e3}",
        "MATCH (n:File) OPTIONAL MATCH (n)<-[:links_to|about]-(m) RETURN n.`okf:status`, reduce(s = 0, x IN [1, 2] | s + x), EXISTS { (n)-->(:Tag) }",
        "MATCH (a)<--(b), (b)--(c) RETURN DISTINCT a, all(x IN [1] WHERE x > 0) // done\n",
    ] {
        ask(&g, query).unwrap_or_else(|p| panic!("{query}: {p:?}"));
        wrong.extend(called_wrong(&g, query));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A mistake made earlier is found although the query is not finished.
#[test]
fn an_earlier_mistake_shows_while_the_rest_is_written() {
    let g = drive();
    for marked in [
        "MATCH (n:«Colection»)-[",
        "MATCH (n:«Colection») WHERE n.",
        "MATCH (n:«Colection») WHE",
        "MATCH (n) WHERE n.«titel» = 'abc",
        "MATCH (n) WHERE n.«titel» = 'a' RETURN ",
        "MATCH (n) WHERE n.«titel»",
        "MATCH (n) RETURN «m».title ORDER BY",
        "MATCH (n) RETURN count(n.«titel»",
        "MATCH (n) RETURN «cuont»(n",
        "MATCH (n)-[:«conatins»*1..",
        // Nothing that could follow makes these right.
        "RETURN «“»abc",
        "RETURN 1 AS a UNION «RETURN 2 AS b»",
        "RETURN 1 AS a UNION «RETURN 1 AS a, 2 AS b»",
        "«CALL db.labels(1)»",
    ] {
        mistake(&g, marked);
    }
    for unfinished in [
        "",
        "   ",
        "M",
        "MATCH",
        "MATCH p",
        "MATCH (n:Coll",
        "MATCH (n:Folder",
        "MATCH (n) WHERE n.tit",
        "MATCH (n) RETURN n.tit",
        "MATCH (n)-[:link",
        "MATCH (n) RETURN cou",
        "MATCH (n) RETURN count(",
        "MATCH (n) RETURN substring(n.title",
        "MATCH (note) RETURN no",
        "MATCH (n) WITH n.title",
        "MATCH (n) WITH n.title A",
        "MATCH (n)-[*2..1",
        "RETURN 'abc",
        "RETURN 1 /* why",
        "MATCH (`my no",
        "CALL db.lab",
        "CALL db.labels() YIELD la",
        "MATCH (n) RETURN CASE",
        "MATCH (n) RETURN n.kind + count(*)",
        "RETURN 1 AS a UNION RETURN 2",
        "RETURN 1 AS a, 2 AS b UNION RETURN 2 AS b",
        "RETURN 1 AS among UNION RETURN 2 AS am",
        "MATCH (n) RETURN n LIMIT toI",
        "MATCH (file)-[file",
        "MATCH (a)-[rel]->(b)-[rel",
        "MATCH ()-[r]->(root) RETURN labels(r",
    ] {
        let problem = check(&g, unfinished).expect_err(unfinished);
        assert_eq!(
            problem.cause,
            Cause::Unfinished,
            "{unfinished}: {problem:?}"
        );
    }
}

/// `check` finds what `run` finds, without a row.
#[test]
fn checking_is_the_same_look_as_running() {
    let g = drive();
    assert!(check(&g, "MATCH (n) RETURN n").is_ok());
    let query = "MATCH (n:Colection) RETURN n";
    assert_eq!(
        check(&g, query).expect_err("wrong"),
        ask(&g, query).map(|_| ()).expect_err("wrong")
    );
}
