//! The owner's largest drive, in numbers (OKR-5): 150 000 files, 5 000 of
//! them texts of 40 MB together, 55 000 vectors. Run by hand, alone:
//! `cargo nextest run --release -p keeper-search --run-ignored only --no-capture timed`.

use keeper_graph_api::GraphSearchMode;
use keeper_settings_api::search::SearchDoc;
use rusqlite::params;

mod code;

use super::*;
use crate::store::{self, Trouble};
use crate::write;

const FILES: u32 = 150_000;
const TEXTS: u32 = 5_000;
const FOLDERS: u32 = 12_000;
const NODES: u32 = 1_100;
const PASSAGES: usize = 11;
const WIDTH: usize = 384;

/// Numbers that are the same every run.
struct Chance(u64);

impl Chance {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, most: usize) -> usize {
        (self.next() % most as u64) as usize
    }

    fn part(&mut self) -> f64 {
        (self.next() % 1_000_000) as f64 / 1_000_000.0
    }

    /// The common words often, the rare ones seldom, as in any language.
    fn word<'a>(&mut self, words: &'a [String]) -> &'a str {
        let place = (words.len() as f64).powf(self.part()) - 1.0;
        &words[place as usize]
    }

    fn words(&mut self, words: &[String], count: usize) -> String {
        let words: Vec<&str> = (0..count).map(|_| self.word(words)).collect();
        words.join(" ")
    }

    /// About one of a hundred things, as every text is.
    fn vector(&mut self) -> Vec<f32> {
        let mut about = Chance(self.below(100) as u64 * 0x1234_5679 + 1);
        (0..WIDTH)
            .map(|_| (about.part() + self.part() - 1.0) as f32)
            .collect()
    }
}

fn vocabulary() -> Vec<String> {
    const PARTS: [&str; 24] = [
        "ka", "u", "mo", "wa", "na", "jem", "łó", "dź", "pro", "ko", "re", "ten", "dro", "gą",
        "mi", "szę", "cie", "pol", "ra", "do", "ty", "że", "in", "er",
    ];
    let mut chance = Chance(0x9E37_79B9_7F4A_7C15);
    let mut seen = std::collections::HashSet::new();
    let mut words = Vec::new();
    while words.len() < 40_000 {
        let count = 1 + chance.below(5);
        let word: String = (0..count)
            .map(|_| PARTS[chance.below(PARTS.len())])
            .collect();
        if seen.insert(word.clone()) {
            words.push(word);
        }
    }
    words
}

/// Texts of so many passages each.
struct Made(Vec<String>);

impl Texts for Made {
    fn read(&self, entry: &Entry) -> Read {
        let mut chance = Chance(entry.id.bytes().fold(7, |n, b| n * 31 + u64::from(b)) | 1);
        let mut text = String::new();
        for _ in 0..PASSAGES {
            let start = text.len();
            text.push_str("## ");
            text.push_str(&chance.words(&self.0, 3));
            text.push_str("\n\n");
            while text.len() < start + 740 {
                text.push_str(&chance.words(&self.0, 12));
                text.push_str(".\n");
            }
            text.push('\n');
        }
        Read::Text(text)
    }
}

struct Quick;

/// Always the same of one text.
fn vector_of(text: &str) -> Vec<f32> {
    Chance(text.bytes().fold(7, |n, b| n * 31 + u64::from(b)) | 1).vector()
}

impl Embedder for Quick {
    fn profile(&self) -> &str {
        "timed"
    }
    fn dimensions(&self) -> usize {
        WIDTH
    }
    fn query(&self, text: &str) -> Option<Vec<f32>> {
        // What the real one takes for a few words.
        std::thread::sleep(Duration::from_millis(15));
        Some(vector_of(text))
    }
    fn passage(&self, text: &str) -> Option<Vec<f32>> {
        Some(vector_of(text))
    }
}

fn rows(world: &World, words: &[String]) {
    let mut db = rusqlite::Connection::open(world.dir.path().join("tgdrive.sqlite"))
        .expect("the replica's file");
    let mut chance = Chance(42);
    let tx = db.transaction().expect("a transaction");
    {
        let mut entry = tx
            .prepare(
                "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, \
                 kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, \
                 created_event_id, updated_event_id, updated_seq, author_actor, author_client, \
                 _syncular_version) \
                 VALUES (?1, ?2, 'tgdrive/notes', ?3, ?4, ?4, ?5, ?6, ?7, NULL, ?8, 'normal', \
                 '1', 'live', '01JF0000000000000000000000', '01JF0000000000000000000000', ?8, \
                 'ana', 'dev1', 1)",
            )
            .expect("an insert");
        for n in 0..FOLDERS {
            let parent = if n < 40 {
                ROOT
            } else {
                1_000_000 + chance.below(n as usize) as u32
            };
            let name = format!("{} {n}", chance.words(words, 2));
            entry
                .execute(params![
                    id(1_000_000 + n),
                    DB,
                    id(parent),
                    name,
                    "dir",
                    None::<String>,
                    None::<i64>,
                    n
                ])
                .expect("a folder");
        }
        for n in 0..FILES {
            let parent = 1_000_000 + chance.below(FOLDERS as usize) as u32;
            let extension = if n % (FILES / TEXTS) == 0 {
                "md"
            } else {
                "jpg"
            };
            let name = format!("{} {n}.{extension}", chance.words(words, 3));
            let content = blob_id(name.as_bytes());
            entry
                .execute(params![
                    id(2_000_000 + n),
                    DB,
                    id(parent),
                    name,
                    "file",
                    content,
                    8_000,
                    n
                ])
                .expect("a file");
        }
        let mut node = tx
            .prepare(
                "INSERT INTO kg_nodes (id, graph, kind, title, description, properties, \
                 lifecycle, revision, lifecycle_revision, created_event_id, updated_event_id, \
                 author_actor, author_client, _syncular_version) VALUES (?1, ?2, 'Resource', ?3, \
                 ?4, '{}', 'active', '1', '1', 'e', 'e', 'server', 'server', 1)",
            )
            .expect("an insert");
        let mut bound = tx
            .prepare("INSERT INTO kg_file_refs (entry_id, graph, node_id, node_kind, _syncular_version) VALUES (?1, ?2, ?3, 'Resource', 1)")
            .expect("an insert");
        for n in 0..NODES {
            let node_id = id(3_000_000 + n);
            node.execute(params![
                node_id,
                DB,
                chance.words(words, 3),
                chance.words(words, 20)
            ])
            .expect("a node");
            bound
                .execute(params![id(2_000_000 + n * (FILES / TEXTS)), DB, node_id])
                .expect("a file's node");
        }
    }
    tx.commit().expect("the rows");
}

fn spread(what: &str, mut times: Vec<Duration>) -> Duration {
    times.sort();
    let at = |part: usize| times[(times.len() * part / 100).min(times.len() - 1)];
    println!(
        "{what:<34} p50 {:>6.1?}  p95 {:>6.1?}  max {:>6.1?}  ({} questions, {})",
        at(50),
        at(95),
        at(100),
        times.len(),
        load()
    );
    at(95)
}

/// How busy the machine is: a number of this test means little without it.
fn load() -> String {
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    format!("load {}", load.split(' ').next().unwrap_or("unknown"))
}

fn memory() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|line| line.starts_with("VmRSS"));
    line.unwrap_or("VmRSS unknown").to_owned()
}

#[test]
#[ignore = "minutes of work: run it by hand, in a release build"]
fn the_largest_drive_in_numbers() {
    let words = vocabulary();
    let world = World::new();
    rows(&world, &words);
    println!("before: {}", memory());
    let embedder: Arc<dyn Embedder> = Arc::new(Quick);
    let open = || {
        let mut domain = world.domain(Some(embedder.clone()));
        domain.texts = Arc::new(Made(words.clone()));
        Indexes::open(vec![domain])
    };
    let texts: Vec<u64> = (0..FILES)
        .step_by((FILES / TEXTS) as usize)
        .take(200)
        .map(|n| {
            let entry = Entry {
                id: id(2_000_000 + n),
                content_id: String::new(),
                size: 0,
                media_type: None,
                name: String::new(),
            };
            match Made(words.clone()).read(&entry) {
                Read::Text(text) => text.len() as u64,
                _ => 0,
            }
        })
        .collect();
    println!(
        "a text is {} bytes, all of them {} MB",
        texts.iter().sum::<u64>() / 200,
        texts.iter().sum::<u64>() / 200 * u64::from(TEXTS) / 1_000_000
    );

    // The first build, as it follows.
    let began = Instant::now();
    let asked = Asked(Arc::new(open()));
    Arc::clone(&asked.0).follow();
    let mut names = None;
    loop {
        let index = asked.index();
        if index.total == TEXTS && names.is_none() {
            names = Some(began.elapsed());
        }
        if index.words == GraphSearchState::Ready && index.indexed == TEXTS {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(600), "{index:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    println!(
        "first build {:.1?}, names within {:.1?} ({})",
        began.elapsed(),
        names,
        load()
    );
    // Every passage is embedded here, by an encoder that takes no time.
    while asked.index().meaning != GraphSearchState::Ready {
        assert!(began.elapsed() < Duration::from_secs(600), "not embedded");
        std::thread::sleep(Duration::from_millis(50));
    }
    println!(
        "all is embedded within {:.1?} ({})",
        began.elapsed(),
        load()
    );
    let size = |suffix: &str| {
        let mut file = world.index_file().into_os_string();
        file.push(suffix);
        std::fs::metadata(file).map_or(0, |file| file.len() / 1_000_000)
    };
    println!("the file is {} MB, its log {} MB", size(""), size("-wal"));
    drop(asked);
    println!("after it is let go: {}", memory());

    // A start with nothing changed: open, and a pass over every row.
    let mut starts = Vec::new();
    for _ in 0..3 {
        let began = Instant::now();
        let indexes = open();
        let opened = began.elapsed();
        let drive = &indexes.drives[0];
        let mut db = store::open(&drive.file).expect("the file");
        let go_on = || Ok::<_, Trouble>(());
        let both = write::Halves {
            files: true,
            graph: true,
        };
        let none = SearchDoc::default();
        let (moved, _) =
            write::pass(drive, &mut db, both, (&none, true), None, &go_on).expect("a pass");
        assert!(!moved.any);
        let looking = Instant::now();
        write::look(drive, &go_on).expect("a look");
        let looked = looking.elapsed();
        starts.push(began.elapsed());
        println!(
            "no-change start {:.2?}, of it opening {opened:.2?} and a look {looked:.2?} ({})",
            began.elapsed(),
            load()
        );
    }

    let asked = Asked(Arc::new(open()));
    println!("open: {}", memory());
    let held = asked.0.drives[0].memory();
    let vectors = held.vectors.as_ref().expect("vectors");
    let (count, bytes) = (vectors.len(), vectors.bytes());
    drop(held);
    println!("{count} vectors in {:.1} MB", bytes as f64 / 1_000_000.0);

    // Questions as a person types them: each letter of the last word is one.
    let mut chance = Chance(11);
    let mut typed: Vec<String> = Vec::new();
    while typed.len() < 600 {
        let count = 1 + chance.below(4);
        let asked = chance.words(&words, count);
        let letters: Vec<char> = asked.chars().collect();
        let last = asked.rsplit(' ').next().unwrap_or_default().chars().count();
        for held in letters.len() - last + 1..=letters.len() {
            typed.push(letters[..held].iter().collect());
        }
    }
    asked.rank(GraphSearchMode::Best, "warm");
    // As many as one query yields at most; and what asking for more costs,
    // since more must be read to know which come first; and a filter, with
    // which every node that is near at all is ranked.
    let mut p95 = Vec::new();
    for (mode, most, filter) in [
        (GraphSearchMode::Words, 500, false),
        (GraphSearchMode::Best, 500, false),
        (GraphSearchMode::Meaning, 500, false),
        (GraphSearchMode::Words, 2_000, false),
        (GraphSearchMode::Best, 2_000, false),
        (GraphSearchMode::Best, 2_000, true),
        (GraphSearchMode::Meaning, 2_000, true),
    ] {
        let mut hits = 0;
        let mut slowest = (Duration::ZERO, String::new());
        let mut cost = Vec::new();
        let times = typed
            .iter()
            .map(|text| {
                let question = SearchQuestion {
                    text: text.clone(),
                    mode,
                    nodes: filter,
                    nearest: (!filter).then_some(NEAREST),
                    most,
                    until: None,
                };
                let (began, before) = (Instant::now(), processor());
                let ranking = asked.0.rank(SERVER, DB, &question).expect("an index");
                hits += ranking.ranked.len();
                let took = began.elapsed();
                cost.push(processor() - before);
                if took > slowest.0 {
                    slowest = (took, text.clone());
                }
                took
            })
            .collect();
        p95.push(spread(
            &format!(
                "{mode:?} of {most}{}, {} hits each",
                if filter { ", filtered" } else { "" },
                hits / typed.len()
            ),
            times,
        ));
        spread("  of it the processor's", cost);
        println!("  the slowest: {:?} {:.1?}", slowest.1, slowest.0);
    }
    println!("asked: {}", memory());

    // What a revoked file costs: the word index written anew, a step at a
    // time.
    let db = store::open(&world.index_file()).expect("the file");
    store::set(&db, "sweep", "1").expect("something went");
    let mut sweep = write::Sweep::new(&db).expect("a sweep");
    let (began, mut longest) = (Instant::now(), Duration::ZERO);
    loop {
        let step = Instant::now();
        let done = sweep.go_on(&db, false).expect("a sweep");
        longest = longest.max(step.elapsed());
        if done {
            break;
        }
    }
    println!(
        "a sweep takes {:.1?}, a step of it {longest:.0?} at most ({})",
        began.elapsed(),
        load()
    );
    drop(db);

    assert!(
        starts.iter().max() <= Some(&Duration::from_secs(3)),
        "{starts:?}"
    );
    assert!(p95[0] <= Duration::from_millis(40), "{p95:?}");
    assert!(p95[1] <= Duration::from_millis(150), "{p95:?}");
    assert_eq!(count, 55_000 + NODES as usize);
    assert!(bytes <= 40_000_000, "{bytes}");
}
