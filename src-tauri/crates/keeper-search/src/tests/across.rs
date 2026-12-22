//! Questions whose answer is known, in Polish and in English, over documents
//! nobody wrote for real (`across.json`), with the installed model
//! (E05-REQ-05). Run by hand:
//!
//! ```sh
//! KEEPER_CONTEXT_DIR=~/.local/share/keeper-native [KEEPER_CONTEXT_COPY=…/snapshot.sqlite] \
//!   cargo nextest run --release -p keeper-search --run-ignored only --no-capture across
//! ```
//!
//! `KEEPER_CONTEXT_DIR` is only read: `model/` and the ONNX runtime are there.
//! With `KEEPER_CONTEXT_COPY`, a **copy** of the context engine's snapshot, the
//! invented documents stand among a real drive's, whose vectors it holds. It
//! prints numbers alone, never a word of the drive.

use std::path::Path;

use keeper_graph_api::GraphSearchReason;
use keeper_kce::e5;
use rusqlite::OpenFlags;
use serde::Deserialize;

use super::*;
use crate::Passage;

#[derive(Deserialize)]
struct Known {
    documents: Vec<Document>,
    /// What the rule was chosen by, and what it was held against once chosen.
    questions: Vec<Ask>,
    held_back: Vec<Ask>,
}

#[derive(Deserialize)]
struct Document {
    id: String,
    name: String,
    text: String,
}

#[derive(Deserialize)]
struct Ask {
    /// The question's language and its answer's: `pl-pl`, `en-en` or `across`;
    /// and `words` for those that have the answer's own words.
    group: String,
    ask: String,
    right: String,
}

struct Installed(Mutex<e5::Encoder>);

impl Installed {
    fn load() -> Arc<Self> {
        let dir = std::env::var("KEEPER_CONTEXT_DIR").expect("this test reads KEEPER_CONTEXT_DIR");
        let dir = Path::new(&dir);
        let encoder = e5::Encoder::load(&dir.join("model"), &dir.join("libonnxruntime.so"));
        Arc::new(Self(Mutex::new(encoder.expect("the installed model"))))
    }
}

impl Embedder for Installed {
    fn profile(&self) -> &str {
        e5::PROFILE
    }
    fn dimensions(&self) -> usize {
        e5::DIM
    }
    fn query(&self, text: &str) -> Option<Vec<f32>> {
        self.0.lock().expect("the model").query(text).ok()
    }
    fn passage(&self, text: &str) -> Option<Vec<f32>> {
        self.0.lock().expect("the model").passage(text).ok()
    }
}

/// Adds the files, texts, passages and nodes of the context engine's snapshot
/// at `file` to `world`.
fn real(world: &World, file: &Path) -> u32 {
    let db = rusqlite::Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("the copy");
    let mut nodes: HashMap<String, u32> = HashMap::new();
    let mut titles = db.prepare("SELECT id, title FROM nodes").expect("nodes");
    let rows = titles
        .query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))
        .expect("nodes");
    for (n, row) in (500_000..).zip(rows) {
        let (node, title) = row.expect("a node");
        world.node(n, &title, "", json!({}));
        nodes.insert(node, n);
    }
    let mut cut = db
        .prepare(
            "SELECT byte_start, byte_end, payload FROM bindings JOIN vectors USING (vector_digest) \
             WHERE entry_id = ?1 AND byte_start IS NOT NULL ORDER BY ordinal",
        )
        .expect("passages");
    let mut files = db
        .prepare("SELECT entry_id, node_id, title, text FROM files")
        .expect("files");
    let mut rows = files.query([]).expect("files");
    let (mut count, mut entries, mut bound) = (0, Vec::new(), Vec::new());
    while let Some(row) = rows.next().expect("a file") {
        let (entry, node): (String, Option<String>) =
            (row.get(0).expect("its id"), row.get(1).expect("its node"));
        let (title, text): (String, String) =
            (row.get(2).expect("its name"), row.get(3).expect("its text"));
        let passages = cut
            .query_map([entry], |row| {
                let payload: Vec<u8> = row.get(2)?;
                let (floats, _) = payload.as_chunks::<4>();
                Ok(Passage {
                    start: row.get(0)?,
                    end: row.get(1)?,
                    vector: Some(floats.iter().map(|v| f32::from_le_bytes(*v)).collect()),
                })
            })
            .expect("passages")
            .collect::<Result<_, _>>()
            .expect("passages");
        let n = 100_000 + count;
        let name = title.replace('/', " ");
        entries.push(world.entry(n, ROOT, &name, "file", Some(text.as_bytes())));
        world.bytes.answer(&id(n), Read::Text { text, passages });
        if let Some(node) = node.and_then(|node| nodes.get(&node)) {
            bound.push((n, *node));
        }
        count += 1;
    }
    world.write(entries);
    for (entry, node) in bound {
        world.bind(entry, node);
    }
    count
}

/// What became of one question.
struct Found {
    /// The place of the right one, from 1.
    place: Option<usize>,
    /// The wrong ones there by what they mean alone, and those of them among
    /// the first five.
    guesses: usize,
    in_five: usize,
}

fn found(asked: &Asked, mode: GraphSearchMode, ask: &str, right: &str) -> Found {
    let mut ranking = asked.rank(mode, ask);
    while ranking.late {
        ranking = asked.rank(mode, ask);
    }
    let hits = ranking.ranked;
    let is_right = |hit: &SearchRanked| hit.entry.as_deref() == Some(right);
    let guess = |hit: &&SearchRanked| hit.reasons == [GraphSearchReason::Meaning] && !is_right(hit);
    Found {
        place: hits.iter().position(is_right).map(|at| at + 1),
        guesses: hits.iter().filter(guess).count(),
        in_five: hits.iter().take(5).filter(guess).count(),
    }
}

/// How many of `all` have the right one among the first `most`.
fn within(all: &[Found], most: usize) -> usize {
    let places = all.iter().filter_map(|found| found.place);
    places.filter(|place| *place <= most).count()
}

fn median(numbers: impl Iterator<Item = usize>) -> usize {
    let mut numbers: Vec<usize> = numbers.collect();
    numbers.sort_unstable();
    numbers.get(numbers.len() / 2).copied().unwrap_or_default()
}

#[test]
#[ignore = "needs the installed model"]
fn a_question_finds_its_answer_across_languages() {
    let known: Known = serde_json::from_str(include_str!("across.json")).expect("the questions");
    let world = World::new();
    let mut entries: HashMap<&str, String> = HashMap::new();
    for (n, document) in (100..).zip(&known.documents) {
        world.file(n, ROOT, &document.name, &document.text);
        entries.insert(&document.id, id(n));
    }
    let copy = std::env::var_os("KEEPER_CONTEXT_COPY");
    let files = copy.map_or(0, |copy| real(&world, Path::new(&copy)));
    let asked = world.follow(Some(Installed::load()));
    let began = Instant::now();
    loop {
        let index = asked.index();
        let ready = [index.words, index.meaning] == [GraphSearchState::Ready; 2];
        // A few files of a real drive have no words in them.
        if ready && index.total == index.indexed && index.total > files.max(39) {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(900), "{index:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("{files} real files and {} invented", known.documents.len());
    println!("where the right one is, and the wrong ones found by meaning alone:");
    let ask = |questions: &[Ask], mode: GraphSearchMode, group: &str| -> Vec<Found> {
        let of_group = questions.iter().filter(|ask| ask.group == group);
        of_group
            .map(|ask| found(&asked, mode, &ask.ask, &entries[ask.right.as_str()]))
            .collect()
    };
    for (what, questions) in [
        ("chosen by", &known.questions),
        ("held back", &known.held_back),
    ] {
        for mode in [
            GraphSearchMode::Words,
            GraphSearchMode::Meaning,
            GraphSearchMode::Best,
        ] {
            for group in ["pl-pl", "en-en", "across", "words"] {
                let all = ask(questions, mode, group);
                if all.is_empty() {
                    continue;
                }
                println!(
                    "{what} {mode:<7?} {group:6} {:2}: first {:2}, in 5 {:2}, in 30 {:2}, at all \
                     {:2} | wrong {:3} (most {:3}), in the first 5 {}",
                    all.len(),
                    within(&all, 1),
                    within(&all, 5),
                    within(&all, 30),
                    within(&all, usize::MAX),
                    median(all.iter().map(|found| found.guesses)),
                    all.iter().map(|found| found.guesses).max().unwrap_or(0),
                    median(all.iter().map(|found| found.in_five)),
                );
            }
        }
    }
    // Where the words answer, the first stays the first and little comes
    // with it.
    let worded = ask(&known.questions, GraphSearchMode::Best, "words");
    let all: Vec<(usize, usize)> = worded.iter().map(|f| (f.in_five, f.guesses)).collect();
    println!("what the words answer, wrong ones in the first 5 and at all: {all:?}");
    assert_eq!(within(&worded, 1), 20);
    for mode in [GraphSearchMode::Meaning, GraphSearchMode::Best] {
        let across = ask(&known.questions, mode, "across");
        assert!(within(&across, 5) >= 10, "{mode:?}");
    }
}

/// Makes `meaning/e5_small.rs` from public texts in two languages: article n
/// is line n of `pl.txt` and of `en.txt` in `KEEPER_PARALLEL`. The numbers
/// that are there are of the 562 articles of FLORES-200 (`dev` and `devtest`,
/// the sentences of one address side by side; CC BY-SA 4.0).
#[test]
#[ignore = "needs the installed model and public texts in two languages"]
fn what_a_model_takes_for_granted() {
    let dir = std::env::var("KEEPER_PARALLEL").expect("this test reads KEEPER_PARALLEL");
    let model = Installed::load();
    let middle = |vectors: &[Vec<f32>]| -> Vec<f32> {
        let sum = |n: usize| vectors.iter().map(|v| v[n]).sum::<f32>();
        (0..e5::DIM)
            .map(|n| sum(n) / vectors.len() as f32)
            .collect()
    };
    let [polish, english] = ["pl.txt", "en.txt"].map(|name| {
        let texts = std::fs::read_to_string(Path::new(&dir).join(name)).expect("the texts");
        let (mut passages, mut questions) = (Vec::new(), Vec::new());
        for (n, text) in texts.lines().enumerate() {
            let beginning: String = text.chars().take(1_000).collect();
            passages.push(model.passage(&beginning).expect("a vector"));
            // A few words from anywhere in it, as a person would type them.
            let words: Vec<&str> = text.split_whitespace().collect();
            let from = n * 7_919 % words.len().saturating_sub(10).max(1);
            let few: Vec<&str> = words.into_iter().skip(from).take(3 + n % 7).collect();
            let few = few.join(" ").to_lowercase();
            questions.push(model.query(&few).expect("a vector"));
        }
        (middle(&passages), middle(&questions))
    });
    let print = |name: &str, of: &dyn Fn(usize) -> f32| {
        let numbers: Vec<String> = (0..e5::DIM)
            .map(|n| format!("{:.0}", of(n) * 10_000.0))
            .collect();
        println!(
            "pub const {name}: [i16; {}] = [{}];",
            e5::DIM,
            numbers.join(", ")
        );
    };
    print("PASSAGES", &|n| (polish.0[n] + english.0[n]) / 2.0);
    print("QUESTIONS", &|n| (polish.1[n] + english.1[n]) / 2.0);
    print("LANGUAGE", &|n| polish.0[n] - english.0[n]);
}
