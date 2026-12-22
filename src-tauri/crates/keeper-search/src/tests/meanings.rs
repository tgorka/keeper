//! What a question means (E05-REQ-05).

use std::sync::atomic::{AtomicBool, AtomicUsize};

use keeper_graph_api::{GraphSearchMode, GraphSearchReason};

use super::*;
use crate::fold::folded;
use crate::Passage;

/// An encoder of a few ideas: words of one idea, in either language, point
/// the same way.
pub struct Ideas {
    profile: String,
    /// No passage with these words in it.
    never: &'static str,
    /// How long a question and a passage take, in milliseconds.
    question: AtomicU64,
    passage: AtomicU64,
    refuses: AtomicBool,
    pub passages: AtomicUsize,
    pub questions: AtomicUsize,
}

const IDEAS: [&[&str]; 4] = [
    &["kaucja", "kaucji", "deposit", "zwrot", "refund"],
    &["pies", "psa", "dog", "spacer", "walk"],
    &["statek", "ship", "morze", "sea"],
    &["chleb", "bread", "piekarnia", "bakery"],
];
const WIDTH: usize = 6;

impl Ideas {
    pub fn new(profile: &str) -> Arc<Self> {
        Self::but(profile, "nothing at all")
    }

    fn but(profile: &str, never: &'static str) -> Arc<Self> {
        Arc::new(Self {
            profile: profile.to_owned(),
            never,
            question: AtomicU64::new(0),
            passage: AtomicU64::new(0),
            refuses: AtomicBool::new(false),
            passages: AtomicUsize::new(0),
            questions: AtomicUsize::new(0),
        })
    }

    /// How long a passage takes from now on.
    pub fn slow(&self, time: Duration) {
        let time = u64::try_from(time.as_millis()).expect("short");
        self.passage.store(time, Ordering::SeqCst);
    }

    pub fn vector(text: &str) -> Vec<f32> {
        let mut vector = vec![0.0; WIDTH];
        // Every text is a little like every other.
        vector[WIDTH - 1] = 0.3;
        let text = folded(text);
        for word in text.split(' ') {
            for (idea, words) in IDEAS.iter().enumerate() {
                if words.contains(&word) {
                    vector[idea] += 1.0;
                }
            }
        }
        vector
    }

    fn wait(time: &AtomicU64) {
        std::thread::sleep(Duration::from_millis(time.load(Ordering::SeqCst)));
    }
}

impl Embedder for Ideas {
    fn profile(&self) -> &str {
        &self.profile
    }

    fn dimensions(&self) -> usize {
        WIDTH
    }

    fn query(&self, text: &str) -> Option<Vec<f32>> {
        self.questions.fetch_add(1, Ordering::SeqCst);
        Self::wait(&self.question);
        (!self.refuses.load(Ordering::SeqCst)).then(|| Self::vector(text))
    }

    fn passage(&self, text: &str) -> Option<Vec<f32>> {
        Self::wait(&self.passage);
        self.passages.fetch_add(1, Ordering::SeqCst);
        let refused = self.refuses.load(Ordering::SeqCst) || text.contains(self.never);
        (!refused).then(|| Self::vector(text))
    }
}

fn drive() -> World {
    let world = World::new();
    let lease = "# Najem\n\nPo zakończeniu umowy zwrot kaucji następuje w ciągu miesiąca.\n";
    world.file(10, ROOT, "umowa.md", lease);
    world.file(
        11,
        ROOT,
        "pies.md",
        "Rano spacer, a wieczorem drugi: pies to lubi bardzo.",
    );
    world.file(
        12,
        ROOT,
        "statek.md",
        "Statek wyszedł w morze przed świtem i nie wrócił.",
    );
    world.file(
        13,
        ROOT,
        "kod.rs",
        "fn deposit() { refund(deposit, refund) }",
    );
    world.node(
        50,
        "Piekarnia",
        "Najlepszy chleb w mieście, codziennie rano",
        json!({}),
    );
    world
}

#[test]
fn a_paraphrase_is_found_by_what_it_means() {
    let world = drive();
    let asked = world.built(Some(Ideas::new("ideas-1")));
    assert_eq!(asked.index().meaning, GraphSearchState::Ready);
    assert!(asked
        .words("deposit back")
        .iter()
        .all(|title| title != "umowa.md"));
    for mode in [GraphSearchMode::Meaning, GraphSearchMode::Best] {
        let hits = asked.hits(mode, "getting my refund");
        let hit = hits
            .iter()
            .find(|hit| hit.entry.as_deref() == Some(id(10).as_str()))
            .expect("the lease");
        assert_eq!(hit.reasons, [GraphSearchReason::Meaning], "{mode:?}");
        assert!(
            plain(&hit.passage).starts_with("Najem Po zakończeniu umowy zwrot"),
            "{}",
            plain(&hit.passage)
        );
        assert!(marked(&hit.passage).is_empty());
    }
    let hits = asked.hits(GraphSearchMode::Meaning, "a dog in the park");
    assert_eq!(
        titles(&hits),
        ["pies.md"],
        "and nothing that means another thing"
    );
    let hits = asked.hits(GraphSearchMode::Best, "a walk with the dog");
    assert_eq!(hits[0].reasons, [GraphSearchReason::Meaning]);
    assert_eq!(titles(&hits), ["pies.md"]);
    // A description means something too, source code does not.
    let hits = asked.hits(GraphSearchMode::Meaning, "a bakery");
    assert_eq!(hits[0].node.as_deref(), Some(id(50).as_str()));
    assert_eq!(
        plain(&hits[0].passage),
        "Najlepszy chleb w mieście, codziennie rano"
    );
    let hits = asked.hits(GraphSearchMode::Meaning, "refund");
    assert_eq!(titles(&hits), ["umowa.md"]);
}

#[test]
fn best_puts_together_what_says_and_what_means() {
    let world = drive();
    world.file(
        14,
        ROOT,
        "inne.md",
        "Słowo zwrot pada tu raz, a rzecz jest o czymś innym: statek.",
    );
    let asked = world.built(Some(Ideas::new("ideas-1")));
    let hits = asked.hits(GraphSearchMode::Best, "zwrot kaucji");
    assert_eq!(plain(&hits[0].title), "umowa.md");
    assert!(hits[0].reasons.contains(&GraphSearchReason::Words));
    assert!(hits[0].reasons.contains(&GraphSearchReason::Meaning));
    assert_eq!(marked(&hits[0].passage), ["zwrot", "kaucji"]);
    let by_words = asked.hits(GraphSearchMode::Words, "zwrot kaucji")[0].score;
    assert!(hits[0].score > by_words);
    // What is shut out stays out, and a phrase must be there.
    for mode in [GraphSearchMode::Meaning, GraphSearchMode::Best] {
        let mut found = titles(&asked.hits(mode, "refund -miesiaca"));
        found.retain(|title| title != "kod.rs");
        assert_eq!(found, ["inne.md"], "{mode:?}");
    }
    assert!(asked
        .hits(GraphSearchMode::Best, "\"refund of a deposit\"")
        .is_empty());
}

#[test]
fn without_a_model_the_words_answer() {
    let world = drive();
    let asked = world.built(None);
    for mode in [GraphSearchMode::Best, GraphSearchMode::Meaning] {
        let ranking = asked.rank(mode, "zwrot kaucji");
        assert_eq!(ranking.index.meaning, GraphSearchState::Absent);
        assert_eq!(titles(&ranking.ranked), ["umowa.md"]);
        assert_eq!(ranking.ranked[0].reasons, [GraphSearchReason::Words]);
    }
}

#[test]
fn a_slow_model_is_waited_for_so_long_and_no_longer() {
    let world = drive();
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    ideas.question.store(900, Ordering::SeqCst);
    for mode in [GraphSearchMode::Best, GraphSearchMode::Meaning] {
        let text = format!("zwrot kaucji {mode:?}");
        let began = Instant::now();
        let ranking = asked.rank(mode, &text);
        let took = began.elapsed();
        assert!(took < Duration::from_millis(600), "{took:?}");
        assert_eq!(titles(&ranking.ranked), ["umowa.md"]);
        assert_eq!(ranking.ranked[0].reasons, [GraphSearchReason::Words]);
        assert_eq!(ranking.index.meaning, GraphSearchState::Building);
        // The vector came after all, and the same question finds it.
        until("the question's vector", || {
            let ranking = asked.rank(mode, &text);
            ranking.index.meaning == GraphSearchState::Ready
                && ranking.ranked[0]
                    .reasons
                    .contains(&GraphSearchReason::Meaning)
        });
    }
    // Words are never kept waiting by it.
    let began = Instant::now();
    asked.rank(GraphSearchMode::Words, "something new");
    assert!(began.elapsed() < Duration::from_millis(300));
}

#[test]
fn a_model_that_refuses_leaves_the_words() {
    let world = drive();
    let ideas = Ideas::new("ideas-1");
    ideas.refuses.store(true, Ordering::SeqCst);
    let asked = world.follow(Some(ideas.clone()));
    asked.until_words("zwrot kaucji", &["umowa.md"]);
    let ranking = asked.rank(GraphSearchMode::Best, "zwrot kaucji");
    assert_eq!(ranking.ranked[0].reasons, [GraphSearchReason::Words]);
    assert_eq!(ranking.index.meaning, GraphSearchState::Building);
    let refused = ideas.passages.load(Ordering::SeqCst);
    assert!(refused <= 2, "once, and once with plain words: {refused}");
}

/// One passage no encoder takes does not stand before all the others.
#[test]
fn a_passage_the_model_cannot_take_is_passed_over() {
    let world = drive();
    // The most recently changed, so it is the first of them.
    world.file(
        99,
        ROOT,
        "zły.md",
        "Tego zdania model nie potrafi przeczytać wcale: pies.",
    );
    let ideas = Ideas::but("ideas-1", "nie potrafi");
    let asked = world.built(Some(ideas));
    assert_eq!(asked.index().meaning, GraphSearchState::Ready);
    let hits = asked.hits(GraphSearchMode::Meaning, "a dog");
    assert_eq!(titles(&hits), ["pies.md"]);
    assert_eq!(asked.words("potrafi"), ["zły.md"], "its words are there");
}

#[test]
fn a_short_description_means_something_too() {
    let world = World::new();
    world.node(50, "Piekarnia", "Świeży chleb", json!({}));
    world.node(51, "Port", "", json!({}));
    let asked = world.built(Some(Ideas::new("ideas-1")));
    let hits = asked.hits(GraphSearchMode::Meaning, "bread");
    assert_eq!(titles(&hits), ["Piekarnia"]);
    assert_eq!(plain(&hits[0].passage), "Świeży chleb");
}

#[test]
fn another_profile_replaces_the_vectors_and_keeps_the_words() {
    let world = drive();
    let first = Ideas::new("ideas-1");
    drop(world.built(Some(first.clone())));
    assert!(first.passages.load(Ordering::SeqCst) >= 4);
    // The same again embeds nothing.
    let same = Ideas::new("ideas-1");
    drop(world.built(Some(same.clone())));
    assert_eq!(same.passages.load(Ordering::SeqCst), 0);

    let second = Ideas::new("ideas-2");
    second.slow(Duration::from_millis(100));
    let asked = world.follow(Some(second.clone()));
    assert_eq!(asked.words("zwrot kaucji"), ["umowa.md"], "all along");
    assert_eq!(asked.index().meaning, GraphSearchState::Building);
    asked.until_built();
    assert_eq!(asked.words("zwrot kaucji"), ["umowa.md"]);
    assert_eq!(
        second.passages.load(Ordering::SeqCst),
        first.passages.load(Ordering::SeqCst)
    );
    let hits = asked.hits(GraphSearchMode::Meaning, "a dog");
    assert_eq!(titles(&hits), ["pies.md"]);
}

#[test]
fn vectors_that_came_with_a_text_are_used_as_they_are() {
    let world = World::new();
    let text = "Pierwsza część mówi o czymś innym niż druga. Druga część mówi zaś o morzu.";
    world.file(10, ROOT, "gotowe.md", text);
    let half = text.find("Druga").expect("a second half");
    // Ranges that overlap, as the context engine's do.
    let from = text[..half - 1].rfind(' ').expect("a word");
    let passage = |start, end, about: &str| Passage {
        start,
        end,
        vector: Some(Ideas::vector(about)),
    };
    world.bytes.answer(
        &id(10),
        Read::Text {
            text: text.to_owned(),
            passages: vec![passage(0, half, "dog"), passage(from, text.len(), "ship")],
        },
    );
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    assert_eq!(ideas.passages.load(Ordering::SeqCst), 0);
    let hits = asked.hits(GraphSearchMode::Meaning, "a ship");
    assert!(plain(&hits[0].passage).ends_with("Druga część mówi zaś o morzu."));
    let hits = asked.hits(GraphSearchMode::Meaning, "a dog");
    assert!(plain(&hits[0].passage).starts_with("Pierwsza część"));
    // The words of an overlap are there once.
    assert_eq!(asked.words("innym niz druga"), ["gotowe.md"]);
}

#[test]
fn a_range_with_no_vector_or_a_wrong_one_is_embedded_here() {
    let world = World::new();
    let text = "Statek wyszedł w morze przed świtem i nie wrócił do portu.";
    let answer = |n: u32, passages| {
        world.file(n, ROOT, &format!("{n}.md"), format!("{text} {n}"));
        let text = format!("{text} {n}");
        world.bytes.answer(&id(n), Read::Text { text, passages });
    };
    let passage = |start, end, vector| Passage { start, end, vector };
    let end = text.len() + 3;
    answer(10, vec![passage(0, end, None)]);
    answer(11, vec![passage(0, end, Some(vec![1.0; WIDTH + 1]))]);
    answer(12, vec![passage(0, end, Some(vec![0.0; WIDTH]))]);
    // Past the end, and inside a letter: these ranges are of another text.
    answer(13, vec![passage(0, 9_999, Some(vec![1.0; WIDTH]))]);
    answer(
        14,
        vec![passage(
            0,
            "Statek wyszed".len() + 1,
            Some(vec![1.0; WIDTH]),
        )],
    );
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    assert_eq!(ideas.passages.load(Ordering::SeqCst), 5);
    assert_eq!(asked.hits(GraphSearchMode::Meaning, "a ship").len(), 5);
}

#[test]
fn a_passage_that_moved_is_not_embedded_again() {
    let world = World::new();
    let part = |title: &str, about: &str| {
        format!(
            "## {title}\n\n{} {about}.\n\n",
            "Zdanie bez znaczenia tutaj. ".repeat(30)
        )
    };
    let (dog, ship, bread) = (part("A", "pies"), part("B", "statek"), part("C", "chleb"));
    world.file(10, ROOT, "jeden.md", format!("{dog}{ship}"));
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    assert_eq!(ideas.passages.load(Ordering::SeqCst), 2);

    // Reordered, with one more; renamed; the first moved to another file.
    world.file(10, ROOT, "jeden.md", format!("{ship}{bread}{dog}"));
    until("the new one", || {
        titles(&asked.hits(GraphSearchMode::Meaning, "bread")) == ["jeden.md"]
    });
    assert_eq!(ideas.passages.load(Ordering::SeqCst), 3);
    world.file(10, ROOT, "dwa.md", format!("{ship}{bread}"));
    world.file(11, ROOT, "trzy.md", &dog);
    until("each where it is now", || {
        titles(&asked.hits(GraphSearchMode::Meaning, "a dog")) == ["trzy.md"]
            && titles(&asked.hits(GraphSearchMode::Meaning, "a ship")) == ["dwa.md"]
    });
    assert_eq!(ideas.passages.load(Ordering::SeqCst), 3);
}

/// Domains share an encoder: a question is asked of it once for all three.
#[test]
fn one_question_of_several_domains_is_one_question_of_the_model() {
    let worlds = [drive(), drive(), drive()];
    let ideas = Ideas::new("ideas-1");
    let domains = worlds
        .iter()
        .enumerate()
        .map(|(n, world)| {
            let mut domain = world.domain(Some(ideas.clone()));
            domain.server = format!("https://{n}");
            domain
        })
        .collect();
    let indexes = Arc::new(Indexes::open(domains));
    Arc::clone(&indexes).follow();
    let rank = |n: usize| {
        let question = SearchQuestion {
            text: "a dog".to_owned(),
            mode: GraphSearchMode::Meaning,
            most: 10,
        };
        indexes
            .rank(&format!("https://{n}"), DB, &question)
            .expect("an index")
    };
    until("all are built", || {
        (0..3).all(|n| rank(n).index.meaning == GraphSearchState::Ready)
    });
    assert_eq!(ideas.questions.load(Ordering::SeqCst), 1);
    assert!((0..3).all(|n| titles(&rank(n).ranked) == ["pies.md"]));

    // All at once too, as the view asks.
    ideas.question.store(100, Ordering::SeqCst);
    std::thread::scope(|scope| {
        let asking = || {
            let question = SearchQuestion {
                text: "a ship".to_owned(),
                mode: GraphSearchMode::Best,
                most: 10,
            };
            let ranking = indexes.rank("https://1", DB, &question).expect("an index");
            assert_eq!(titles(&ranking.ranked), ["statek.md"]);
        };
        (0..6).for_each(|_| drop(scope.spawn(asking)));
    });
    assert_eq!(ideas.questions.load(Ordering::SeqCst), 2);
}
