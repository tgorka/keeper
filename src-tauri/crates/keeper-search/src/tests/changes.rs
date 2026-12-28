//! The index follows its drive by itself (E05-REQ-08), and outlives what
//! happens to it.

use std::io::{Read as _, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use keeper_graph_api::GraphSearchMode;
use keeper_testkit::FakeOpener;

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

/// Every so often (each fifth of a second here), whether something changes or
/// not, and not at the start.
#[test]
fn what_was_brought_for_it_and_is_needed_no_more_is_let_go_of() {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Latarnia i umowa.");
    let began = Instant::now();
    let _asked = world.built(None);
    let tidied = || world.bytes.tidied.load(Ordering::SeqCst);
    until("it is asked for again", || tidied() == 3);
    let (times, took) = (tidied(), began.elapsed());
    assert!(took >= Duration::from_millis(200) * u32::try_from(times).expect("few"));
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
    // No row speaks of it. What is left on the disk is another matter
    // ([`what_was_taken_back_is_not_left_on_the_disk`]).
    let db = rusqlite::Connection::open(world.index_file()).expect("the file");
    for table in [
        "things", "texts", "passages", "meanings", "folders", "words", "places", "headings",
    ] {
        let sql = format!("SELECT count(*) FROM {table}");
        let left: i64 = db.query_row(&sql, [], |row| row.get(0)).expect("a count");
        assert_eq!(left, 0, "{table}");
    }
}

/// A row that is gone may still lie in the file: in its empty pages, in its
/// log, and among the words FTS5 only marks as gone.
#[test]
fn what_was_taken_back_is_not_left_on_the_disk() {
    let world = World::new();
    for n in 0..40 {
        let text = format!("Numer {n}: TajneSlowo{n} zostaje między nami. ").repeat(20);
        world.file(100 + n, ROOT, &format!("n{n}.md"), text);
    }
    world.file(10, ROOT, "zostaje.md", "Ten zostaje.");
    let asked = world.built(None);
    let left = || {
        let mut found = 0;
        for suffix in ["", "-wal"] {
            let mut file = world.index_file().into_os_string();
            file.push(suffix);
            let bytes = std::fs::read(file).unwrap_or_default().to_ascii_lowercase();
            found += bytes
                .windows(10)
                .filter(|part| *part == b"tajneslowo")
                .count();
        }
        found
    };
    assert!(left() > 40);
    for n in 0..40 {
        world.delete("files_entries", 100 + n);
    }
    asked.until_words("zostaje", &["zostaje.md"]);
    until("nothing is left of them", || left() == 0);
    assert_eq!(asked.words("zostaje"), ["zostaje.md"]);
    // One stopped before it swept does so at the next start.
    world.file(11, ROOT, "drugi.md", "TajneSlowo jeszcze raz.");
    asked.until_words("tajneslowo", &["drugi.md"]);
    world.delete("files_entries", 11);
    asked.until_words("tajneslowo", &[]);
    drop(asked);
    let _asked = world.follow(None);
    until("nor of the last one", || left() == 0);
}

/// Only the rows of the drive and the graph are worth a pass: a talk writes
/// a row every second.
#[test]
fn a_look_tells_whose_rows_moved() {
    let world = World::new();
    world.folder(2, ROOT, "Dom");
    world.file(10, ROOT, "a.md", "jeden");
    world.file(11, ROOT, "b.md", "dwa");
    world.node(50, "Młyn", "", json!({}));
    world.node(51, "Wiatrak", "", json!({}));
    world.tag(60, "zabytek", 50);
    world.bind(10, 50);
    let asked = world.built(None);
    let look = || crate::write::look(&asked.0.drives[0], &|| Ok(())).expect("a look");
    let was = std::cell::RefCell::new(look());
    let moved = |what: &str, files: bool, graph: bool| {
        let now = look();
        let halves = now.moved(&was.replace(now.clone()));
        assert_eq!((halves.files, halves.graph), (files, graph), "{what}");
    };
    world.write(vec![row(
        "messages",
        json!({"id": "m-1", "session_id": "local.1", "page_key": "local.1/2026-10",
               "role": "person", "body": "hello", "created_at_ms": 1_792_000_000_000_i64,
               "author_actor": "", "author_client": ""}),
    )]);
    moved("a message", false, false);
    world.file(10, ROOT, "a.md", "zmieniony");
    moved("an edit", true, false);
    world.folder(2, ROOT, "Biuro");
    moved("a folder's name", true, false);
    world.delete("files_entries", 11);
    moved("a file that went", true, false);
    world.node(50, "Młyn wodny", "", json!({}));
    moved("a title", false, true);
    world.bind(10, 51);
    moved("a file's other node", false, true);
    world.tag(62, "atrakcja", 51);
    moved("a tag", false, true);
    world.delete("kg_node_tags", 63);
    moved("a tag that went", false, true);
    moved("nothing", false, false);
}

/// What changes is asked for soon; what was not here from the first is not
/// asked for again, however much else changes, until it is told to have come.
#[test]
fn what_is_missing_is_not_asked_for_with_every_change() {
    let world = World::new();
    let far = |n: u32| {
        let name = format!("daleki {n}.md");
        world.entry(1_000 + n, ROOT, &name, "file", Some(name.as_bytes()))
    };
    world.write((0..300).map(far).collect());
    let asked = world.follow(None);
    until("all are missed", || {
        asked.0.drives[0].progress().missing == 300
    });
    let (before, began) = (world.bytes.asked().len(), Instant::now());
    let mut n = 0;
    while began.elapsed() < Duration::from_secs(9) {
        world.file(100, ROOT, "zmienny.md", format!("wersja {n}"));
        n += 1;
        std::thread::sleep(Duration::from_millis(300));
    }
    let far_ones = world.bytes.asked().len() - before;
    assert!(far_ones <= 40, "{far_ones}");
    // The one that changed is asked for at once, and soon again.
    let bytes = "Nowa wersja o latarni.";
    world.write(vec![world.entry(
        1_000,
        ROOT,
        "daleki.md",
        "file",
        Some(bytes.as_bytes()),
    )]);
    until("it is asked for", || {
        world.bytes.asked().last() == Some(&id(1_000)) || asked.words("daleki").len() == 300
    });
    world.hold(bytes.as_bytes());
    let began = Instant::now();
    asked.until_words("latarni", &["daleki.md"]);
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
}

/// A batch that ran out of time does not make its rest ask without pause.
#[test]
fn what_there_was_no_time_for_waits_no_less() {
    let world = World::new();
    let far = |n: u32| {
        let name = format!("daleki {n}.md");
        world.entry(1_000 + n, ROOT, &name, "file", Some(name.as_bytes()))
    };
    let asked = world.built(None);
    world.write((0..100).map(far).collect());
    world.bytes.slow(Duration::from_millis(5));
    until("all are missed", || {
        asked.0.drives[0].progress().missing == 100
    });
    let before = world.bytes.asked().len();
    std::thread::sleep(Duration::from_secs(9));
    // After two seconds and after four more.
    let far_ones = world.bytes.asked().len() - before;
    assert!((100..=220).contains(&far_ones), "{far_ones}");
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
    world.bytes.tell(&[10, 99], None);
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
    let asked = world.follow(None);
    // SQLite may still open it once, through a file the last index had open:
    // then the first question finds it shut.
    let question = SearchQuestion {
        text: "latarnia".to_owned(),
        mode: GraphSearchMode::Words,
        nodes: false,
        nearest: Some(NEAREST),
        most: 10,
        until: None,
    };
    until("it answers", || {
        let ranking = asked.0.rank(SERVER, DB, &question);
        ranking.is_some_and(|ranking| ranking.ranked.len() == 1)
    });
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
        nodes: false,
        nearest: Some(NEAREST),
        most: 2_000,
        until: None,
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
        nodes: false,
        nearest: Some(NEAREST),
        most: 10,
        until: None,
    };
    until("it answers again", || {
        let ranking = asked.0.rank(SERVER, DB, &question);
        ranking.is_some_and(|ranking| ranking.ranked.len() == 1)
    });
    assert!(world.index_file().exists());
}

/// A text that is lent answers, by its words and its meaning, only while its
/// lease runs, though nobody told the index that it ended; its name does all
/// the while. What is on this device anyway is bound to nothing.
#[test]
fn a_text_that_is_lent_answers_no_longer_than_its_lease() {
    let world = World::new();
    let text = "Tajemnica o latarni i o statku: morze stoi w tym tekście.";
    world.file(10, ROOT, "umowa.md", text);
    world.file(11, ROOT, "latarnia.md", "Ten o latarni jest tutaj.");
    world.node(50, "Budowla", "", json!({}));
    world.bind(10, 50);
    world.bytes.answer(&id(10), Read::Lent(text.to_owned()));
    let day = Duration::from_secs(24 * 60 * 60);
    world.bytes.tell(&[], Some(Lease::Runs(day)));
    let ideas: Arc<dyn Embedder> = Ideas::new("ideas-1");
    let asked = world.built(Some(Arc::clone(&ideas)));
    let meant = |asked: &Asked| titles(&asked.hits(GraphSearchMode::Meaning, "a ship"));
    assert_eq!(asked.words("tajemnica"), ["Budowla"]);
    assert_eq!(meant(&asked), ["Budowla"]);

    // It is not told: a question asks. And while it is only being renewed the
    // text is kept, silent.
    *world.bytes.lease.lock().expect("lease") = Some(Lease::Renewing);
    assert_eq!(asked.words("tajemnica"), [""; 0]);
    assert_eq!(meant(&asked), [""; 0]);
    assert_eq!(asked.words("latarni"), ["latarnia.md"]);
    assert_eq!(asked.words("umowa"), ["Budowla"], "its name");
    assert_eq!(asked.words("umowa -tajemnica"), ["Budowla"], "not a word");
    let index = asked.index();
    assert_eq!((index.indexed, index.total), (1, 2));
    assert_eq!(index.words, GraphSearchState::Building);
    let read = world.bytes.asked().len();
    world.bytes.tell(&[11], Some(Lease::Renewing));
    std::thread::sleep(Duration::from_millis(300));
    world.bytes.tell(&[], Some(Lease::Runs(day)));
    world.bytes.lend(&[(10, text)]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(asked.words("tajemnica"), ["Budowla"]);
    assert_eq!(asked.words("umowa -tajemnica"), [""; 0]);
    assert_eq!(world.bytes.asked().len(), read, "nothing was read again");

    // The same of an index that is opened, not kept.
    let other = Indexes::open_existing(vec![world.domain(Some(Arc::clone(&ideas)))]);
    let other = Asked(Arc::new(other));
    assert_eq!(other.words("tajemnica"), ["Budowla"]);
    *world.bytes.lease.lock().expect("lease") = Some(Lease::Over);
    assert_eq!(other.words("tajemnica"), [""; 0]);
    assert_eq!(asked.words("tajemnica"), [""; 0]);
    drop(other);

    // Over for ten minutes, it goes, from the disk as well.
    world.bytes.answer(&id(10), Read::NotHere);
    world.bytes.tell(&[], Some(Lease::Over));
    until("it is seen", || {
        world.bytes.news.lock().expect("news").0.is_none()
    });
    std::thread::sleep(Duration::from_millis(100));
    asked.0.drives[0].clock.skip(Duration::from_secs(10 * 60));
    world.bytes.tell(&[], None);
    until("it is missed", || asked.0.drives[0].progress().missing == 1);
    let left = || {
        ["", "-wal"].iter().any(|suffix| {
            let mut file = world.index_file().into_os_string();
            file.push(suffix);
            let bytes = std::fs::read(file).unwrap_or_default();
            let bytes = bytes.to_ascii_lowercase();
            bytes.windows(9).any(|part| part == b"tajemnica")
        })
    };
    until("nothing is left of it", || !left());
    assert_eq!(asked.words("umowa"), ["Budowla"]);

    // It is lent again, and told; and then it is here to stay.
    let read = |lent: bool| match lent {
        true => Read::Lent(text.to_owned()),
        false => Read::Text(text.to_owned()),
    };
    world.bytes.answer(&id(10), read(true));
    world.bytes.tell(&[10], Some(Lease::Runs(day)));
    asked.until_words("tajemnica", &["Budowla"]);
    world.bytes.answer(&id(10), read(false));
    world.bytes.tell(&[10], Some(Lease::Over));
    asked.until_words("tajemnica", &["Budowla"]);
    assert_eq!(asked.0.drives[0].progress().lent, 0);
}

/// A lease that is over is over at once for who asks, and for the text only
/// after ten minutes: a renewal that breaks off is made up for before, and
/// thousands of texts would be deleted and written again. Tries that come to
/// nothing do not make it longer, and a device that is refused has none left.
#[test]
fn a_text_outlasts_a_renewal_that_broke_off_in_silence() {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Tajemnica.");
    let text = Read::Lent("Tajemnica.".to_owned());
    world.bytes.answer(&id(10), text);
    let day = Lease::Runs(Duration::from_secs(24 * 60 * 60));
    world.bytes.tell(&[], Some(day));
    let asked = world.built(None);
    let drive = Arc::clone(&asked.0.drives[0]);
    let tell = |lease: Lease| {
        world.bytes.tell(&[], Some(lease));
        until("it is seen", || {
            world.bytes.news.lock().expect("news").0.is_none()
        });
        std::thread::sleep(Duration::from_millis(100));
    };
    let read = world.bytes.asked().len();
    tell(Lease::Over);
    assert_eq!(asked.words("tajemnica"), [""; 0], "silent at once");
    drive.clock.skip(Duration::from_secs(9 * 60));
    tell(Lease::Renewing);
    tell(Lease::Over);
    assert_eq!(drive.progress().lent, 1, "kept");
    tell(day);
    assert_eq!(asked.words("tajemnica"), ["umowa.md"]);
    assert_eq!(world.bytes.asked().len(), read, "it was not read again");

    // Again, and no renewal comes: counted anew, once.
    world.bytes.answer(&id(10), Read::NotHere);
    tell(Lease::Over);
    drive.clock.skip(Duration::from_secs(9 * 60));
    tell(Lease::Renewing);
    tell(Lease::Over);
    assert_eq!(drive.progress().lent, 1);
    drive.clock.skip(Duration::from_secs(60));
    tell(Lease::Over);
    until("it goes", || drive.progress().missing == 1);
    assert_eq!(drive.progress().lent, 0);
}

/// The server refused this device: what was lent goes at once.
#[test]
fn a_refused_device_keeps_nothing_that_was_lent() {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Tajemnica.");
    world.file(11, ROOT, "list.md", "Zostaje.");
    let text = Read::Lent("Tajemnica.".to_owned());
    world.bytes.answer(&id(10), text);
    let day = Lease::Runs(Duration::from_secs(24 * 60 * 60));
    world.bytes.tell(&[], Some(day));
    let asked = world.built(None);
    assert_eq!(asked.0.drives[0].progress().lent, 1);
    drop(asked);
    let opener = FakeOpener::default();
    let spec = ReplicaSpec {
        database: DB.to_owned(),
        path: world.dir.path().join("fake"),
        client_id: None,
        link: None,
        units: Vec::new(),
        watch_presence: None,
    };
    let mut domain = world.domain(None);
    domain.source.replica = keeper_ports::Opener::open(&opener, spec).expect("a replica");
    let refused = opener.all().pop().expect("the one opened");
    refused.set(keeper_ports::LinkState::Refused);
    let indexes = Arc::new(Indexes::open(vec![domain]));
    Arc::clone(&indexes).follow();
    let count = |sql: &str| -> u32 {
        let db = rusqlite::Connection::open(world.index_file()).expect("the index");
        db.query_row(sql, [], |row| row.get(0)).expect("a count")
    };
    until("it goes", || {
        count("SELECT count(*) FROM texts WHERE lent <> 0") == 0
    });
    assert_eq!(count("SELECT count(*) FROM passages"), 1, "the other stays");
}

/// What is lent may be taken back while the lease runs: the text goes then. And
/// a text whose bytes came to this device is bound to no lease from then on.
#[test]
fn a_text_that_is_lent_no_more_goes_and_one_that_came_stays() {
    let world = World::new();
    let lent = |n: u32, text: &str| {
        world.file(n, ROOT, &format!("plik {n}.md"), text);
        world.bytes.answer(&id(n), Read::Lent(text.to_owned()));
    };
    for (n, text) in [(10, "Pierwsza tajemnica."), (11, "Druga tajemnica.")] {
        lent(n, text);
    }
    lent(12, "Trzecia tajemnica.");
    let day = Lease::Runs(Duration::from_secs(24 * 60 * 60));
    world.bytes.tell(&[], Some(day));
    let asked = world.built(None);
    assert_eq!(asked.words("tajemnica").len(), 3);
    // The first is lent no more, the second of other bytes alone.
    world.bytes.answer(&id(10), Read::NotHere);
    world.bytes.answer(&id(11), Read::NotHere);
    world
        .bytes
        .lend(&[(11, "Druga."), (12, "Trzecia tajemnica.")]);
    asked.until_words("tajemnica", &["plik 12.md"]);
    // They go first, and are asked for again then.
    until("they are missed", || {
        asked.0.drives[0].progress().missing == 2
    });

    let text = Read::Text("Trzecia tajemnica.".to_owned());
    world.bytes.answer(&id(12), text);
    world.bytes.tell(&[12], None);
    until("it is here", || asked.0.drives[0].progress().lent == 0);
    *world.bytes.lease.lock().expect("lease") = Some(Lease::Over);
    assert_eq!(asked.words("tajemnica"), ["plik 12.md"]);
}

/// What may be here in a moment is asked for again in a moment, in the middle
/// of a build too, though nobody tells that it came.
#[test]
fn what_is_not_here_yet_is_asked_for_again_soon() {
    let world = World::new();
    world.file(10, ROOT, "zaraz.md", "Tekst o latarni.");
    world.bytes.answer(&id(10), Read::NotYet);
    let asked = world.built(None);
    let text = Read::Text("Tekst o latarni.".to_owned());
    world.bytes.answer(&id(10), text);
    asked.until_words("latarni", &["zaraz.md"]);
}

/// The files that are told of are looked up one by one, not all the missing for
/// each of them: a drive has tens of thousands that are missing.
#[test]
fn what_came_is_found_by_itself() {
    let world = World::new();
    drop(world.built(None));
    let db = rusqlite::Connection::open(world.index_file()).expect("the index");
    let plan = format!("EXPLAIN QUERY PLAN {}", crate::write::MISSING_OF);
    let mut plan = db.prepare(&plan).expect("a plan");
    let steps = plan.query_map(["{}", "3"], |row| row.get::<_, String>(3));
    let steps: Vec<String> = steps
        .expect("steps")
        .map(|step| step.expect("text"))
        .collect();
    assert!(steps[0].starts_with("SCAN e "), "{steps:?}");
    assert!(steps[1].starts_with("SEARCH t "), "{steps:?}");
    assert!(steps[2].starts_with("SEARCH x "), "{steps:?}");
}

/// The owner of a replica that is let go may delete the index with it: its
/// writer ends and makes no other.
#[test]
fn an_index_deleted_with_its_domain_is_not_made_anew() {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Tekst o latarni.");
    let asked = world.built(None);
    for suffix in ["", "-wal", "-shm"] {
        let mut file = world.index_file().into_os_string();
        file.push(suffix);
        drop(std::fs::remove_file(file));
    }
    // A question found it damaged, and then the replica is let go: the writer
    // wakes to both.
    let met = Trouble::Damaged(rusqlite::Error::InvalidQuery);
    *asked.0.drives[0].met.lock().expect("met") = Some(met);
    world.replica.close();
    world.replica.join();
    let question = SearchQuestion {
        text: "latarni".to_owned(),
        mode: GraphSearchMode::Words,
        nodes: false,
        most: 10,
        nearest: None,
        until: None,
    };
    assert!(asked.0.rank(SERVER, DB, &question).is_none());
    std::thread::sleep(Duration::from_millis(500));
    assert!(!world.index_file().exists());
    // Nor by one who opens it late.
    drop(asked);
    drop(world.follow(None));
    assert!(!world.index_file().exists());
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
    world.bytes.tell(&[10], None);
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

/// The processor's time of the writers' threads.
#[cfg(target_os = "linux")]
fn writers() -> Duration {
    let read = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
    let tasks = std::fs::read_dir("/proc/self/task").expect("the threads");
    let times = tasks.flatten().filter_map(|task| {
        let name = read(task.path().join("comm"));
        let times = read(task.path().join("schedstat"));
        (name.trim() == "keeper-search").then(|| times.split(' ').next()?.parse::<u64>().ok())?
    });
    Duration::from_nanos(times.sum())
}

/// Nothing to do is nothing done, whatever it waits for.
#[cfg(target_os = "linux")]
#[test]
fn a_writer_with_nothing_to_do_rests() {
    let world = World::new();
    world.file(10, ROOT, "a.md", "Kilka słów, które coś znaczą.");
    world.write(vec![world.entry(11, ROOT, "b.md", "file", Some(b"far"))]);
    let idle = |what: &str| {
        // Past the first of every rest it takes.
        std::thread::sleep(Duration::from_millis(2_500));
        let before = writers();
        std::thread::sleep(Duration::from_millis(2_000));
        let took = writers() - before;
        assert!(took < Duration::from_millis(200), "{what}: {took:?}");
    };
    let asked = world.follow(None);
    asked.until_words("znacza", &["a.md"]);
    idle("without a model");
    drop(asked);
    let ideas = Ideas::new("ideas-1");
    ideas.slow(Duration::from_secs(3_600));
    let asked = world.follow(Some(ideas));
    asked.until_words("znacza", &["a.md"]);
    idle("with one that hangs");
    world.delete("files_entries", 11);
    asked.until_words("\"b md\"", &[]);
    idle("after a sweep it waits for");
    drop(asked);
    let ideas = Ideas::new("ideas-2");
    let asked = world.built(Some(ideas));
    idle("with one that has made all");
    drop(asked);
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
        default: None,
        is_default_away: false,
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
