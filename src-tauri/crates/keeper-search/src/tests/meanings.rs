//! What a question means (E05-REQ-05).

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize};

use keeper_graph_api::{GraphSearchMode, GraphSearchReason, Until};

use super::*;
use crate::fold::folded;
use crate::question::Question;
use crate::rank::{shut_out, Wanted};
use crate::store::Trouble;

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
    /// It refuses passages alone.
    away: AtomicBool,
    pub passages: AtomicUsize,
    pub questions: AtomicUsize,
    /// Every passage it was given, as it was given.
    given: Mutex<Vec<String>>,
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
            away: AtomicBool::new(false),
            passages: AtomicUsize::new(0),
            questions: AtomicUsize::new(0),
            given: Mutex::default(),
        })
    }

    /// How long a passage takes from now on.
    pub fn slow(&self, time: Duration) {
        let time = u64::try_from(time.as_millis()).expect("short");
        self.passage.store(time, Ordering::SeqCst);
    }

    /// What it was given since this was last asked, in the order of the words.
    pub fn given(&self) -> Vec<String> {
        let mut given = std::mem::take(&mut *self.given.lock().expect("given"));
        given.sort();
        given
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
        let away = [&self.refuses, &self.away].map(|refuses| refuses.load(Ordering::SeqCst));
        let refused = away.contains(&true) || text.contains(self.never);
        if !refused {
            self.given.lock().expect("given").push(text.to_owned());
        }
        (!refused).then(|| Self::vector(text))
    }
}

fn drive() -> World {
    let world = World::new();
    drive_files(&world);
    world.node(
        50,
        "Piekarnia",
        "Najlepszy chleb w mieście, codziennie rano",
        json!({}),
    );
    world
}

/// The drive's files, and how many they are.
fn drive_files(world: &World) -> u32 {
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
    4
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
        assert!(!ranking.late, "it is not there, not late");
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
        assert!(ranking.late);
        // The vector came after all, and the same question finds it.
        until("the question's vector", || {
            let ranking = asked.rank(mode, &text);
            ranking.index.meaning == GraphSearchState::Ready
                && !ranking.late
                && ranking.ranked[0]
                    .reasons
                    .contains(&GraphSearchReason::Meaning)
        });
    }
    // Words are never kept waiting by it.
    let began = Instant::now();
    assert!(!asked.rank(GraphSearchMode::Words, "something new").late);
    assert!(began.elapsed() < Duration::from_millis(300));
}

/// Who asks may have less time than the model is given.
#[test]
fn nobody_is_kept_past_the_time_they_have() {
    let world = drive();
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    ideas.question.store(900, Ordering::SeqCst);
    let ask = |mode, until: Option<Instant>| {
        let until = until.map(Into::into);
        let question = SearchQuestion {
            text: "zwrot kaucji".to_owned(),
            mode,
            nodes: false,
            nearest: Some(NEAREST),
            most: 5,
            until,
        };
        asked.0.rank(SERVER, DB, &question)
    };
    for mode in [GraphSearchMode::Words, GraphSearchMode::Best] {
        assert_eq!(ask(mode, Some(Instant::now())), None);
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(ideas.questions.load(Ordering::SeqCst), 0, "nor the model");
    let began = Instant::now();
    let soon = Some(began + Duration::from_millis(40));
    assert_eq!(ask(GraphSearchMode::Meaning, soon), None);
    let took = began.elapsed();
    assert!(took < crate::encoder::PATIENCE, "{took:?}");
    let later = Some(Instant::now() + Duration::from_secs(60));
    assert!(ask(GraphSearchMode::Words, later).is_some_and(|ranking| !ranking.late));
    assert!(ask(GraphSearchMode::Best, None).is_some());
}

/// Nor is an index kept by who no longer asks: a question let go of ends
/// while the model works.
#[test]
fn a_question_let_go_of_ends() {
    let world = drive();
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    ideas.question.store(2_000, Ordering::SeqCst);
    let until = Until::from(Instant::now() + Duration::from_secs(60));
    let off = Arc::clone(&until.off);
    let question = SearchQuestion {
        text: "zwrot kaucji".to_owned(),
        mode: GraphSearchMode::Meaning,
        nodes: false,
        nearest: Some(NEAREST),
        most: 5,
        until: Some(until),
    };
    let took = std::thread::scope(|scope| {
        let ranked = scope.spawn(|| {
            let ranking = asked.0.rank(SERVER, DB, &question);
            (ranking, Instant::now())
        });
        std::thread::sleep(Duration::from_millis(60));
        let let_go = Instant::now();
        off.store(true, Ordering::SeqCst);
        let (ranking, ended) = ranked.join().expect("no panic");
        assert_eq!(ranking, None);
        ended.saturating_duration_since(let_go)
    });
    assert!(took < crate::encoder::PATIENCE / 2, "{took:?}");
}

/// And between any two lists it reads, those of what it shuts out too.
#[test]
fn a_question_let_go_of_reads_no_further_list() {
    let world = drive();
    let asked = world.built(None);
    let drive = &asked.0.drives[0];
    let question = Question::of("zwrot -pies -statek -morze -spacer -rano -wieczorem");
    let looks = Cell::new(0);
    let in_time = || {
        looks.set(looks.get() + 1);
        match looks.get() {
            1..=3 => Ok(()),
            _ => Err(Trouble::TimeUp),
        }
    };
    let wanted = Wanted {
        shut: HashSet::new(),
        nodes: false,
        silent: false,
        in_time: &in_time,
    };
    let shut = drive
        .readers
        .with(|db, _| shut_out(drive, db, &question, &wanted));
    assert!(matches!(shut, Err(Trouble::TimeUp)), "{shut:?}");
    assert_eq!(looks.get(), 4);
}

#[test]
fn a_model_that_refuses_leaves_the_words() {
    let world = drive();
    let ideas = Ideas::new("ideas-1");
    ideas.refuses.store(true, Ordering::SeqCst);
    let begun = Instant::now();
    let asked = world.follow(Some(ideas.clone()));
    asked.until_words("zwrot kaucji", &["umowa.md"]);
    let ranking = asked.rank(GraphSearchMode::Best, "zwrot kaucji");
    assert_eq!(ranking.ranked[0].reasons, [GraphSearchReason::Words]);
    assert_eq!(ranking.index.meaning, GraphSearchState::Building);
    assert!(ranking.late);
    // Once, and once with plain words. The same again after a quarter of a
    // second, then each time twice as late: a busy machine may get there.
    let refused = ideas.passages.load(Ordering::SeqCst);
    let quarters = begun.elapsed().as_millis() / 250;
    let most = 2 * (1 + (quarters + 1).ilog2() as usize);
    assert!(refused <= most, "{refused} of {most}");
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

/// A model another has for a moment: no passage is lost to it, and the index
/// does not say it is done before it is.
#[test]
fn a_busy_model_loses_no_meaning() {
    /// Another has it now and then: for one question, for two and for three
    /// on end. By count, not by time, so a slow machine sees the same.
    struct Shared(AtomicUsize);
    impl Embedder for Shared {
        fn profile(&self) -> &str {
            "shared"
        }
        fn dimensions(&self) -> usize {
            WIDTH
        }
        fn query(&self, text: &str) -> Option<Vec<f32>> {
            Some(Ideas::vector(text))
        }
        fn passage(&self, text: &str) -> Option<Vec<f32>> {
            let asked = self.0.fetch_add(1, Ordering::SeqCst);
            let away = matches!(asked % 24, 7 | 14..=15 | 20..=22);
            (!away).then(|| Ideas::vector(text))
        }
    }
    let world = World::new();
    for n in 0..60 {
        world.file(
            100 + n,
            ROOT,
            &format!("n{n}.md"),
            format!("Numer {n} mówi, że pies to lubi."),
        );
    }
    let model = Arc::new(Shared(AtomicUsize::new(0)));
    let asked = world.follow(Some(model.clone()));
    until("all are said to be there", || {
        let ranking = asked.rank(GraphSearchMode::Meaning, "a dog");
        ranking.index.meaning == GraphSearchState::Ready
    });
    assert!(
        model.0.load(Ordering::SeqCst) > 48,
        "it was away, and again"
    );
    assert_eq!(asked.hits(GraphSearchMode::Meaning, "a dog").len(), 60);
}

/// A model that ends in the middle of its work goes on when it is back.
#[test]
fn a_model_that_was_away_goes_on_where_it_was() {
    let world = World::new();
    for n in 0..40 {
        world.file(
            100 + n,
            ROOT,
            &format!("n{n}.md"),
            format!("Numer {n} mówi, że pies to lubi."),
        );
    }
    let ideas = Ideas::new("ideas-1");
    ideas.slow(Duration::from_millis(5));
    let asked = world.follow(Some(ideas.clone()));
    until("some are embedded", || {
        ideas.passages.load(Ordering::SeqCst) > 6
    });
    ideas.refuses.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1_500));
    let left = asked.0.drives[0].progress().unsaid;
    assert!((1..40).contains(&left), "{left}");
    assert_eq!(asked.index().meaning, GraphSearchState::Building);
    ideas.refuses.store(false, Ordering::SeqCst);
    // What waits to be embedded makes no question late.
    let ranking = asked.rank(GraphSearchMode::Meaning, "the dog");
    assert_eq!(ranking.index.meaning, GraphSearchState::Building);
    assert!(!ranking.late && !ranking.ranked.is_empty());
    asked.until_built();
    assert_eq!(asked.hits(GraphSearchMode::Meaning, "a dog").len(), 40);
}

/// One the model cannot take is remembered, and given to the next model.
#[test]
fn a_passage_given_up_is_given_to_another_model() {
    let world = World::new();
    let text = "Tego zdania model nie potrafi przeczytać wcale: pies.";
    world.file(10, ROOT, "zły.md", text);
    world.file(11, ROOT, "dobry.md", "To zdanie czyta każdy model: pies.");
    drop(world.built(Some(Ideas::but("ideas-1", "nie potrafi"))));
    let again = Ideas::but("ideas-1", "nie potrafi");
    let asked = world.built(Some(again.clone()));
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(again.passages.load(Ordering::SeqCst), 0, "remembered");
    assert_eq!(asked.hits(GraphSearchMode::Meaning, "a dog").len(), 1);
    drop(asked);
    let asked = world.built(Some(Ideas::new("ideas-2")));
    assert_eq!(asked.hits(GraphSearchMode::Meaning, "a dog").len(), 2);
}

/// A model that never answers holds nobody up, not even the domain it is
/// asked for.
#[test]
fn nothing_waits_for_a_model_that_hangs() {
    let (one, two) = (World::new(), World::new());
    one.file(
        10,
        ROOT,
        "umowa.md",
        "Tajna kaucja wynosi trzy czynsze w tym roku.",
    );
    two.file(10, ROOT, "inny.md", "Cztery słowa o czymś zupełnie innym.");
    let ideas = Ideas::new("ideas-1");
    ideas.slow(Duration::from_secs(3_600));
    let domains = [&one, &two].into_iter().enumerate().map(|(n, world)| {
        let mut domain = world.domain(Some(ideas.clone()));
        domain.server = n.to_string();
        domain
    });
    let indexes = Arc::new(Indexes::open(domains.collect()));
    Arc::clone(&indexes).follow();
    let found = |server: &str, text: &str| {
        let question = SearchQuestion {
            text: text.to_owned(),
            mode: GraphSearchMode::Words,
            nodes: false,
            nearest: Some(NEAREST),
            most: 10,
            until: None,
        };
        let ranking = indexes.rank(server, DB, &question).expect("an index");
        titles(&ranking.ranked)
    };
    until("both are read", || {
        found("0", "kaucja") == ["umowa.md"] && found("1", "slowa") == ["inny.md"]
    });
    std::thread::sleep(Duration::from_millis(300));
    one.delete("files_entries", 10);
    two.file(11, ROOT, "nowy.md", "Zupełnie nowa latarnia.");
    until("what went is gone, what came is there", || {
        found("0", "kaucja").is_empty() && found("1", "latarnia") == ["nowy.md"]
    });
    let began = Instant::now();
    indexes.stop();
    assert!(
        began.elapsed() < Duration::from_millis(250),
        "{:?}",
        began.elapsed()
    );
}

/// A replica that is set back loses its rows and gets them again. What its
/// texts mean is not embedded twice for it.
#[test]
fn a_drive_that_comes_back_is_not_embedded_again() {
    let world = drive();
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    let made = ideas.passages.load(Ordering::SeqCst);
    let rows = [10, 11, 12, 13, ROOT];
    for n in rows {
        world.delete("files_entries", n);
    }
    asked.until_words("spacer", &[]);
    let forget = || {
        // As the writer does after ten minutes.
        let drive = &asked.0.drives[0];
        let mut db = crate::store::open(&drive.file).expect("the file");
        crate::write::forget(drive, &mut db).expect("a look at the vectors")
    };
    assert!(!forget(), "the drive is away");
    world.folder(ROOT, ROOT, "notes");
    let back = drive_files(&world);
    asked.until_words("spacer", &["pies.md"]);
    until("all of it", || asked.index().indexed == back);
    asked.until_built();
    assert_eq!(ideas.passages.load(Ordering::SeqCst), made);
    world.delete("files_entries", 11);
    asked.until_words("spacer", &[]);
    assert!(forget(), "one file that went is one that went");
}

/// JS/AD-3 as amended: `umowę` is about `umowa`, and `best` knows.
#[test]
fn best_finds_the_other_forms_of_a_word() {
    let world = World::new();
    for (n, form) in (0_u32..).zip([
        "umowa",
        "umowy",
        "umowę",
        "umowach",
        "Umowa-zlecenie",
        "umar",
    ]) {
        world.file(
            100 + n,
            ROOT,
            &format!("{n}.md"),
            format!("To jest {form} tutaj."),
        );
    }
    world.file(200, ROOT, "a.md", "Konto w banku założone dawno temu.");
    world.file(201, ROOT, "b.md", "Na koncie i z kontem bywa różnie.");
    world.file(
        202,
        ROOT,
        "Kontrakt kontrolny.md",
        "Kontrakt, kontrola i kontakt.",
    );
    let asked = world.built(None);
    let hits = asked.hits(GraphSearchMode::Best, "umowę");
    let mut found = titles(&hits);
    assert_eq!(found[0], "2.md", "the word itself first");
    assert!(hits[0].score > hits[1].score * 3 / 2, "{:?}", hits[1].score);
    found.sort();
    assert_eq!(found, ["0.md", "1.md", "2.md", "3.md", "4.md"]);
    let form = hits
        .iter()
        .find(|hit| plain(&hit.title) == "3.md")
        .expect("a form");
    assert_eq!(marked(&form.passage), ["umowach"], "as it stands there");
    assert_eq!(asked.words("umowę"), ["2.md"], "the words are exact");

    let hits = asked.hits(GraphSearchMode::Best, "konto");
    assert_eq!(titles(&hits)[0], "a.md");
    assert!(hits.iter().skip(1).all(|hit| hit.score < hits[0].score));
    // With every word there in some form, all of them are there.
    world.file(203, ROOT, "najem.md", "Umowa najmu mieszkania.");
    until("it is there", || asked.index().indexed == 10);
    let hits = asked.hits(GraphSearchMode::Best, "umowę mieszkanie");
    assert_eq!(titles(&hits), ["najem.md"]);
    assert_eq!(marked(&hits[0].passage), ["Umowa", "mieszkania"]);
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

/// Before E02-REQ-19 a passage was found again in another file and under
/// another name, since neither was among its words. Now both are, so only one
/// that moved within its file is.
#[test]
fn a_passage_that_moved_within_its_file_is_not_embedded_again() {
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

    // Reordered, with one more.
    world.file(10, ROOT, "jeden.md", format!("{ship}{bread}{dog}"));
    until("the new one", || {
        titles(&asked.hits(GraphSearchMode::Meaning, "bread")) == ["jeden.md"]
    });
    assert_eq!(ideas.passages.load(Ordering::SeqCst), 3);
    // Renamed, and the last of them moved to another file.
    world.file(10, ROOT, "dwa.md", format!("{ship}{bread}"));
    world.file(11, ROOT, "trzy.md", &dog);
    until("each where it is now", || {
        titles(&asked.hits(GraphSearchMode::Meaning, "a dog")) == ["trzy.md"]
            && titles(&asked.hits(GraphSearchMode::Meaning, "a ship")) == ["dwa.md"]
            && asked.index().meaning == GraphSearchState::Ready
    });
    let given = ideas.given();
    let under = |name: &str| given.iter().filter(|g| g.starts_with(name)).count();
    assert_eq!((under("jeden\n"), under("trzy\n")), (3, 1));
    // Its text may be read a pass after its name: then the third is embedded
    // under the new name too, and goes.
    assert!((2..=3).contains(&under("dwa\n")), "{given:?}");
}

/// Words that mean nothing to [`Ideas`].
const PLAIN: &str = "To zdanie stoi tutaj zupełnie bez powodu.";

/// E02-REQ-19: where the file is, its tags, its title and its L0 stand before
/// the heading and the text, for the encoder alone.
#[test]
fn a_passage_is_embedded_under_the_lead_of_its_file() {
    let world = World::new();
    world.folder(2, ROOT, "wiki");
    world.folder(3, 2, "study");
    let text = "# Godziny otwarcia\n\nOd szóstej do południa, codziennie.\n";
    world.file(10, 3, "p-01.md", text);
    world.file(11, 3, "umowa najmu.md", PLAIN);
    world.file(12, ROOT, "luzem.md", PLAIN);
    world.node(50, "Piekarnia", "Najlepszy chleb w mieście.", json!({}));
    world.tag(60, "product/benchmarks", 50);
    world.tag(62, "courses", 50);
    world.bind(10, 50);
    // Of another domain, though the replica has it: it names the same file.
    let stranger = json!({
        "graph": "obcy", "id": id(51), "kind": "Resource", "title": "Cudzy tytuł",
        "description": "Cudzy opis", "description_source_id": null, "properties": "{}",
        "lifecycle": "active", "merged_into_id": null, "revision": "1",
        "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
        "author_actor": "server", "author_client": "server",
    });
    let bound = json!({
        "entry_id": id(11), "graph": "obcy", "node_id": id(51), "node_kind": "Resource",
    });
    world.write(vec![row("kg_nodes", stranger), row("kg_file_refs", bound)]);
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    let mut wanted = vec![
        "wiki › study\ncourses, product/benchmarks\nPiekarnia\nNajlepszy chleb w mieście.\n\n\
         Godziny otwarcia\n\n# Godziny otwarcia\n\nOd szóstej do południa, codziennie."
            .to_owned(),
        format!("wiki › study\numowa najmu\n\n{PLAIN}"),
        format!("luzem\n\n{PLAIN}"),
        // The node itself, by its description.
        "Piekarnia\n\nNajlepszy chleb w mieście.".to_owned(),
    ];
    wanted.sort();
    assert_eq!(ideas.given(), wanted);
    // What is shown and matched is the text.
    let hits = asked.hits(GraphSearchMode::Meaning, "a bakery");
    assert_eq!(titles(&hits), ["Piekarnia"]);
    let hits = asked.hits(GraphSearchMode::Words, "szóstej");
    assert!(plain(&hits[0].passage).contains("Od szóstej do południa"));
    assert!(!plain(&hits[0].passage).contains("Najlepszy"));
    assert_eq!(asked.words("\"mieście Godziny\""), [""; 0]);
}

/// E02-REQ-19: a file is found by what its folder, its title or its L0 means,
/// when nothing in its text says so.
#[test]
fn a_file_is_found_by_the_meaning_of_what_stands_before_it() {
    let world = World::new();
    world.folder(2, ROOT, "morze");
    world.file(10, 2, "a.md", PLAIN);
    world.file(11, ROOT, "b.md", PLAIN);
    world.node(51, "Pies", "", json!({}));
    world.bind(11, 51);
    world.file(12, ROOT, "c.md", PLAIN);
    world.node(52, "Kwit", "Zwrot pieniędzy", json!({}));
    world.bind(12, 52);
    world.file(13, ROOT, "d.md", PLAIN);
    let asked = world.built(Some(Ideas::new("ideas-1")));
    for (question, title) in [("a ship", "a.md"), ("a dog", "Pies"), ("my refund", "Kwit")] {
        let hits = asked.hits(GraphSearchMode::Meaning, question);
        assert_eq!(titles(&hits), [title], "{question}");
        assert_eq!(hits[0].reasons, [GraphSearchReason::Meaning]);
    }
    let hits = asked.hits(GraphSearchMode::Meaning, "a ship");
    assert_eq!(plain(&hits[0].passage), PLAIN, "the text itself is shown");
}

/// The promise of [`Embedder::passage`], whatever stands before a passage.
#[test]
fn the_encoder_is_never_given_more_than_was_promised() {
    let world = World::new();
    let long = "żółć".repeat(400);
    world.folder(2, ROOT, &long);
    let heading = "ł".repeat(140);
    let body = "ạạạạ ".repeat(700);
    let text = format!("# {heading}\n\n## {heading}\n\n### {heading}\n\n{body}");
    world.file(10, 2, "a.md", text);
    world.node(50, &long, &long, json!({}));
    world.tag(60, &long, 50);
    world.bind(10, 50);
    let ideas = Ideas::new("ideas-1");
    let _asked = world.built(Some(ideas.clone()));
    let given = ideas.given();
    let longest = given.iter().map(|g| g.chars().count()).max();
    assert!(
        (4_500..=5_100).contains(&longest.expect("one")),
        "{longest:?}"
    );
    assert!(given.iter().all(|g| g.len() < 20 * 1024));
}

/// E02-REQ-19: an L1 is not read, so with every one of them gone nothing is
/// embedded and every question has the answer it had.
#[test]
fn an_overview_is_never_read_and_never_missed() {
    let world = drive();
    let overview = |n: u32| {
        json!({"okf:generator": "okf.describe",
               "okf:summary": {"$ref": {"entity_type": "content", "id": id(n), "revision": "1"}}})
    };
    world.node(51, "Umowa", "Umowa najmu", overview(80));
    world.bind(10, 51);
    world.write(vec![row(
        "kg_contents",
        json!({"id": id(80), "graph": DB, "owner_node_id": id(51), "revision": "1",
               "body": json!({"text": "Tylko streszczenie mówi: hipopotam."}).to_string(),
               "created_event_id": "e", "updated_event_id": "e",
               "author_actor": "server", "author_client": "server"}),
    )]);
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    let given = ideas.given();
    assert!(given.len() >= 5, "{given:?}");
    assert!(given.iter().all(|g| !g.contains("hipopotam")), "{given:?}");
    let all = |asked: &Asked| {
        let mut found = Vec::new();
        for text in [
            "zwrot kaucji",
            "a refund",
            "the dog",
            "bread",
            "umowa",
            "hipopotam",
        ] {
            for mode in [
                GraphSearchMode::Words,
                GraphSearchMode::Meaning,
                GraphSearchMode::Best,
            ] {
                found.push(asked.hits(mode, text));
            }
        }
        found
    };
    assert_eq!(asked.words("hipopotam"), [""; 0]);
    let before = all(&asked);
    world.delete("kg_contents", 80);
    world.node(
        51,
        "Umowa",
        "Umowa najmu",
        json!({"okf:generator": "okf.describe"}),
    );
    // A later change that is seen: the one before it was as well.
    world.file(90, ROOT, "znak.csv", "latarnia");
    asked.until_words("latarnia", &["znak.csv"]);
    asked.until_built();
    assert_eq!(all(&asked), before);
    assert_eq!(ideas.given(), [""; 0], "nothing is embedded for it");
}

/// E02-REQ-19: what changes a file's lead has its passages embedded again, and
/// nobody else's.
#[test]
fn only_what_stands_under_a_changed_lead_is_embedded_again() {
    let world = World::new();
    world.folder(2, ROOT, "Praca");
    world.file(10, 2, "a.md", PLAIN);
    world.file(11, ROOT, "b.md", PLAIN);
    world.node(50, "Kartka", "Kartka z domu", json!({}));
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    let read = world.bytes.asked().len();
    assert_eq!(ideas.given().len(), 3);
    let given = |what: &str, wanted: &[&str]| {
        until(what, || {
            ideas.given.lock().expect("given").len() >= wanted.len()
        });
        asked.until_built();
        // Past another pass, which finds nothing more to do.
        std::thread::sleep(Duration::from_millis(1_300));
        let wanted: Vec<String> = wanted.iter().map(|&lead| lead.to_owned()).collect();
        assert_eq!(ideas.given(), wanted, "{what}");
    };
    let under = |lead: &str| format!("{lead}\n\n{PLAIN}");

    world.folder(2, ROOT, "Morze");
    given("a folder's name", &[&under("Morze\na")]);
    world.file(10, 2, "c.md", PLAIN);
    given("a file's name", &[&under("Morze\nc")]);
    world.bind(10, 50);
    given("a node", &[&under("Morze\nKartka\nKartka z domu")]);
    world.node(50, "List", "Kartka z domu", json!({}));
    given(
        "its title",
        &[
            "List\n\nKartka z domu",
            &under("Morze\nList\nKartka z domu"),
        ],
    );
    world.tag(60, "dom", 50);
    given("a tag", &[&under("Morze\ndom\nList\nKartka z domu")]);
    world.node(50, "List", "Kartka z pracy", json!({}));
    given(
        "its description",
        &[
            "List\n\nKartka z pracy",
            &under("Morze\ndom\nList\nKartka z pracy"),
        ],
    );
    // A property is searched by its words, and is no part of a lead.
    world.node(50, "List", "Kartka z pracy", json!({"status": "nowy"}));
    asked.until_words("nowy", &["List"]);
    given("a property", &[]);
    // As it was a moment ago: that vector is still held.
    world.delete("kg_file_refs", 10);
    until("it is a file of nothing", || asked.words("c") == ["c.md"]);
    given("no node any more", &[]);
    world.file(12, ROOT, "d.csv", "jeden;dwa");
    asked.until_words("dwa", &["d.csv"]);
    given("another file", &[]);
    assert_eq!(world.bytes.asked().len(), read + 1, "no text is read again");
    let hits = asked.hits(GraphSearchMode::Meaning, "a ship");
    assert_eq!(titles(&hits), ["c.md"]);
}

/// E02-REQ-19: until a passage is embedded under its new lead the vector it
/// had answers; and past a restart its words alone.
#[test]
fn the_old_vector_answers_until_the_new_one_is_there() {
    let world = World::new();
    world.folder(2, ROOT, "Praca");
    world.file(
        10,
        2,
        "a.md",
        "Rano spacer, a wieczorem drugi: pies to lubi.",
    );
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas.clone()));
    let dog = |asked: &Asked| titles(&asked.hits(GraphSearchMode::Meaning, "a dog"));
    let ship = |asked: &Asked| titles(&asked.hits(GraphSearchMode::Meaning, "the sea of a ship"));
    let unsaid = |asked: &Asked| asked.0.drives[0].progress().unsaid;
    let held = |asked: &Asked| {
        let memory = asked.0.drives[0].memory();
        memory.vectors.as_ref().expect("vectors").len()
    };
    assert_eq!((dog(&asked).len(), ship(&asked).len()), (1, 0));

    ideas.away.store(true, Ordering::SeqCst);
    world.folder(2, ROOT, "Morze morze morze");
    until("it is to be embedded", || unsaid(&asked) == 1);
    assert_eq!(asked.index().meaning, GraphSearchState::Building);
    assert_eq!((dog(&asked).len(), ship(&asked).len()), (1, 0), "as before");
    ideas.away.store(false, Ordering::SeqCst);
    until("the new one", || ship(&asked) == ["a.md"]);
    assert_eq!(
        (held(&asked), unsaid(&asked)),
        (1, 0),
        "one took the other's place"
    );

    ideas.away.store(true, Ordering::SeqCst);
    world.folder(2, ROOT, "Chleb");
    until("it is to be embedded", || unsaid(&asked) == 1);
    drop(asked);
    let asked = world.follow(Some(ideas.clone()));
    assert_eq!((held(&asked), unsaid(&asked)), (0, 1));
    let ranking = asked.rank(GraphSearchMode::Best, "spacer");
    assert_eq!(titles(&ranking.ranked), ["a.md"]);
    assert_eq!(ranking.ranked[0].reasons, [GraphSearchReason::Words]);
    ideas.away.store(false, Ordering::SeqCst);
    asked.until_built();
    assert_eq!((held(&asked), dog(&asked).len()), (1, 1));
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
            nodes: false,
            nearest: Some(NEAREST),
            most: 10,
            until: None,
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
                nodes: false,
                nearest: Some(NEAREST),
                most: 10,
                until: None,
            };
            let ranking = indexes.rank("https://1", DB, &question).expect("an index");
            assert_eq!(titles(&ranking.ranked), ["statek.md"]);
        };
        (0..6).for_each(|_| drop(scope.spawn(asking)));
    });
    assert_eq!(ideas.questions.load(Ordering::SeqCst), 2);
}
