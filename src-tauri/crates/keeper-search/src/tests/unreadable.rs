//! An index that is there and cannot be read: whose it is to say what becomes
//! of it, and what the person who asks is told ([`Unreadable`]).

use std::collections::BTreeMap;

use rusqlite::Connection;
use sha2::{Digest, Sha256};

use super::*;

const REFUSED: &str =
    "The search index of tgdrive cannot be opened on this device, so only names are searched.";
const DAMAGED: &str = "The search index of tgdrive is damaged, so only names are searched.";

fn one_note() -> World {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Latarnia i umowa.");
    world
}

fn side(world: &World, suffix: &str) -> PathBuf {
    let mut file = world.index_file().into_os_string();
    file.push(suffix);
    file.into()
}

/// The digest of every file of the index, by its name.
fn digests(world: &World) -> BTreeMap<String, Vec<u8>> {
    let name = world.index_file();
    let name = name.file_name().expect("a name").to_string_lossy();
    let files = std::fs::read_dir(world.dir.path()).expect("the directory");
    files
        .map(|file| file.expect("a file"))
        .filter_map(|file| {
            let of = file.file_name().to_string_lossy().into_owned();
            let bytes = of.starts_with(&*name).then(|| std::fs::read(file.path()))?;
            Some((of, Sha256::digest(bytes.expect("bytes")).to_vec()))
        })
        .collect()
}

fn opened_as(world: &World, unreadable: Unreadable) -> Arc<Indexes> {
    Arc::new(Indexes::open_as(vec![world.domain(None)], unreadable))
}

fn finds(indexes: &Indexes, text: &str) -> Option<usize> {
    let question = SearchQuestion {
        text: text.to_owned(),
        mode: GraphSearchMode::Words,
        nodes: false,
        nearest: Some(NEAREST),
        most: 2_000,
        until: None,
    };
    let ranking = indexes.rank(SERVER, DB, &question)?;
    Some(ranking.ranked.len())
}

fn problem(indexes: &Indexes) -> Option<String> {
    indexes.problem(SERVER, DB)
}

fn noise(length: usize) -> Vec<u8> {
    let mut chance = 0x9E37_79B9_7F4A_7C15_u64;
    let mut byte = || {
        chance ^= chance << 13;
        chance ^= chance >> 7;
        chance ^= chance << 17;
        chance.to_le_bytes()[3]
    };
    (0..length).map(|_| byte()).collect()
}

/// An index as a process that was killed leaves it: its last words are in the
/// log alone. The bytes of the file, of the log and of what is shared of it.
fn killed(world: &World) -> [(&'static str, Vec<u8>); 3] {
    let asked = world.built(None);
    let files = ["", "-wal", "-shm"].map(|suffix| {
        let bytes = std::fs::read(side(world, suffix)).expect("a file");
        (suffix, bytes)
    });
    drop(asked);
    let has = |bytes: &[u8]| bytes.windows(8).any(|part| part == b"Latarnia");
    assert!(!has(&files[0].1) && has(&files[1].1), "in the log alone");
    files
}

/// Whatever is there that is no index stays to the byte, with the log beside
/// it, and nothing is made beside it; the person is told.
#[test]
fn what_cannot_be_opened_stays_where_it_is_to() {
    let mut header = b"Some other format 1\0".to_vec();
    header.extend(noise(20_000));
    let mut cut = b"SQLite format 3\0".to_vec();
    cut.extend(noise(20_000));
    for (what, bytes) in [("noise", noise(20_000)), ("foreign", header), ("cut", cut)] {
        for with_log in [false, true] {
            let world = one_note();
            if with_log {
                for (suffix, bytes) in killed(&world) {
                    std::fs::write(side(&world, suffix), bytes).expect("as it was");
                }
            }
            std::fs::write(world.index_file(), &bytes).expect("the file");
            let before = digests(&world);
            assert_eq!(before.len(), if with_log { 3 } else { 1 });

            let indexes = opened_as(&world, Unreadable::Stays);
            assert_eq!(problem(&indexes).as_deref(), Some(REFUSED), "{what}");
            Arc::clone(&indexes).follow();
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(finds(&indexes, "latarnia"), None);
            assert_eq!(problem(&indexes).as_deref(), Some(REFUSED), "{what}");
            drop(indexes);
            // Nor by one who only asks.
            let beside = Indexes::open_existing(vec![world.domain(None)]);
            assert_eq!(finds(&beside, "latarnia"), None);
            assert_eq!(problem(&beside).as_deref(), Some(REFUSED), "{what}");
            drop(beside);
            assert_eq!(digests(&world), before, "{what}, a log: {with_log}");

            // On a device that keeps its data plain it is made anew.
            let asked = world.built(None);
            assert_eq!(asked.words("latarnia"), ["umowa.md"]);
            assert_eq!(asked.index().problem, None);
        }
    }
}

/// The look before the opening does not see the log; the opening does.
#[test]
fn what_is_in_the_log_alone_is_found() {
    let world = one_note();
    for (suffix, bytes) in killed(&world) {
        if suffix != "-shm" {
            std::fs::write(side(&world, suffix), bytes).expect("as it was");
        }
    }
    let read = world.bytes.asked().len();
    // Not followed, so nothing is read anew.
    let indexes = opened_as(&world, Unreadable::Stays);
    assert_eq!(finds(&indexes, "latarnia"), Some(1));
    assert_eq!(problem(&indexes), None);
    assert_eq!(world.bytes.asked().len(), read);
}

/// Its name may hold anything a file's may.
#[test]
fn the_name_of_the_file_does_not_matter() {
    let world = one_note();
    let mut domain = world.domain(None);
    domain.file = world.dir.path().join("100% ?immutable=0&#ą.search");
    let file = domain.file.clone();
    std::fs::write(&file, noise(5_000)).expect("the file");
    let indexes = Indexes::open_as(vec![domain], Unreadable::Stays);
    assert_eq!(problem(&indexes).as_deref(), Some(REFUSED));
    assert_eq!(std::fs::read(&file).expect("the file"), noise(5_000));
}

#[test]
fn an_empty_file_is_damaged_and_stays_empty() {
    let world = one_note();
    std::fs::write(world.index_file(), b"").expect("the file");
    let indexes = opened_as(&world, Unreadable::Stays);
    Arc::clone(&indexes).follow();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(problem(&indexes).as_deref(), Some(DAMAGED));
    let before = digests(&world);
    assert_eq!(before.len(), 1);
    assert_eq!(std::fs::read(world.index_file()).expect("the file"), b"");
}

/// None there, or one of another version: that is no failure, and it is made.
#[test]
fn an_index_of_another_version_is_made_anew_all_the_same() {
    let world = one_note();
    let built = || {
        let indexes = opened_as(&world, Unreadable::Stays);
        Arc::clone(&indexes).follow();
        until("it is built", || finds(&indexes, "latarnia") == Some(1));
        assert_eq!(problem(&indexes), None);
    };
    built();
    let db = Connection::open(world.index_file()).expect("the file");
    db.execute("UPDATE meta SET value = '0' WHERE key = 'version'", [])
        .expect("another version");
    drop(db);
    let read = world.bytes.asked().len();
    built();
    assert_eq!(world.bytes.asked().len(), read + 1);
}

/// A connection that is not let in says nothing of the file, whoever holds it.
/// Once it is let in the index goes on as it was.
#[test]
fn one_that_may_not_be_read_is_never_made_anew() {
    for unreadable in [Unreadable::MadeAnew, Unreadable::Stays] {
        let world = one_note();
        for (suffix, bytes) in killed(&world) {
            std::fs::write(side(&world, suffix), bytes).expect("as it was");
        }
        let (read, before) = (world.bytes.asked().len(), digests(&world));
        let shut = shut(&world.index_file());
        let indexes = opened_as(&world, unreadable);
        assert_eq!(problem(&indexes).as_deref(), Some(REFUSED));
        Arc::clone(&indexes).follow();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(finds(&indexes, "latarnia"), None);
        if unreadable == Unreadable::Stays {
            assert_eq!(digests(&world), before);
        }
        shut.store(false, Ordering::SeqCst);
        until("it is tried again", || {
            finds(&indexes, "latarnia") == Some(1)
        });
        until("nothing is said", || problem(&indexes).is_none());

        // Shut while it is open: a question meets it, and the writer sees to it.
        shut.store(true, Ordering::SeqCst);
        until("it is met", || {
            // Not what is held ready for a question.
            indexes.drives[0].readers.renew();
            finds(&indexes, "latarnia").is_none() && problem(&indexes).is_some()
        });
        assert_eq!(problem(&indexes).as_deref(), Some(REFUSED));
        shut.store(false, Ordering::SeqCst);
        until("and again", || finds(&indexes, "latarnia") == Some(1));
        assert_eq!(world.bytes.asked().len(), read, "nothing was read anew");
    }
}

/// Damage deep in the file, which only a question meets: the file stays until
/// somebody says that it goes, and then a new one stands in its place alone.
#[test]
fn damage_met_by_a_question_ends_where_all_damage_does() {
    let world = World::new();
    for n in 0..300 {
        let text = format!("latarnia {n} ").repeat(60);
        world.file(1_000 + n, ROOT, &format!("plik {n}.md"), text);
    }
    drop(world.built(None));
    // Nobody writes yet, so only a question can meet it.
    let indexes = opened_as(&world, Unreadable::Stays);
    assert_eq!(finds(&indexes, "latarnia"), Some(300));
    let db = Connection::open(world.index_file()).expect("the file");
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("a checkpoint");
    drop(db);
    let mut bytes = std::fs::read(world.index_file()).expect("the file");
    bytes[4096..].fill(0xA5);
    // Over the same file: it is open.
    std::fs::write(world.index_file(), &bytes).expect("the damage");
    indexes.drives[0].readers.renew();
    assert_eq!(finds(&indexes, "latarnia"), None);
    let met = || {
        let met = indexes.drives[0].met.lock().expect("met");
        matches!(*met, Some(Trouble::Damaged(_)))
    };
    assert!(met(), "it is left to the writer");
    Arc::clone(&indexes).follow();
    until("it is let go", || {
        problem(&indexes).as_deref() == Some(DAMAGED)
    });
    // A change of the drive, and time, do not bring it back.
    world.file(10, ROOT, "nowy.md", "Latarnia nowa.");
    std::thread::sleep(Duration::from_millis(2_500));
    assert_eq!(finds(&indexes, "latarnia"), None);
    assert_eq!(problem(&indexes).as_deref(), Some(DAMAGED));
    let left = std::fs::read(world.index_file()).expect("the file");
    assert!(left == bytes, "it stays to the byte");

    let watched = Watched::new();
    assert!(!indexes.make_anew(SERVER, "another"));
    assert!(indexes.make_anew(SERVER, DB));
    until("all of it again", || {
        finds(&indexes, "latarnia") == Some(301)
    });
    assert_eq!(problem(&indexes), None);
    assert_eq!(watched.seen(), [""; 0]);
    let files: Vec<String> = digests(&world).into_keys().collect();
    assert!(
        !files.iter().any(|file| file.contains("aside")),
        "{files:?}"
    );
}

/// Where no new one can be made the old one is put back, its log too.
#[test]
fn one_put_aside_comes_back_when_no_other_can_be_made() {
    let world = one_note();
    for (suffix, bytes) in killed(&world) {
        std::fs::write(side(&world, suffix), bytes).expect("as it was");
    }
    let before = digests(&world);
    let shut = shut(&world.index_file());
    let file = IndexFile::new(world.index_file(), Unreadable::Stays);
    assert!(matches!(file.anew(), Err(Trouble::Refused(_))));
    assert_eq!(digests(&world), before);
    shut.store(false, Ordering::SeqCst);
    let db = file.anew().expect("a new one");
    let things = "SELECT count(*) FROM things";
    let things = db.query_row(things, [], |row| row.get::<_, i64>(0));
    assert_eq!(things.expect("a count"), 0);
    assert!(!digests(&world).keys().any(|file| file.contains("aside")));
}

/// A failure that lasts is told, one that passes is not.
#[test]
fn an_index_that_cannot_be_kept_up_to_date_says_so() {
    let world = one_note();
    let asked = world.built(None);
    let other = Connection::open(world.index_file()).expect("the file");
    // Every write of the writer's fails from now on.
    other
        .execute_batch(
            "CREATE TRIGGER full BEFORE INSERT ON texts
             BEGIN SELECT RAISE(ABORT, 'no room'); END;",
        )
        .expect("a trigger");
    world.file(11, ROOT, "nowy.md", "Wiatrak.");
    std::thread::sleep(Duration::from_millis(1_500));
    assert_eq!(asked.index().problem, None, "not at once");
    until("it is told", || asked.index().problem.is_some());
    assert_eq!(
        asked.index().problem.as_deref(),
        Some(
            "The search index of tgdrive cannot be kept up to date, \
             so what changed lately may not be found."
        )
    );
    assert_eq!(asked.words("latarnia"), ["umowa.md"], "it answers still");
    other.execute_batch("DROP TRIGGER full").expect("room");
    asked.until_words("wiatrak", &["nowy.md"]);
    until("nothing is said", || asked.index().problem.is_none());
}

/// No connection has SQLite put anything into a file of its own, not even one
/// that only asks.
#[test]
fn nothing_is_put_into_other_files_while_it_is_filled_and_asked() {
    let world = World::new();
    let watched = Watched::new();
    let asked = world.follow(None);
    for n in 0..400 {
        let text = format!("latarnia {n} morze ").repeat(200);
        world.file(1_000 + n, ROOT, &format!("plik {n}.md"), text);
    }
    until("all of it", || asked.words("latarnia").len() == 400);
    let of = |db: &Connection| -> i64 {
        db.query_row("PRAGMA temp_store", [], |row| row.get(0))
            .expect("where")
    };
    assert_eq!(of(&world.opened()), 2);
    let drive = &asked.0.drives[0];
    let readers = drive.readers.with(|db, _| Ok(of(db))).expect("a reader");
    assert_eq!(readers, 2);
    assert_eq!(watched.seen(), [""; 0]);
}

/// What the tests above rest on: a file SQLite makes for itself is seen.
#[cfg(target_os = "linux")]
#[test]
fn the_watch_sees_a_file_of_sqlites_own() {
    let world = World::new();
    let db = world.opened();
    db.execute_batch(
        "PRAGMA temp_store = FILE;
         WITH RECURSIVE n (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM n WHERE n < 20000)
         INSERT INTO passages SELECT n, '', hex(randomblob(500)) FROM n;",
    )
    .expect("much");
    let watched = Watched::new();
    db.execute_batch("VACUUM").expect("written anew");
    assert_ne!(watched.seen(), [""; 0]);
}

/// Some builds of SQLite tell the size of a page in words.
#[test]
fn a_number_is_read_however_it_is_told() {
    let db = Connection::open_in_memory().expect("a database");
    let told = |sql: &str| db.query_row(sql, [], crate::store::whole);
    assert_eq!(told("SELECT 4096").expect("a number"), 4096);
    assert_eq!(told("SELECT '4096'").expect("in words"), 4096);
    assert!(told("SELECT 'many'").is_err());
    assert!(told("SELECT NULL").is_err());
}
