//! The index follows its drive by itself (E05-REQ-08), and outlives what
//! happens to it.

use std::io::{Read as _, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use keeper_graph_api::GraphSearchMode;

use super::meanings::Ideas;
use super::*;

#[test]
fn every_change_reaches_the_answers_without_a_restart() {
    let world = World::new();
    world.folder(2, ROOT, "Praca");
    world.folder(3, 2, "Projekty");
    world.file(10, 3, "raport.md", "Pierwsza wersja mówi o latarni.");
    world.file(11, ROOT, "inny.md", "Zupełnie inna rzecz.");
    let asked = world.built(None);
    assert_eq!(asked.words("latarni"), ["raport.md"]);

    // Edited.
    world.file(10, 3, "raport.md", "Druga wersja mówi o wiatraku.");
    asked.until_words("wiatraku", &["raport.md"]);
    assert!(
        asked.words("latarni").is_empty(),
        "what it said it says no more"
    );

    // Renamed: its text is not read again.
    let read = world.bytes.asked().len();
    world.file(10, 3, "sprawozdanie.md", "Druga wersja mówi o wiatraku.");
    asked.until_words("wiatraku", &["sprawozdanie.md"]);
    assert!(asked.words("raport").is_empty());

    // Moved, and the folder above it renamed.
    assert_eq!(asked.words("projekty wiatraku"), ["sprawozdanie.md"]);
    world.folder(4, ROOT, "Archiwum");
    world.file(10, 4, "sprawozdanie.md", "Druga wersja mówi o wiatraku.");
    asked.until_words("\"archiwum\" wiatraku", &["sprawozdanie.md"]);
    world.folder(4, ROOT, "Skrzynia");
    asked.until_words("\"skrzynia\" wiatraku", &["sprawozdanie.md"]);
    assert!(asked.words("\"archiwum\" wiatraku").is_empty());
    assert_eq!(world.bytes.asked().len(), read, "only the names changed");

    // Moved under what tools build, and back.
    world.folder(5, ROOT, "target");
    world.folder(4, 5, "Skrzynia");
    asked.until_words("wiatraku", &[]);
    world.folder(4, ROOT, "Skrzynia");
    asked.until_words("wiatraku", &["sprawozdanie.md"]);

    // Deleted, as the server writes it.
    let mut gone = world.entry(10, 4, "sprawozdanie.md", "file", None);
    if let RowOp::Upsert { values, .. } = &mut gone {
        values.insert("lifecycle".to_owned(), json!("deleted"));
    }
    world.write(vec![gone]);
    asked.until_words("wiatraku", &[]);
    assert!(asked.words("sprawozdanie").is_empty());
    assert_eq!(asked.words("inna rzecz"), ["inny.md"]);
    assert_eq!(asked.index().total, 1);
}

#[test]
fn a_grant_taken_back_takes_everything_with_it() {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Latarnia i umowa.");
    world.node(50, "Latarnia", "Opis latarni", json!({}));
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(ideas));
    assert_eq!(asked.words("latarni").len(), 2);
    // A round after the server revoked the drive: its rows are gone.
    world.delete("files_entries", 10);
    world.delete("files_entries", ROOT);
    asked.until_words("latarni", &["Latarnia"]);
    world.delete("kg_nodes", 50);
    asked.until_words("latarni", &[]);
    assert!(asked.hits(GraphSearchMode::Meaning, "latarnia").is_empty());
    assert_eq!((asked.index().indexed, asked.index().total), (0, 0));
    asked.0.stop();
    // Nor is a word of it left in the file.
    let db = rusqlite::Connection::open(world.index_file()).expect("the file");
    for table in [
        "things", "texts", "passages", "meanings", "folders", "words", "places", "headings",
    ] {
        let sql = format!("SELECT count(*) FROM {table}");
        let left: i64 = db.query_row(&sql, [], |row| row.get(0)).expect("a count");
        assert_eq!(left, 0, "{table}");
    }
}

#[test]
fn a_node_changes_with_its_tags_its_life_and_its_file() {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Mowa o wiatraku.");
    world.node(50, "Młyn", "", json!({}));
    let asked = world.built(None);
    assert_eq!(asked.words("wiatraku"), ["umowa.md"]);
    world.bind(10, 50);
    asked.until_words("wiatraku", &["Młyn"]);
    world.tag(60, "zabytek", 50);
    asked.until_words("zabytek", &["Młyn"]);
    // A tag's own name changes without the node's revision.
    world.write(vec![row(
        "kg_tags",
        json!({"graph": DB, "id": id(60), "text": "atrakcja", "label": "Atrakcja",
               "revision": "9", "created_event_id": "e", "updated_event_id": "e",
               "author_actor": "server", "author_client": "server"}),
    )]);
    asked.until_words("atrakcja", &["Młyn"]);
    assert!(asked.words("zabytek").is_empty());
    world.node(50, "Wiatrak", "", json!({}));
    asked.until_words("wiatrak", &["Wiatrak"]);
    world.node_as(50, "Wiatrak", "", json!({}), "archived");
    asked.until_words("wiatraku", &["umowa.md"]);
    assert!(asked.words("atrakcja").is_empty());
}

#[test]
fn what_is_not_on_this_device_is_taken_when_it_comes() {
    let world = World::new();
    let bytes = "Tekst o latarni, który przyszedł później.";
    world.write(vec![world.entry(
        10,
        ROOT,
        "daleki.md",
        "file",
        Some(bytes.as_bytes()),
    )]);
    world.file(11, ROOT, "bliski.md", "Pierwsza wersja o wiatraku.");
    let asked = world.follow(None);
    until("the first pass", || {
        asked.index().words == GraphSearchState::Ready
    });
    let index = asked.index();
    assert_eq!((index.indexed, index.total), (1, 2), "one is wanted still");
    assert_eq!(asked.words("daleki"), ["daleki.md"], "its name is known");
    // No row changes when the bytes come.
    world.hold(bytes.as_bytes());
    asked.until_words("latarni", &["daleki.md"]);
    // A row that comes before its bytes: the old words are no longer true.
    let bytes = "Druga wersja o młynie.";
    world.write(vec![world.entry(
        11,
        ROOT,
        "bliski.md",
        "file",
        Some(bytes.as_bytes()),
    )]);
    asked.until_words("wiatraku", &[]);
    world.hold(bytes.as_bytes());
    asked.until_words("mlynie", &["bliski.md"]);
}

#[test]
fn a_start_with_nothing_changed_reads_nothing() {
    let world = World::new();
    for n in 0..40 {
        world.file(
            100 + n,
            ROOT,
            &format!("plik {n}.md"),
            format!("treść numer {n}"),
        );
    }
    drop(world.built(None));
    let read = world.bytes.asked().len();
    assert_eq!(read, 40);
    // Changed while nobody followed.
    world.file(105, ROOT, "plik 5.md", "treść zmieniona");
    world.delete("files_entries", 106);
    let asked = world.follow(None);
    asked.until_words("zmieniona", &["plik 5.md"]);
    asked.until_words("\"plik 6\"", &[]);
    assert_eq!(world.bytes.asked().len(), read + 1);
}

#[test]
fn a_question_does_not_wait_for_a_build() {
    let world = World::new();
    for n in 0..300 {
        world.file(
            1_000 + n,
            ROOT,
            &format!("plik {n}.md"),
            format!("latarnia {n}"),
        );
    }
    world.bytes.slow(Duration::from_millis(10));
    let asked = world.follow(None);
    let mut seen = Vec::new();
    let mut slowest = Duration::ZERO;
    loop {
        let began = Instant::now();
        let ranking = asked.rank(GraphSearchMode::Words, "latarnia");
        slowest = slowest.max(began.elapsed());
        let done = ranking.index.words == GraphSearchState::Ready;
        assert!(ranking.index.indexed <= ranking.index.total);
        seen.push(ranking.ranked.len());
        if done {
            assert_eq!((ranking.index.indexed, ranking.ranked.len()), (300, 300));
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    seen.dedup();
    assert!(seen.len() > 3, "answered from what was there: {seen:?}");
    assert!(seen.is_sorted());
    assert!(slowest < Duration::from_millis(500), "{slowest:?}");
}

#[test]
fn a_stop_is_soon_and_the_next_start_goes_on() {
    let world = World::new();
    for n in 0..200 {
        world.file(
            1_000 + n,
            ROOT,
            &format!("plik {n}.md"),
            format!("statek morze {n} ship sea"),
        );
    }
    world.bytes.slow(Duration::from_millis(5));
    let ideas = Ideas::new("ideas-1");
    let asked = world.follow(Some(ideas.clone()));
    until("some are read", || asked.index().indexed > 20);
    let began = Instant::now();
    asked.0.stop();
    assert!(
        began.elapsed() < Duration::from_millis(250),
        "{:?}",
        began.elapsed()
    );
    let held = asked.index().indexed as usize;
    assert!(held < 200);
    let read = world.bytes.asked().len();
    std::thread::sleep(Duration::from_millis(100));
    assert!(world.bytes.asked().len() <= read + 1, "it reads no more");
    assert!(!asked.words("statek").is_empty(), "it still answers");
    // For good.
    Arc::clone(&asked.0).follow();
    drop(asked);

    world.bytes.slow(Duration::ZERO);
    let asked = world.built(Some(ideas));
    assert_eq!(asked.index().indexed, 200);
    assert_eq!(
        world.bytes.asked().len(),
        read + 200 - held,
        "none is read twice"
    );
}

/// A model in the middle of a passage does not hold a stop.
#[test]
fn a_stop_does_not_wait_for_a_slow_model() {
    struct Slow;
    impl Embedder for Slow {
        fn profile(&self) -> &str {
            "slow"
        }
        fn dimensions(&self) -> usize {
            2
        }
        fn query(&self, _: &str) -> Option<Vec<f32>> {
            None
        }
        fn passage(&self, _: &str) -> Option<Vec<f32>> {
            std::thread::sleep(Duration::from_secs(2));
            Some(vec![1.0, 0.0])
        }
    }
    let world = World::new();
    world.file(10, ROOT, "a.md", "Kilka słów, które coś znaczą.");
    let asked = world.follow(Some(Arc::new(Slow)));
    asked.until_words("znacza", &["a.md"]);
    std::thread::sleep(Duration::from_millis(100));
    let began = Instant::now();
    drop(asked);
    assert!(
        began.elapsed() < Duration::from_millis(300),
        "{:?}",
        began.elapsed()
    );
}

/// Nor do the domains that wait for their turn with it begin another one.
#[test]
fn a_stop_ends_those_that_wait_for_a_shared_model() {
    let worlds: Vec<World> = (0..3).map(|_| World::new()).collect();
    let ideas = Ideas::new("ideas-1");
    ideas.slow(Duration::from_millis(600));
    let domains = worlds.iter().enumerate().map(|(n, world)| {
        world.file(
            10,
            ROOT,
            "a.md",
            format!("Kilka słów numer {n}, które coś znaczą."),
        );
        let mut domain = world.domain(Some(ideas.clone()));
        domain.server = n.to_string();
        domain
    });
    let indexes = Arc::new(Indexes::open(domains.collect()));
    Arc::clone(&indexes).follow();
    until("each has a text to embed", || {
        let mut all = indexes.drives.iter().map(|drive| drive.progress());
        all.all(|progress| progress.held == 1)
    });
    std::thread::sleep(Duration::from_millis(50));
    indexes.stop();
    let made = ideas.passages.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1_500));
    let after = ideas.passages.load(Ordering::SeqCst) - made;
    assert!(after <= 1, "the one it had, and no other: {after}");
}

/// JS/AD-2: a file that cannot be opened is made anew.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_opened_is_made_anew() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Latarnia i umowa.");
    drop(world.built(None));
    let nobody = std::fs::Permissions::from_mode(0o000);
    std::fs::set_permissions(world.index_file(), nobody).expect("the mode");
    let asked = world.built(None);
    assert_eq!(asked.words("latarnia"), ["umowa.md"]);
}

#[test]
fn a_damaged_file_is_made_anew_at_the_start() {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Latarnia i umowa.");
    for damage in [
        &b"this is no database at all, and never was one........................"[..],
        b"",
        b"SQLite format 3\0 and then nothing that is",
    ] {
        std::fs::write(world.index_file(), damage).expect("the damage");
        let asked = world.built(None);
        assert_eq!(asked.words("latarnia"), ["umowa.md"]);
    }
    // Of another version.
    let db = rusqlite::Connection::open(world.index_file()).expect("the file");
    db.execute("UPDATE meta SET value = '0' WHERE key = 'version'", [])
        .expect("another version");
    drop(db);
    let read = world.bytes.asked().len();
    let asked = world.built(None);
    assert_eq!(asked.words("latarnia"), ["umowa.md"]);
    assert_eq!(world.bytes.asked().len(), read + 1);
}

#[test]
fn a_file_damaged_while_it_is_open_is_made_anew() {
    let world = World::new();
    for n in 0..300 {
        world.file(
            1_000 + n,
            ROOT,
            &format!("plik {n}.md"),
            format!("latarnia {n} ").repeat(60),
        );
    }
    let asked = world.built(None);
    assert_eq!(asked.words("latarnia").len(), 300);
    // Whatever is in the log goes to the file first, so the damage stays.
    let db = rusqlite::Connection::open(world.index_file()).expect("the file");
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("a checkpoint");
    drop(db);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(world.index_file())
        .expect("the file");
    let length = file.seek(SeekFrom::End(0)).expect("a length");
    file.seek(SeekFrom::Start(4096)).expect("past the header");
    let noise = vec![0xA5_u8; usize::try_from(length).expect("small") - 4096];
    file.write_all(&noise).expect("the damage");
    file.sync_all().expect("the damage");
    // A change makes the writer meet it, a question the reader.
    world.file(10, ROOT, "nowy.md", "Latarnia nowa.");
    let question = SearchQuestion {
        text: "latarnia".to_owned(),
        mode: GraphSearchMode::Words,
        most: 2_000,
    };
    until("all of it again", || {
        asked
            .0
            .rank(SERVER, DB, &question)
            .is_some_and(|ranking| ranking.ranked.len() == 301)
    });
    let mut header = [0_u8; 15];
    std::fs::File::open(world.index_file())
        .and_then(|mut file| file.read_exact(&mut header))
        .expect("a file");
    assert_eq!(&header, b"SQLite format 3");
}

/// What reads the texts and what embeds them are other people's code.
#[test]
fn a_panic_over_one_file_is_not_the_end() {
    struct Falls;
    impl Texts for Falls {
        fn read(&self, entry: &Entry) -> Read {
            assert!(!entry.name.starts_with("zły"), "this one");
            Read::of(b"tekst o latarni i jej strazniku".to_vec())
        }
    }
    impl Embedder for Falls {
        fn profile(&self) -> &str {
            "falls"
        }
        fn dimensions(&self) -> usize {
            2
        }
        fn query(&self, _: &str) -> Option<Vec<f32>> {
            panic!("a question")
        }
        fn passage(&self, _: &str) -> Option<Vec<f32>> {
            panic!("a passage")
        }
    }
    let world = World::new();
    world.file(10, ROOT, "dobry.md", "1");
    world.file(11, ROOT, "zły.md", "2");
    let mut domain = world.domain(Some(Arc::new(Falls)));
    domain.texts = Arc::new(Falls);
    let asked = Asked(Arc::new(Indexes::open(vec![domain])));
    Arc::clone(&asked.0).follow();
    asked.until_words("latarni", &["dobry.md"]);
    let began = Instant::now();
    assert_eq!(asked.hits(GraphSearchMode::Best, "latarni").len(), 1);
    assert!(
        began.elapsed() < Duration::from_millis(300),
        "a refusal is not waited for"
    );
    world.file(12, ROOT, "nowy.md", "3");
    until("it goes on", || asked.words("latarni").len() == 2);
}

#[test]
fn a_file_taken_away_while_it_is_open_is_made_anew() {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Latarnia i umowa.");
    let asked = world.built(None);
    for suffix in ["", "-wal", "-shm"] {
        let mut file = world.index_file().into_os_string();
        file.push(suffix);
        std::fs::remove_file(file).expect("removed");
    }
    asked.0.drives[0].readers.renew();
    let question = SearchQuestion {
        text: "latarnia".to_owned(),
        mode: GraphSearchMode::Words,
        most: 10,
    };
    until("it answers again", || {
        let ranking = asked.0.rank(SERVER, DB, &question);
        ranking.is_some_and(|ranking| ranking.ranked.len() == 1)
    });
    assert!(world.index_file().exists());
}

/// Changes that never pause do not keep a text that has come out.
#[test]
fn what_was_not_here_is_asked_for_while_the_drive_changes() {
    let world = World::new();
    let bytes = "Tekst o latarni.";
    world.write(vec![world.entry(
        10,
        ROOT,
        "daleki.md",
        "file",
        Some(bytes.as_bytes()),
    )]);
    let asked = world.follow(None);
    until("it is missed", || {
        asked.index().total == 1 && asked.index().words == GraphSearchState::Ready
    });
    world.hold(bytes.as_bytes());
    let began = Instant::now();
    let mut n = 100;
    while asked.words("latarni").is_empty() {
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "never asked for again"
        );
        world.file(n, ROOT, &format!("nowy {n}.md"), "nic");
        n += 1;
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The texts of [`a_build_to_kill`]: files on disk, each read slowly and
/// written down.
struct Slowly(PathBuf);

impl Texts for Slowly {
    fn read(&self, entry: &Entry) -> Read {
        std::thread::sleep(Duration::from_millis(5));
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join("asked"))
            .expect("a log");
        // In one write: a kill between two would leave half a line.
        log.write_all(format!("{}\n", entry.id).as_bytes())
            .expect("a line");

        Read::of(format!("latarnia {}", entry.name).into_bytes())
    }
}

fn asked_of(dir: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(dir.join("asked")).unwrap_or_default();
    log.lines().map(str::to_owned).collect()
}

fn slowly(dir: &Path, replica: Arc<dyn Replica>) -> Arc<Indexes> {
    let source = Source {
        database: DB.to_owned(),
        replica,
        actor: "ana".to_owned(),
        client: "ana.1".to_owned(),
    };
    Arc::new(Indexes::open(vec![Domain {
        server: SERVER.to_owned(),
        source,
        file: dir.join("tgdrive.sqlite.search"),
        texts: Arc::new(Slowly(dir.to_owned())),
        embedder: None,
    }]))
}

const TO_KILL: &str = "KEEPER_SEARCH_TO_KILL";

/// Not a test of its own: the process [`a_killed_build_goes_on`] kills.
#[test]
fn a_build_to_kill() {
    let Some(dir) = std::env::var_os(TO_KILL).map(PathBuf::from) else {
        return;
    };
    let indexes = slowly(&dir, replica(dir.join("tgdrive.sqlite")));
    Arc::clone(&indexes).follow();
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn a_killed_build_goes_on() {
    let world = World::new();
    let rows = (0..400)
        .map(|n| {
            let name = format!("plik {n}.md");
            world.entry(1_000 + n, ROOT, &name, "file", Some(name.as_bytes()))
        })
        .collect();
    world.write(rows);
    world.replica.close();
    world.replica.join();
    let dir = world.dir.path().to_owned();
    let mut child = Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", "tests::changes::a_build_to_kill", "--nocapture"])
        .env(TO_KILL, &dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("a process");
    until("it is in the middle", || asked_of(&dir).len() > 100);
    child.kill().expect("killed");
    child.wait().expect("dead");
    let before = asked_of(&dir).len();
    assert!(before < 400, "killed before it was done");

    let indexes = slowly(&dir, replica(dir.join("tgdrive.sqlite")));
    let asked = Asked(Arc::clone(&indexes));
    let held = asked.words("latarnia").len();
    assert!(held > 0, "it answers with what was read");
    indexes.follow();
    until("it is done", || asked.index().indexed == 400);
    assert_eq!(asked.words("latarnia").len(), 400);
    let after = asked_of(&dir).len() - before;
    assert_eq!(after, 400 - held, "what was held is not read again");
}
