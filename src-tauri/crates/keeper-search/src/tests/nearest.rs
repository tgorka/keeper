//! What is found by its meaning alone (`meaning.rs`).

use keeper_graph_api::GraphSearchReason;

use super::*;

/// Every text says how near it is to every question: `kąt 0.64` is at the
/// cosine 0.64.
struct Told;

impl Embedder for Told {
    fn profile(&self) -> &str {
        "told"
    }

    fn dimensions(&self) -> usize {
        2
    }

    fn query(&self, _: &str) -> Option<Vec<f32>> {
        Some(vec![1.0, 0.0])
    }

    fn passage(&self, text: &str) -> Option<Vec<f32>> {
        let after = text.split("kąt ").nth(1)?;
        let cosine: f32 = after.split_whitespace().next()?.parse().ok()?;
        Some(vec![cosine, (1.0 - cosine * cosine).sqrt()])
    }
}

/// A drive with a file `n{at}.md` at each of these cosines.
fn at(cosines: impl Iterator<Item = f32>) -> World {
    let world = World::new();
    for (n, cosine) in (0..).zip(cosines) {
        world.file(100 + n, ROOT, &format!("n{n}.md"), said(cosine));
    }
    world
}

/// Thirty-five that are all nearer than 0.6, no two alike.
fn nearer() -> impl Iterator<Item = f32> {
    (0..35_u8).map(|n| 0.95 - 0.01 * f32::from(n))
}

fn said(cosine: f32) -> String {
    format!("To jest tekst, a jego kąt {cosine} mówi wszystko.")
}

fn names(from: usize, to: usize) -> Vec<String> {
    (from..to).map(|n| format!("n{n}.md")).collect()
}

fn asked_of(world: &World) -> Asked {
    world.built(Some(Arc::new(Told)))
}

fn score_of(hits: &[SearchRanked], entry: u32) -> u32 {
    let hit = hits
        .iter()
        .find(|hit| hit.entry.as_deref() == Some(id(entry).as_str()));
    hit.map_or(0, |hit| hit.score)
}

#[test]
fn the_nearest_are_there_even_when_none_is_near() {
    // From 0.69 down to 0.32, and then what says nothing at all.
    let weak = (0..38_u8).map(|n| 0.69 - 0.01 * f32::from(n));
    let world = at(weak.chain([0.25, 0.1]));
    let asked = asked_of(&world);
    let hits = asked.hits(GraphSearchMode::Meaning, "coś całkiem innego");
    assert_eq!(titles(&hits), names(0, 30));
    assert!(hits.iter().all(|hit| hit.score < 430), "{hits:?}");
    // In `best` those far behind the first of them are not: 0.495 is worth a
    // quarter of what 0.69 is.
    let hits = asked.hits(GraphSearchMode::Best, "coś całkiem innego");
    assert_eq!(titles(&hits), names(0, 20));
    // Copies of one text are as near as one another. They take one place, so
    // only the last of the thirty gives way to them.
    for n in 0..40 {
        world.file(200 + n, ROOT, &format!("k{n}.md"), said(0.6995));
    }
    until("the copies are there", || {
        let hits = asked.hits(GraphSearchMode::Meaning, "coś całkiem innego");
        let titles = titles(&hits);
        let copies = titles.iter().filter(|title| title.starts_with('k')).count();
        let others = titles.iter().filter(|title| title.starts_with('n')).count();
        (copies, others) == (40, 29)
    });
    // Who leaves some out afterwards is given all that are near at all.
    let mut question = SearchQuestion {
        text: "coś całkiem innego".to_owned(),
        mode: GraphSearchMode::Best,
        nodes: false,
        nearest: None,
        most: 100,
        until: None,
    };
    let all = asked
        .0
        .rank(SERVER, DB, &question)
        .expect("an index")
        .ranked;
    assert_eq!(all.len(), 40 + 38);
    let near = |hit: &SearchRanked| hit.near.expect("near");
    assert!(all.iter().all(|hit| near(hit).alone));
    assert!(all.is_sorted_by_key(|hit| std::cmp::Reverse(near(hit).millionths)));
    question.nearest = Some(1);
    let one = asked
        .0
        .rank(SERVER, DB, &question)
        .expect("an index")
        .ranked;
    assert_eq!(one.len(), 40, "one place, and all that have it");
}

#[test]
fn one_that_answers_leaves_the_rest_out_of_best() {
    let world = at([0.55; 10].into_iter());
    world.file(
        50,
        ROOT,
        "umowa.md",
        format!("Zwrot kaucji. {}", said(0.86)),
    );
    // One of its words, and a little like it: neither is enough where others
    // have both.
    world.file(51, ROOT, "list.md", format!("Zwrot. {}", said(0.45)));
    let asked = asked_of(&world);
    for text in ["zwrot kaucji", "oddanie zabezpieczenia"] {
        let hits = asked.hits(GraphSearchMode::Best, text);
        assert_eq!(titles(&hits), ["umowa.md"], "{text:?}");
        let hits = asked.hits(GraphSearchMode::Meaning, text);
        assert_eq!(hits.len(), 12, "{text:?}");
    }
    // Who leaves some out afterwards is told which are here for that alone.
    let question = SearchQuestion {
        text: "zwrot kaucji".to_owned(),
        mode: GraphSearchMode::Best,
        nodes: false,
        nearest: None,
        most: 100,
        until: None,
    };
    let all = asked
        .0
        .rank(SERVER, DB, &question)
        .expect("an index")
        .ranked;
    let alone = |title: &str| {
        let hit = all.iter().find(|hit| plain(&hit.title) == title);
        hit.and_then(|hit| hit.near).map(|near| near.alone)
    };
    assert_eq!(all.len(), 12);
    assert_eq!(alone("umowa.md"), Some(false));
    assert_eq!(alone("list.md"), Some(true), "it lacks a word");
    assert_eq!(alone("n0.md"), Some(true), "it has none");
}

/// Two that both say all they can are still told apart, and so are two
/// passages of one.
#[test]
fn the_nearer_of_two_that_answer_is_first() {
    let world = at([0.97, 0.99, 0.92].into_iter());
    let text = format!(
        "# Raz\n\nPierwsza część. {}\n\n# Dwa\n\nDruga część. {}\n",
        said(0.93),
        said(0.95)
    );
    world.file(50, ROOT, "a.md", text);
    let asked = asked_of(&world);
    let hits = asked.hits(GraphSearchMode::Meaning, "coś całkiem innego");
    assert_eq!(titles(&hits), ["n1.md", "n0.md", "a.md", "n2.md"]);
    assert!(plain(&hits[2].passage).contains("Druga"), "{hits:?}");
}

#[test]
fn a_weak_meaning_stands_below_the_words() {
    // Nothing else is nearer than these two, and both are listed.
    let world = at([0.72, 0.7].into_iter());
    world.file(
        50,
        ROOT,
        "list.md",
        format!("Pisze, że zwrot przyjdzie w maju. {}", said(0.2)),
    );
    let asked = asked_of(&world);
    let hits = asked.hits(GraphSearchMode::Best, "zwrot");
    assert_eq!(titles(&hits), ["list.md", "n0.md", "n1.md"]);
    assert_eq!(hits[0].reasons, [GraphSearchReason::Words]);
    assert_eq!(hits[1].reasons, [GraphSearchReason::Meaning]);
    // What says the same in other words stands above it.
    world.file(51, ROOT, "to samo.md", said(0.89));
    until("it is there", || {
        titles(&asked.hits(GraphSearchMode::Best, "zwrot"))
            .first()
            .is_some_and(|title| title == "to samo.md")
    });
}

/// Hits of several domains are merged by score, so it is the same whatever
/// else a domain holds; that only decides who is listed.
#[test]
fn a_score_is_the_same_among_few_and_among_many() {
    let mine = |world: &World| {
        world.file(50, ROOT, "a.md", said(0.5));
        world.file(51, ROOT, "b.md", format!("Zwrot. {}", said(0.6)));
        world.file(52, ROOT, "c.md", format!("Zwrot. {}", said(0.35)));
    };
    let (few, many) = (at([].into_iter()), at(nearer()));
    mine(&few);
    mine(&many);
    let (few, many) = (asked_of(&few), asked_of(&many));
    let (alone, among) = (
        few.hits(GraphSearchMode::Best, "zwrot"),
        many.hits(GraphSearchMode::Best, "zwrot"),
    );
    assert_eq!((alone.len(), among.len()), (3, 32));
    assert!(score_of(&alone, 50) > 0);
    assert_eq!(score_of(&among, 50), 0, "thirty are nearer");
    for entry in [51, 52] {
        assert_eq!(score_of(&alone, entry), score_of(&among, entry));
    }
    // Its meaning counts for one that has the words, listed for it or not.
    assert!(score_of(&among, 51) > score_of(&among, 52));
    let reasons = |entry: u32| {
        let hit = among
            .iter()
            .find(|hit| hit.entry.as_deref() == Some(id(entry).as_str()));
        hit.map(|hit| hit.reasons.clone())
    };
    let [words, meaning] = [GraphSearchReason::Words, GraphSearchReason::Meaning];
    assert_eq!(reasons(51), Some(vec![words, meaning]));
    assert_eq!(reasons(52), Some(vec![words]), "it hardly counts");
}

/// What is not asked for takes no place among the nearest.
#[test]
fn the_nearest_are_counted_among_what_is_asked_for() {
    let world = at(nearer());
    for n in 0..3 {
        world.node(50 + n, &format!("Węzeł {n}"), &said(0.6), json!({}));
    }
    let asked = asked_of(&world);
    let mut question = SearchQuestion {
        text: "zwrot".to_owned(),
        mode: GraphSearchMode::Meaning,
        nodes: false,
        nearest: Some(NEAREST),
        most: 100,
        until: None,
    };
    let rank = |question: &SearchQuestion| {
        let ranking = asked.0.rank(SERVER, DB, question).expect("an index");
        titles(&ranking.ranked)
    };
    let files = rank(&question);
    assert_eq!(files.len(), 30);
    assert!(
        files.iter().all(|title| title.ends_with(".md")),
        "{files:?}"
    );
    question.nodes = true;
    let mut found = rank(&question);
    found.sort();
    assert_eq!(found, ["Węzeł 0", "Węzeł 1", "Węzeł 2"]);
    question.nodes = false;
    question.text = "zwrot -tekst".to_owned();
    assert_eq!(rank(&question), Vec::<String>::new());
}

#[test]
fn what_is_asked_for_by_its_whole_name_is_the_first_of_best() {
    let world = World::new();
    // The one that is meant: its page says nothing of what it is about.
    world.node(1, "harbor 2026-12-23 11:16", "", serde_json::json!({}));
    // Others of that day are like the question in most of their words, and nearer to it.
    for (n, time) in [(0, "00:17"), (1, "00:23"), (2, "02:18")] {
        world.file(
            100 + n,
            ROOT,
            &format!("2026-12-23-walk-{}.md", time.replace(':', "")),
            format!("# harbor 2026-12-23 {time}\n\n{}", said(0.95)),
        );
    }
    // More of a name than the question, and a name that lacks a part of it.
    world.node(
        2,
        "harbor 2026-12-23 11:16 notes",
        "",
        serde_json::json!({}),
    );
    world.file(200, ROOT, "harbor 2026-12-23.md", said(0.95));
    let asked = asked_of(&world);
    let hits = asked.hits(GraphSearchMode::Best, "harbor 2026-12-23 11:16");
    assert_eq!(titles(&hits)[0], "harbor 2026-12-23 11:16", "{hits:?}");
    assert!(hits[0].score > 990 && hits[1].score <= 980, "{hits:?}");
    // A word that is still being typed names nothing yet.
    let hits = asked.hits(GraphSearchMode::Best, "harbor 2026-12-23 11:1");
    assert!(hits.iter().all(|hit| hit.score <= 980), "{hits:?}");
    // By its words alone it was the first already, and by meaning alone a name says nothing.
    let hits = asked.hits(GraphSearchMode::Words, "harbor 2026-12-23 11:16");
    assert_eq!(titles(&hits)[0], "harbor 2026-12-23 11:16");
}
