//! The owner's repositories, in numbers (D-68): an invented tree of 77 projects
//! with 34 000 files of 640 MB together, 400 MB of them source code, beside a
//! drive's notes. Run by hand, alone:
//!
//! ```sh
//! cargo nextest run --release -p keeper-search --run-ignored only --no-capture repositories
//! ```
//!
//! `KEEPER_CODE_MB` is another number of megabytes of source code.

use super::*;
use crate::fold::folded;

const PROJECTS: u32 = 77;
const FILES: u32 = 34_000;
/// Of four files of a project so many are source code; the others are pictures,
/// lists of versions and what was made small.
const CODE_OF_FOUR: u32 = 3;
const NOTES: u32 = 2_000;
const FOLDERS: u32 = 40;
const NAMES: usize = 6_000;

const KEYWORDS: [&str; 24] = [
    "let", "const", "return", "if", "else", "for", "fn", "pub", "use", "struct", "impl", "import",
    "from", "export", "async", "await", "class", "self", "this", "match", "while", "true", "null",
    "string",
];

/// Programs nobody wrote, each the same at every read: the names of a project
/// are its own, the common ones often, and a file uses some of them.
struct Programs {
    /// Without the letters past ASCII, which few programs have.
    words: Vec<String>,
    names: Vec<Vec<String>>,
}

impl Programs {
    fn new() -> Self {
        let words: Vec<String> = vocabulary().iter().map(|word| folded(word)).collect();
        let names = (0..PROJECTS).map(|project| {
            let mut chance = Chance(u64::from(project) * 7_919 + 1);
            (0..NAMES).map(|_| name(&mut chance, &words)).collect()
        });
        Self {
            names: names.collect(),
            words,
        }
    }

    fn line(&self, chance: &mut Chance, names: &[&str], out: &mut String) {
        out.push_str(&"    "[..chance.below(2) * 4].repeat(chance.below(4)));
        let key = |chance: &mut Chance| KEYWORDS[chance.below(KEYWORDS.len())];
        let some = |chance: &mut Chance| names[chance.below(names.len())];
        let line = match chance.below(20) {
            0 | 1 => String::new(),
            2..=4 => {
                let count = 4 + chance.below(9);
                format!("// {}", chance.words(&self.words, count))
            }
            5..=8 => {
                let [a, b, c] = [(); 3].map(|()| some(chance));
                format!("{} {a} = {b}.{c}({a}, {});", key(chance), some(chance))
            }
            9..=11 => {
                let number = chance.below(1_000);
                format!("if ({}.{} == {number}) {{", some(chance), some(chance))
            }
            12 | 13 => "}".to_owned(),
            14 | 15 => {
                let count = 1 + chance.below(4);
                let said = chance.words(&self.words, count);
                format!("{}: \"{said}\",", some(chance))
            }
            _ => {
                let [a, b] = [(); 2].map(|()| some(chance));
                format!(
                    "{} {} {a}({b}: {}) {{",
                    key(chance),
                    key(chance),
                    some(chance)
                )
            }
        };
        out.push_str(&line);
        out.push('\n');
    }

    fn program(&self, number: u32, size: usize) -> String {
        let mut chance = Chance(u64::from(number) * 104_729 + 3);
        let project = &self.names[(number % PROJECTS) as usize];
        let mut names: Vec<&str> = (0..100).map(|_| chance.word(project)).collect();
        names.extend((0..30).map(|_| project[chance.below(NAMES)].as_str()));
        let mut text = String::with_capacity(size + 200);
        while text.len() < size {
            self.line(&mut chance, &names, &mut text);
        }
        text
    }

    fn note(&self, number: u32) -> String {
        let mut chance = Chance(u64::from(number) * 31 + 5);
        let mut text = String::new();
        for _ in 0..10 {
            text.push_str(&format!("## {}\n\n", chance.words(&self.words, 3)));
            for _ in 0..8 {
                text.push_str(&chance.words(&self.words, 12));
                text.push_str(".\n");
            }
            text.push('\n');
        }
        text
    }
}

/// One to four words, joined by capitals or by underscores.
fn name(chance: &mut Chance, words: &[String]) -> String {
    let count = [1, 1, 2, 2, 2, 3, 3, 4][chance.below(8)];
    let parts: Vec<&str> = (0..count).map(|_| chance.word(words)).collect();
    let joined = chance.below(5);
    if joined > 2 {
        return parts.join("_");
    }
    let mut name = String::new();
    for (at, part) in parts.iter().enumerate() {
        let mut letters = part.chars();
        match letters.next() {
            Some(first) if at > 0 || joined == 2 => name.extend(first.to_uppercase()),
            first => name.extend(first),
        }
        name.push_str(letters.as_str());
    }
    name
}

impl Texts for Programs {
    fn read(&self, entry: &Entry) -> Read {
        let number: u32 = entry.id[4..].parse().expect("a number");
        Read::Text(match entry.is_code() {
            true => self.program(number, entry.size as usize),
            false => self.note(number),
        })
    }
}

fn rows(world: &World, code: u64) -> (u32, u64) {
    let mut db = rusqlite::Connection::open(world.dir.path().join("tgdrive.sqlite"))
        .expect("the replica's file");
    let mut chance = Chance(42);
    let tx = db.transaction().expect("a transaction");
    let (mut files, mut bytes) = (0, 0);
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
        let mut put = |n: u32, parent: u32, name: String, size: Option<u64>| {
            let content = size.map(|_| blob_id(name.as_bytes()));
            let kind = if size.is_some() { "file" } else { "dir" };
            let size = size.map(|size| size as i64);
            let row = params![id(n), DB, id(parent), name, kind, content, size, n];
            entry.execute(row).expect("a row");
        };
        let folder = |project: u32, at: u32| 1_000_000 + project * FOLDERS + at;
        for project in 0..PROJECTS {
            for at in 0..FOLDERS {
                let parent = if at == 0 {
                    ROOT
                } else {
                    folder(project, (at - 1) / 3)
                };
                put(folder(project, at), parent, format!("part{at}"), None);
            }
        }
        let average = code / u64::from(FILES * CODE_OF_FOUR / 4);
        for n in 0..FILES {
            let parent = folder(n % PROJECTS, chance.below(FOLDERS as usize) as u32);
            let of_four = n / PROJECTS % 4;
            if of_four >= CODE_OF_FOUR {
                put(
                    2_000_000 + n,
                    parent,
                    format!("picture{n}.png"),
                    Some(28_000),
                );
                continue;
            }
            // Many small ones and a few large, as in any project.
            let part = 1.0 - (chance.next() % 1_000_000) as f64 / 1_000_000.0;
            let size = (-(part.ln()) * average as f64) as u64;
            let size = size.clamp(100, 1 << 20);
            let extension = ["rs", "ts", "py", "go", "sql", "yaml"][n as usize % 6];
            put(
                2_000_000 + n,
                parent,
                format!("module{n}.{extension}"),
                Some(size),
            );
            files += 1;
            bytes += size;
        }
        for n in 0..NOTES {
            put(3_000_000 + n, ROOT, format!("note{n}.md"), Some(6_000));
        }
    }
    tx.commit().expect("the rows");
    (files, bytes)
}

fn megabytes(world: &World, suffix: &str) -> u64 {
    let mut file = world.index_file().into_os_string();
    file.push(suffix);
    std::fs::metadata(file).map_or(0, |file| file.len() / 1_000_000)
}

#[test]
#[ignore = "minutes of work: run it by hand, in a release build"]
fn the_repositories_in_numbers() {
    let asked_for = std::env::var("KEEPER_CODE_MB").ok();
    let code = asked_for.map_or(400, |mb| mb.parse().expect("a number"));
    let world = World::new();
    let (files, bytes) = rows(&world, code * 1_000_000);
    println!("{files} source files, {} MB", bytes / 1_000_000);
    let programs = Arc::new(Programs::new());
    let open = || {
        let mut domain = world.domain(None);
        domain.texts = Arc::clone(&programs) as Arc<dyn Texts>;
        Asked(Arc::new(Indexes::open(vec![domain])))
    };
    println!("before: {}", memory());
    let asked = open();
    let began = Instant::now();
    Arc::clone(&asked.0).follow();
    let mut notes = None;
    loop {
        let index = asked.index();
        if notes.is_none() && index.indexed >= NOTES {
            notes = Some(began.elapsed());
        }
        if index.words == GraphSearchState::Ready {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(3_600), "{index:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    println!(
        "the notes within {notes:.1?}, all within {:.1?} ({})",
        began.elapsed(),
        load()
    );
    let index = asked.index();
    println!(
        "{} of {} texts are held; {}",
        index.indexed,
        index.total,
        memory()
    );

    // As they are typed, a letter at a time.
    let mut chance = Chance(11);
    let words = &programs.words;
    let mut typed: Vec<String> = Vec::new();
    while typed.len() < 400 {
        let count = 1 + chance.below(3);
        let asked = chance.words(words, count);
        let letters: Vec<char> = asked.chars().collect();
        let last = asked.rsplit(' ').next().unwrap_or_default().chars().count();
        for held in letters.len() - last + 1..=letters.len() {
            typed.push(letters[..held].iter().collect());
        }
    }
    // The words that stand in nearly every file too.
    typed.extend(KEYWORDS.map(str::to_owned));
    // As many as the bar asks for, and a page of a query's.
    for (mode, most) in [
        (GraphSearchMode::Words, 1_001),
        (GraphSearchMode::Best, 1_001),
        (GraphSearchMode::Words, 50),
    ] {
        let (mut cost, mut times, mut hits) = (Vec::new(), Vec::new(), 0);
        for text in &typed {
            let question = SearchQuestion {
                text: text.clone(),
                mode,
                nodes: false,
                nearest: Some(NEAREST),
                most,
                until: None,
            };
            let (began, before) = (Instant::now(), processor());
            hits += asked
                .0
                .rank(SERVER, DB, &question)
                .expect("an index")
                .ranked
                .len();
            cost.push(processor() - before);
            times.push(began.elapsed());
        }
        spread(
            &format!("{mode:?} of {most}, {} hits each", hits / typed.len()),
            times,
        );
        spread("  of it the processor's", cost);
    }
    println!("asked: {}", memory());
    println!(
        "the file is {} MB, its log {} MB",
        megabytes(&world, ""),
        megabytes(&world, "-wal")
    );
    let db = rusqlite::Connection::open(world.index_file()).expect("the file");
    let count = |sql: &str| {
        db.query_row(sql, [], |row| row.get::<_, i64>(0))
            .expect("a count")
    };
    println!("{} passages", count("SELECT count(*) FROM passages"));
    drop(db);

    let large = megabytes(&world, "");
    // The switch: every project is a folder of that name.
    let began = Instant::now();
    world.rules("version = 1\n[words]\nexclude = [\"part0\"]\n");
    while asked.index().total != NOTES {
        assert!(
            began.elapsed() < Duration::from_secs(900),
            "it is still there"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("left out within {:.1?} ({})", began.elapsed(), load());
    let mut before = large;
    loop {
        std::thread::sleep(Duration::from_secs(3));
        let now = megabytes(&world, "");
        if now == before && now < large / 4 {
            break;
        }
        assert!(
            began.elapsed() < Duration::from_secs(900),
            "the disk is not given back"
        );
        before = now;
    }
    println!("the file is {before} MB after {:.1?}", began.elapsed());
}
