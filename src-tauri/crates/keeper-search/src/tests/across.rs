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
//! invented documents stand among a real drive's, whose passages are all
//! embedded here first: an hour or more. It prints numbers alone, never a word
//! of the drive. With `KEEPER_QUESTIONS`, below, they stand among those public
//! documents, each in both languages: the table of [`crate::meaning::Meaning`].
//!
//! **Two models.** With two variables more it also asks the installed model and
//! another the same questions, in Polish and in English, and prints the table of
//! `docs/search.md` (E02-REQ-20). It takes from half an hour up:
//!
//! ```sh
//! python3 scripts/bilingual-questions.py ~/fiqa ~/fiqa/questions.json
//! KEEPER_QUESTIONS=~/fiqa/questions.json \
//!   KEEPER_OTHER_MODEL="python3 $PWD/scripts/embedding-model.py $HOME/gemma2" …
//! ```
//!
//! `KEEPER_OTHER_MODEL` is a command, its words parted by spaces, that speaks the
//! lines `scripts/embedding-model.py` describes.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use keeper_graph_api::GraphSearchReason;
use keeper_kce::e5;
use rusqlite::OpenFlags;
use serde::Deserialize;

use super::*;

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

/// Adds the files, texts and nodes of the context engine's snapshot at `file`
/// to `world`.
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
    let mut files = db
        .prepare("SELECT node_id, title, text FROM files")
        .expect("files");
    let mut rows = files.query([]).expect("files");
    let (mut count, mut entries, mut bound) = (0, Vec::new(), Vec::new());
    while let Some(row) = rows.next().expect("a file") {
        let node: Option<String> = row.get(0).expect("its node");
        let (title, text): (String, String) =
            (row.get(1).expect("its name"), row.get(2).expect("its text"));
        let n = 100_000 + count;
        let name = title.replace('/', " ");
        entries.push(world.entry(n, ROOT, &name, "file", Some(text.as_bytes())));
        world.bytes.answer(&id(n), Read::Text(text));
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
    let ranking = answered(asked, mode, ask);
    let hits = ranking.ranked;
    let is_right = |hit: &SearchRanked| hit.entry.as_deref() == Some(right);
    let guess = |hit: &&SearchRanked| hit.reasons == [GraphSearchReason::Meaning] && !is_right(hit);
    Found {
        place: hits.iter().position(is_right).map(|at| at + 1),
        guesses: hits.iter().filter(guess).count(),
        in_five: hits.iter().take(5).filter(guess).count(),
    }
}

/// What `ask` finds once the model has answered, however long that takes it.
fn answered(asked: &Asked, mode: GraphSearchMode, ask: &str) -> SearchRanking {
    let began = Instant::now();
    loop {
        let ranking = asked.rank(mode, ask);
        if !ranking.late {
            return ranking;
        }
        assert!(began.elapsed() < Duration::from_secs(60), "no answer");
    }
}

/// Waits until every passage of `asked` is embedded and at least `files` texts
/// are read.
fn embedded(asked: &Asked, files: u32) {
    let began = Instant::now();
    loop {
        let index = asked.index();
        let ready = [index.words, index.meaning] == [GraphSearchState::Ready; 2];
        // A few files of a real drive have no words in them.
        if ready && index.total == index.indexed && index.total >= files {
            return;
        }
        assert!(
            began.elapsed() < Duration::from_secs(4 * 3_600),
            "{index:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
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
    let mut public = 0;
    if let Ok(file) = std::env::var("KEEPER_QUESTIONS") {
        for document in Bilingual::read(&file).documents {
            for text in [document.pl, document.en] {
                public += 1;
                world.file(10_000 + public, ROOT, &format!("{public}.md"), text);
            }
        }
    }
    let asked = world.follow(Some(Installed::load()));
    // A few files of a real drive have no text that can be read, and are never
    // counted: up to 39 may be missing. With no copy every document is there.
    embedded(&asked, (files + 1).max(40) + public);
    println!(
        "{files} real files, {public} public ones and {} invented",
        known.documents.len()
    );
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
    assert_eq!(within(&worded, 5), 20);
    if public == 0 {
        assert_eq!(within(&worded, 1), 20);
    }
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
    let Some(dir) = std::env::var_os("KEEPER_PARALLEL") else {
        println!("nothing is made: KEEPER_PARALLEL is not set");
        return;
    };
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

/// The questions and the documents `scripts/bilingual-questions.py` picks.
#[derive(Deserialize)]
struct Bilingual {
    questions: Vec<Both>,
    documents: Vec<InBoth>,
}

impl Bilingual {
    fn read(file: &str) -> Self {
        let set = std::fs::read_to_string(file)
            .unwrap_or_else(|error| panic!("KEEPER_QUESTIONS, {file}: {error}"));
        serde_json::from_str(&set).expect("what bilingual-questions.py writes")
    }
}

#[derive(Deserialize)]
struct Both {
    pl: String,
    en: String,
    /// The ids of the documents that answer it.
    right: Vec<String>,
}

#[derive(Deserialize)]
struct InBoth {
    id: String,
    pl: String,
    en: String,
}

/// A model that is a process of its own (`KEEPER_OTHER_MODEL`).
struct Other {
    profile: String,
    dimensions: usize,
    process: Child,
    lines: Mutex<(ChildStdin, BufReader<ChildStdout>)>,
}

#[derive(Deserialize)]
struct Ready {
    profile: String,
    dimensions: usize,
}

#[derive(Deserialize)]
struct Answer {
    vector: Vec<f32>,
}

impl Other {
    fn start(command: &str) -> Self {
        let mut words = command.split_whitespace();
        let program = words.next().expect("KEEPER_OTHER_MODEL is a command");
        let mut process = Command::new(program)
            .args(words)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("KEEPER_OTHER_MODEL, {program}: {error}"));
        let asks = process.stdin.take().expect("its input");
        let mut answers = BufReader::new(process.stdout.take().expect("its output"));
        let mut line = String::new();
        answers.read_line(&mut line).expect("a line");
        // What it lacks it has written itself, on its error output.
        let ready: Ready = serde_json::from_str(&line)
            .unwrap_or_else(|_| panic!("KEEPER_OTHER_MODEL did not start: {command}"));
        Self {
            profile: ready.profile,
            dimensions: ready.dimensions,
            process,
            lines: Mutex::new((asks, answers)),
        }
    }

    fn vector(&self, kind: &str, text: &str) -> Option<Vec<f32>> {
        let mut lines = self.lines.lock().ok()?;
        writeln!(lines.0, "{}", json!({"kind": kind, "text": text})).ok()?;
        let mut line = String::new();
        lines.1.read_line(&mut line).ok()?;
        let answer: Answer = serde_json::from_str(&line).ok()?;
        Some(answer.vector)
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        drop(self.process.kill());
        drop(self.process.wait());
    }
}

impl Embedder for Other {
    fn profile(&self) -> &str {
        &self.profile
    }
    fn dimensions(&self) -> usize {
        self.dimensions
    }
    fn query(&self, text: &str) -> Option<Vec<f32>> {
        self.vector("query", text)
    }
    fn passage(&self, text: &str) -> Option<Vec<f32>> {
        self.vector("passage", text)
    }
}

/// A model, and how often and how long it was asked for questions and for
/// passages.
struct Timed(Arc<dyn Embedder>, [AtomicU64; 4]);

impl Timed {
    fn of(&self, at: usize, ask: impl FnOnce() -> Option<Vec<f32>>) -> Option<Vec<f32>> {
        let began = Instant::now();
        let vector = ask();
        let took = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.1[at].fetch_add(1, Ordering::SeqCst);
        self.1[at + 1].fetch_add(took, Ordering::SeqCst);
        vector
    }

    /// How many, and the milliseconds each took.
    fn took(&self, at: usize) -> (u64, u64) {
        let [count, all] = [at, at + 1].map(|at| self.1[at].load(Ordering::SeqCst));
        (count, all / count.max(1) / 1_000)
    }
}

impl Embedder for Timed {
    fn profile(&self) -> &str {
        self.0.profile()
    }
    fn dimensions(&self) -> usize {
        self.0.dimensions()
    }
    fn query(&self, text: &str) -> Option<Vec<f32>> {
        self.of(0, || self.0.query(text))
    }
    fn passage(&self, text: &str) -> Option<Vec<f32>> {
        self.of(2, || self.0.passage(text))
    }
}

/// Where the first answer in each language stands, by the question's language
/// and the answer's.
type Places = HashMap<(&'static str, &'static str), Vec<Option<usize>>>;

/// Asks every question in both languages by meaning. Each document is in the
/// index once, every other one in Polish and the rest in English, and then the
/// other way round: so an answer in either language stands among as many
/// documents of the question's own language as of the other.
fn places(set: &Bilingual, model: &Arc<Timed>) -> Places {
    let mut places = Places::new();
    for turn in 0..2 {
        let world = World::new();
        let mut entries: HashMap<&str, (String, &'static str)> = HashMap::new();
        for ((n, document), at) in (1_000..).zip(&set.documents).zip(turn..) {
            let (language, text) = match at % 2 {
                0 => ("pl", &document.pl),
                _ => ("en", &document.en),
            };
            world.file(n, ROOT, &format!("{}.md", document.id), text);
            entries.insert(&document.id, (id(n), language));
        }
        let asked = world.follow(Some(Arc::clone(model) as Arc<dyn Embedder>));
        embedded(&asked, u32::try_from(set.documents.len()).expect("few"));
        for question in &set.questions {
            let right: HashMap<&str, &'static str> = question
                .right
                .iter()
                .filter_map(|right| entries.get(right.as_str()))
                .map(|(entry, language)| (entry.as_str(), *language))
                .collect();
            for (from, text) in [("pl", &question.pl), ("en", &question.en)] {
                let ranking = answered(&asked, GraphSearchMode::Meaning, text);
                let hits: Vec<Option<&'static str>> = ranking
                    .ranked
                    .iter()
                    .map(|hit| right.get(hit.entry.as_deref()?).copied())
                    .collect();
                for to in ["pl", "en"] {
                    if right.values().any(|language| *language == to) {
                        // Another right one, in the other language, is nothing
                        // that stands before it.
                        let mut hits = hits.iter().filter(|hit| hit.is_none_or(|of| of == to));
                        let place = hits.position(|hit| hit.is_some()).map(|at| at + 1);
                        places.entry((from, to)).or_default().push(place);
                    }
                }
            }
        }
    }
    places
}

/// E02-REQ-20: the table a model is chosen by.
#[test]
#[ignore = "needs the installed model, another one and public questions; takes long"]
fn two_models_are_asked_the_same_questions() {
    let [questions, other] =
        ["KEEPER_QUESTIONS", "KEEPER_OTHER_MODEL"].map(|name| (name, std::env::var(name).ok()));
    if questions.1.is_none() && other.1.is_none() {
        println!(
            "no models are compared: {} and {} are not set",
            questions.0, other.0
        );
        return;
    }
    let [file, command] = [questions, other]
        .map(|(name, value)| value.unwrap_or_else(|| panic!("the comparison reads {name}")));
    let set = Bilingual::read(&file);
    let models: [Arc<dyn Embedder>; 2] = [Installed::load(), Arc::new(Other::start(&command))];
    let mut table = String::from(
        "| model | question, answer | asked | first | in 5 | in 30 |\n|---|---|---|---|---|---|\n",
    );
    for model in models {
        let model = Arc::new(Timed(model, Default::default()));
        let places = places(&set, &model);
        for (from, to) in [("pl", "pl"), ("en", "en"), ("pl", "en"), ("en", "pl")] {
            let all = &places[&(from, to)];
            let within = |most| all.iter().flatten().filter(|place| **place <= most).count();
            table += &format!(
                "| {} | {from}-{to} | {} | {} | {} | {} |\n",
                model.profile(),
                all.len(),
                within(1),
                within(5),
                within(30),
            );
        }
        let ((asked, ask), (passages, passage)) = (model.took(0), model.took(2));
        println!(
            "{}: {asked} questions, {ask} ms each; {passages} passages, {passage} ms each",
            model.profile()
        );
    }
    println!("{} documents\n\n{table}", set.documents.len());
}
