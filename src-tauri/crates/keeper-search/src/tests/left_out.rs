//! What a drive leaves out of its search (E02-REQ-22 to -24).

use std::path::Path;

use keeper_graph_api::GraphSearchMode;
use keeper_ports::Unit;
use keeper_testkit::hub::Hub;
use rusqlite::Connection;

use super::meanings::Ideas;
use super::*;

/// A text about a deposit, found by `word` and by what it means.
fn text(word: &str) -> String {
    format!("Kaucja: zwrot następuje w ciągu miesiąca, mówi {word}.")
}

const EXCLUDED: &str = "version = 1\n[words]\nexclude = [\"files/scans\"]\n\
     [meaning]\nexclude = [\"files/code\"]\n";

/// A drive with a file of every kind of place, each with a word of its own.
fn drive() -> World {
    let world = World::new();
    for (n, parent, name) in [
        (2, ROOT, "temp"),
        (3, 2, "worktrees"),
        (4, ROOT, "99-temp"),
        (5, ROOT, "files"),
        (6, 5, "scans"),
        (7, 6, "2026"),
        (8, 5, "code"),
        (9, ROOT, "wiki"),
    ] {
        world.folder(n, parent, name);
    }
    for (n, parent, name, word) in [
        (20, 2, "a.md", "bocian"),
        (21, 3, "b.md", "czajka"),
        (22, 4, "c.md", "dudek"),
        (23, 7, "d.md", "gawron"),
        (24, 8, "e.md", "kruk"),
        (25, 9, "f.md", "sowa"),
    ] {
        world.file(n, parent, name, text(word));
    }
    world
}

/// The names of what means a deposit.
fn meant(asked: &Asked) -> Vec<String> {
    let mut names = titles(&asked.hits(GraphSearchMode::Meaning, "deposit"));
    names.sort();
    names
}

/// Waits until just `names` are found by the word `word`, in whatever order.
fn until_said(asked: &Asked, word: &str, names: &[&str]) {
    until(&format!("{names:?} are found by {word}"), || {
        let mut found = asked.words(word);
        found.sort();
        found == names
    });
}

/// Waits until just `names` mean a deposit.
fn until_meant(asked: &Asked, names: &[&str]) {
    until(&format!("{names:?} are found by meaning"), || {
        meant(asked) == names
    });
}

/// What of the file at `path` answers to `sql`.
fn count(path: &Path, sql: &str) -> i64 {
    let db = Connection::open(path).expect("the file");
    db.query_row(sql, [], |row| row.get(0)).expect("a count")
}

/// How often `word` stands in the index's file and its log.
fn on_disk(world: &World, word: &[u8]) -> usize {
    let mut found = 0;
    for suffix in ["", "-wal"] {
        let mut file = world.index_file().into_os_string();
        file.push(suffix);
        let bytes = std::fs::read(file).unwrap_or_default().to_ascii_lowercase();
        let parts = bytes.windows(word.len());
        found += parts.filter(|part| *part == word).count();
    }
    found
}

/// Every row of the drive's files.
fn files_of(world: &World) -> String {
    let rows = world
        .replica
        .query("SELECT * FROM files_entries ORDER BY id", &[]);
    json!(rows.expect("rows")).to_string()
}

/// The story's own check: a file in `temp` and one in an excluded folder are
/// found by neither words nor meaning, one excluded from meaning alone is still
/// found by its words, and including them again brings them back.
#[test]
fn what_is_left_out_is_not_found_and_comes_back() {
    let world = drive();
    world.rules(EXCLUDED);
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(Arc::clone(&ideas) as Arc<dyn Embedder>));
    for gone in ["bocian", "czajka", "dudek", "gawron"] {
        assert!(asked.words(gone).is_empty(), "{gone}");
    }
    assert_eq!(asked.words("kruk"), ["e.md"], "by its words alone");
    assert_eq!(asked.words("sowa"), ["f.md"]);
    assert_eq!(meant(&asked), ["f.md"]);
    // The name of a file in an excluded folder still is; `temp` has not even that.
    assert_eq!(asked.words("d"), ["d.md"]);
    assert!(asked.words("a").is_empty() && asked.words("b").is_empty());
    let given = ideas.given();
    assert_eq!(
        given.len(),
        1,
        "no other text was given to the model: {given:?}"
    );
    let mut read = world.bytes.asked();
    read.sort();
    read.dedup();
    assert_eq!(read, [id(24), id(25)], "nor read at all");
    assert_eq!((asked.index().indexed, asked.index().total), (2, 2));

    world.rules("version = 1\n");
    asked.until_words("gawron", &["d.md"]);
    until_meant(&asked, &["d.md", "e.md", "f.md"]);
    // No document puts `temp` in.
    world.rules("version = 1\n[words]\nexclude = []\n[meaning]\nexclude = []\n");
    world.file(26, 9, "g.md", text("wilga"));
    asked.until_words("wilga", &["g.md"]);
    for gone in ["bocian", "czajka", "dudek"] {
        assert!(asked.words(gone).is_empty(), "{gone}");
    }
}

/// Epic 2 Story 2.1 (AD-10, INV-1): a voices bank is never indexed — neither its
/// names, its words, its meaning, nor nodes bound to the bank root or its files —
/// even with empty `drive/search.toml`, while a drive root holding `people/` and
/// `clips/` directly and an ordinary `people/` folder without bank siblings stay
/// searchable. Turning a plain folder into a bank purges what was already indexed.
#[test]
fn voices_bank_is_never_indexed_while_plain_people_folder_is() {
    let world = World::new();
    for (n, parent, name) in [
        // 1) Standard `70-comms/voices/{people,clips,embeddings}` bank
        (2, ROOT, "70-comms"),
        (3, 2, "voices"),
        (4, 3, "people"),
        (5, 3, "clips"),
        (6, 5, "01PERSON"),
        (7, 3, "embeddings"),
        // 2) Custom-named mixed-case bank identified by `People` + `Tombstones`
        (8, ROOT, "Biometrics"),
        (9, 8, "People"),
        (10, 8, "Tombstones"),
        // 3) Brand-new mixed-case `VOICES` folder with only `People` so far
        (11, ROOT, "VOICES"),
        (12, 11, "People"),
        // 4) Drive root itself holds `people/` and `clips/` directly: drive root is NOT a bank,
        //    so ordinary top-level `people/` remains searchable.
        (13, ROOT, "people"),
        (14, ROOT, "clips"),
        // 5) Folder that starts plain (`people/` alone) and later gains `clips/`.
        (15, ROOT, "later"),
        (16, 15, "people"),
    ] {
        world.folder(n, parent, name);
    }
    for (n, parent, name, word) in [
        (20, 4, "person1.md", "szpak"),
        (21, 6, "clip1.md", "gil"),
        (22, 7, "emb1.md", "drozd"),
        (23, 9, "bio1.md", "kos"),
        (24, 12, "fresh1.md", "pliszka"),
        (25, 13, "ana.md", "skowronek"),
        (26, 16, "before.md", "sikorka"),
    ] {
        world.file(n, parent, name, text(word));
    }
    // Bound nodes on the bank root folder itself and on a bank file must both stay hidden.
    world.node(30, "kukułka", "bank root node", json!({}));
    world.bind(3, 30);
    world.node(31, "dzięcioł", "bank file node", json!({}));
    world.bind(20, 31);

    world.rules("version = 1\n[words]\nexclude = []\n[meaning]\nexclude = []\n");
    let ideas = Ideas::new("ideas-voices");
    let asked = world.built(Some(Arc::clone(&ideas) as Arc<dyn Embedder>));

    for hidden in [
        "szpak",
        "gil",
        "drozd",
        "kos",
        "pliszka",
        "person1",
        "bio1",
        "kukułka",
        "dzięcioł",
    ] {
        assert!(
            asked.words(hidden).is_empty(),
            "voices bank leaked into words index: {hidden}"
        );
    }
    assert_eq!(asked.words("skowronek"), ["ana.md"]);
    assert_eq!(asked.words("sikorka"), ["before.md"]);
    until_meant(&asked, &["ana.md", "before.md"]);
    let mut read = world.bytes.asked();
    read.sort();
    read.dedup();
    assert_eq!(read, [id(25), id(26)]);

    // Adding `clips/` beside `later/people/` turns `later/` into a voices bank: its indexed
    // file is purged from words and meaning on the next pass.
    world.folder(17, 15, "clips");
    asked.until_words("sikorka", &[]);
    until_meant(&asked, &["ana.md"]);
    assert_eq!(asked.words("skowronek"), ["ana.md"]);

    // Deleting a marker subfolder (`Biometrics/Tombstones`) while `Biometrics/People/bio1.md`
    // stays live, and deleting an entire voices bank (`voices`, `people`, `person1.md`) while
    // bound graph nodes stay active, must never declassify biometric files or bound nodes.
    world.deleted_entry(10, 8, "Tombstones", "dir", None);
    world.deleted_entry(20, 4, "person1.md", "file", Some(text("szpak").as_bytes()));
    world.deleted_entry(4, 3, "people", "dir", None);
    world.deleted_entry(3, 2, "voices", "dir", None);
    // Sentinel write proves the next search pass completed after the deletions.
    world.file(27, 13, "after.md", text("słowik"));
    asked.until_words("słowik", &["after.md"]);
    for still_hidden in ["kos", "szpak", "kukułka", "dzięcioł"] {
        assert!(
            asked.words(still_hidden).is_empty(),
            "deleting bank or marker subfolder declassified {still_hidden}"
        );
    }
    until_meant(&asked, &["after.md", "ana.md"]);
}

/// E02-REQ-24: the pass after a folder was excluded takes away what was made of
/// it, from the file too; and it touches no file of the drive.
#[test]
fn a_folder_newly_left_out_loses_what_was_made_of_it() {
    let world = drive();
    // The same words stand where they are left in too.
    world.file(27, 6, "h.md", text("sowa"));
    world.file(28, 9, "h.md", text("sowa"));
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(Arc::clone(&ideas) as Arc<dyn Embedder>));
    assert_eq!(asked.words("gawron"), ["d.md"]);
    until_meant(&asked, &["d.md", "e.md", "f.md", "h.md", "h.md"]);
    let before = files_of(&world);

    world.rules(EXCLUDED);
    asked.until_words("gawron", &[]);
    until_meant(&asked, &["f.md", "h.md"]);
    assert_eq!(asked.words("kruk"), ["e.md"]);
    until_said(&asked, "sowa", &["f.md", "h.md"]);
    let file = world.index_file();
    let texts = "SELECT count(*) FROM passages";
    assert_eq!(count(&file, texts), 3, "e, f and the h that is left");
    assert_eq!(count(&file, "SELECT count(*) FROM meanings"), 2);
    assert_eq!(count(&file, "SELECT count(*) FROM vectors"), 2, "at once");
    until("no word of it is left on the disk", || {
        on_disk(&world, b"gawron") == 0
    });
    assert_eq!(files_of(&world), before, "no file is touched");

    // Included again: what was held by its words is not read again, and what
    // was not is.
    let read = world.bytes.asked().len();
    world.rules("version = 1\n[words]\nexclude = [\"files/scans\"]\n");
    until_meant(&asked, &["e.md", "f.md", "h.md"]);
    assert_eq!(world.bytes.asked().len(), read, "its words were here");
}

/// Included again, a text that is no more on this device is still here by its
/// words, and is embedded from them.
#[test]
fn a_meaning_comes_back_from_the_words_that_are_held() {
    let world = drive();
    world.rules(EXCLUDED);
    let asked = world.built(Some(Ideas::new("ideas-1")));
    until_meant(&asked, &["f.md"]);
    world.bytes.answer(&id(24), Read::NotHere);
    world.rules("version = 1\n");
    until_meant(&asked, &["d.md", "e.md", "f.md"]);
    assert_eq!(asked.words("kruk"), ["e.md"]);
    // And after a restart it is as it was left.
    drop(asked);
    world.rules(EXCLUDED);
    let asked = world.built(Some(Ideas::new("ideas-1")));
    until_meant(&asked, &["f.md"]);
    assert!(asked.words("gawron").is_empty());
}

/// A file goes with the folder it is moved to.
#[test]
fn what_moves_in_or_out_follows() {
    let world = drive();
    world.rules(EXCLUDED);
    let asked = world.built(Some(Ideas::new("ideas-1")));
    until_meant(&asked, &["f.md"]);
    world.file(25, 2, "f.md", text("sowa"));
    asked.until_words("sowa", &[]);
    assert!(
        asked.words("f").is_empty(),
        "in `temp` it has no name either"
    );
    until_meant(&asked, &[]);
    // Out of `temp` with its folder, and into one that is left out.
    world.folder(3, 9, "worktrees");
    asked.until_words("czajka", &["b.md"]);
    until_meant(&asked, &["b.md"]);
    world.folder(3, 7, "worktrees");
    asked.until_words("czajka", &[]);
    assert_eq!(asked.words("b"), ["b.md"]);
    // The folder itself may be renamed to one that is.
    world.folder(9, 5, "code");
    world.folder(8, 5, "other");
    until_meant(&asked, &["e.md"]);
    // A folder called so anywhere but at the top is like any other.
    world.folder(10, 5, "temp");
    world.file(28, 10, "h.md", text("wilga"));
    asked.until_words("wilga", &["h.md"]);
}

/// A tag leaves out what has it or one below it: the node's own words, and its
/// file.
#[test]
fn a_tag_leaves_out_what_has_it() {
    let world = drive();
    let node = |n: u32, file: u32, title: &str| {
        world.node(n, title, &text("żuraw"), json!({"okf:status": "szkic"}));
        world.bind(file, n);
    };
    node(50, 25, "Sowa");
    node(51, 24, "Kruk");
    world.tag(60, "life/health", 50);
    let asked = world.built(Some(Ideas::new("ideas-1")));
    until_said(&asked, "żuraw", &["Kruk", "Sowa"]);
    until_meant(&asked, &["Kruk", "Sowa", "d.md"]);

    world.rules("version = 1\n[meaning]\nexclude = [\"tag:life\"]\n");
    until_meant(&asked, &["Kruk", "d.md"]);
    assert_eq!(asked.words("sowa żuraw szkic"), ["Sowa"]);

    world.rules("version = 1\n[words]\nexclude = [\"tag:life/health\"]\n");
    asked.until_words("żuraw", &["Kruk"]);
    assert_eq!(asked.words("szkic"), ["Kruk"]);
    assert!(asked.words("health").is_empty(), "its tags are words of it");
    assert_eq!(asked.words("sowa"), ["Sowa"], "its name still is found");

    // Tagged so later, and no more.
    world.tag(62, "life/health/sleep", 51);
    asked.until_words("kruk żuraw", &["Kruk"]);
    asked.until_words("szkic", &[]);
    world.delete("kg_node_tags", 63);
    asked.until_words("szkic", &["Kruk"]);
    world.delete("kg_node_tags", 61);
    until_said(&asked, "szkic", &["Kruk", "Sowa"]);
    until_meant(&asked, &["Kruk", "Sowa", "d.md"]);
}

/// What the map says of a file is held to where the file is, and what it says
/// of a folder to where that is.
#[test]
fn a_description_goes_with_its_file_or_its_folder() {
    let world = drive();
    for (n, entry, title) in [
        (50, 20, "Bocian"),
        (51, 3, "Drzewa"),
        (52, 2, "Podręczne"),
        (53, 23, "Gawron"),
        (54, 7, "Rok"),
        (55, 8, "Kod"),
        (56, 9, "Wiki"),
    ] {
        world.node(n, title, "Zwrot kaucji opisany przez żurawia", json!({}));
        world.bind(entry, n);
    }
    world.rules(EXCLUDED);
    let asked = world.built(Some(Ideas::new("ideas-1")));
    until_meant(&asked, &["Wiki", "f.md"]);
    until_said(&asked, "żurawia", &["Kod", "Wiki"]);
    for (title, found) in [
        ("Bocian", false),
        ("Drzewa", false),
        // `temp` is a stone of the map, and what it says is not indexed.
        ("Podręczne", true),
        ("Gawron", true),
        ("Rok", true),
    ] {
        assert_eq!(!asked.words(title).is_empty(), found, "{title}");
    }
}

#[test]
fn a_larger_file_has_no_meaning() {
    let world = World::new();
    let long = format!("{}\n\n{}", text("sowa"), "x ".repeat(600_000));
    world.file(20, ROOT, "a.md", &long);
    world.file(21, ROOT, "b.md", text("kruk"));
    world.rules("version = 1\n[meaning]\nmax_mb = 1\n");
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(Arc::clone(&ideas) as Arc<dyn Embedder>));
    assert_eq!(meant(&asked), ["b.md"]);
    assert_eq!(asked.words("sowa"), ["a.md"]);
    assert_eq!(ideas.given().len(), 1);
}

/// The general domain's document holds where the drive has none; the drive's own
/// wins, whole. Nobody else's is read (INV-1).
#[test]
fn a_drive_without_a_document_goes_by_the_general_domain_s() {
    let world = drive();
    let general = replica(world.dir.path().join("general.sqlite"));
    let other = replica(world.dir.path().join("other.sqlite"));
    let scans = "version = 1\n[words]\nexclude = [\"files/scans\"]\n";
    general
        .mutate(vec![rules_row("general", scans)])
        .expect("rows");
    let all = "version = 1\n[words]\nexclude = [\"files\", \"wiki\"]\n";
    other.mutate(vec![rules_row("other", all)]).expect("rows");
    let mut domain = world.domain(None);
    domain.default = Some(Arc::clone(&general));
    let indexes = Arc::new(Indexes::open(vec![domain]));
    Arc::clone(&indexes).follow();
    let asked = Asked(indexes);
    asked.until_built();
    assert!(asked.words("gawron").is_empty());
    assert_eq!(asked.words("kruk"), ["e.md"]);
    assert_eq!(asked.words("sowa"), ["f.md"]);

    // It is followed by itself.
    let code = "version = 1\n[words]\nexclude = [\"files/code\"]\n";
    general
        .mutate(vec![rules_row("general", code)])
        .expect("rows");
    asked.until_words("gawron", &["d.md"]);
    asked.until_words("kruk", &[]);

    world.rules("version = 1\n[words]\nexclude = [\"wiki\"]\n");
    asked.until_words("sowa", &[]);
    asked.until_words("kruk", &["e.md"]);

    // One that cannot be followed changes nothing.
    world.rules("version = 1\n[words]\nexclud = []\n");
    world.file(30, 9, "i.md", text("wilga"));
    world.file(31, 5, "j.md", text("wilga"));
    asked.until_words("wilga", &["j.md"]);
    assert!(asked.words("sowa").is_empty());
    drop(asked);
    for replica in [general, other] {
        replica.close();
        replica.join();
    }
}

/// Nothing is given to the model before it is known what is left out: not on a
/// device the general domain's documents have not reached, nor beside one that
/// cannot be followed and none before it.
#[test]
fn what_is_not_known_yet_is_given_to_no_model() {
    let world = drive();
    let hub = Hub::new();
    let general = hub.replica("ana.1");
    let mut domain = world.domain(Some(Ideas::new("ideas-1")));
    domain.default = Some(Arc::clone(&general) as Arc<dyn Replica>);
    let indexes = Arc::new(Indexes::open(vec![domain]));
    Arc::clone(&indexes).follow();
    let asked = Asked(indexes);
    asked.until_words("kruk", &["e.md"]);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        meant(&asked).is_empty(),
        "its words alone, until it is known"
    );
    // Also when the drive moves meanwhile, and it is looked at once more.
    world.file(26, 9, "g.md", text("wilga"));
    asked.until_words("wilga", &["g.md"]);
    std::thread::sleep(Duration::from_millis(500));
    assert!(meant(&asked).is_empty());
    general
        .subscribe(Unit::of("dir", "general"))
        .expect("a unit");
    general
        .mutate(vec![rules_row("general", EXCLUDED)])
        .expect("rows");
    general.sync_now();
    until_meant(&asked, &["f.md", "g.md"]);
    assert_eq!(asked.words("kruk"), ["e.md"]);
    drop(asked);

    // Nor beside one whose copy does not open here.
    let world = drive();
    let mut domain = world.domain(Some(Ideas::new("ideas-1")));
    domain.is_default_away = true;
    let indexes = Arc::new(Indexes::open(vec![domain]));
    Arc::clone(&indexes).follow();
    let asked = Asked(indexes);
    asked.until_words("kruk", &["e.md"]);
    std::thread::sleep(Duration::from_millis(500));
    assert!(meant(&asked).is_empty());
    drop(asked);

    let world = drive();
    world.rules("version = 1\n[words]\nexclud = []\n");
    let asked = world.follow(Some(Ideas::new("ideas-1")));
    asked.until_words("kruk", &["e.md"]);
    std::thread::sleep(Duration::from_millis(500));
    assert!(meant(&asked).is_empty());
    world.rules("version = 1\n");
    until_meant(&asked, &["d.md", "e.md", "f.md"]);
}

/// A folder of what tools build keeps the reach of the one it is in, for the
/// nodes the map has there; and words that went are swept also where keeper ends
/// before it comes to it.
#[test]
fn nothing_is_left_of_what_is_left_out() {
    let world = drive();
    world.folder(10, 6, "target");
    world.file(28, 10, "h.md", text("wilga"));
    world.node(50, "Wilga", "Zwrot kaucji opisany przez remiza", json!({}));
    world.bind(28, 50);
    let asked = world.built(Some(Ideas::new("ideas-1")));
    asked.until_words("remiza", &["Wilga"]);
    world.rules(EXCLUDED);
    asked.until_words("remiza", &[]);
    until_meant(&asked, &["f.md"]);
    assert_eq!(asked.words("wilga"), ["Wilga"]);
    let swept = "SELECT count(*) FROM meta WHERE key = 'sweep'";
    assert_eq!(
        count(&world.index_file(), swept),
        1,
        "it is still to be done"
    );
    drop(asked);
    let _asked = world.follow(None);
    until("no word of it is left on the disk", || {
        on_disk(&world, b"remiza") == 0
    });
}

/// An index of the version before is brought up: nothing is embedded again, and
/// what it held of `temp` goes.
#[test]
fn an_index_of_the_version_before_is_kept() {
    let world = drive();
    drop(world.built(Some(Ideas::new("ideas-1"))));
    let db = Connection::open(world.index_file()).expect("the file");
    db.execute_batch(
        "DROP TABLE code; DROP INDEX texts_code; DROP INDEX texts_state;
         ALTER TABLE texts DROP COLUMN code; ALTER TABLE texts DROP COLUMN meant;
         CREATE INDEX texts_state ON texts (state, changed);
         UPDATE meta SET value = '4' WHERE key = 'version';
         DELETE FROM meta WHERE key = 'left out';",
    )
    .expect("as it was");
    // As the version before had it: a file of `temp`, read and with a meaning.
    let held = "INSERT INTO things (id, entry, mark, title) VALUES (900, ?1, '1.x', 'a.md')";
    db.execute(held, [id(20)]).expect("a thing");
    db.execute_batch(
        "INSERT INTO passages (id, heading, text) VALUES (900 << 16 | 1, '', 'bocian');
         INSERT INTO words (rowid, text) VALUES (900 << 16 | 1, 'bocian');
         INSERT INTO vectors (digest, vector) VALUES (x'aa', zeroblob(6));
         INSERT INTO meanings (id, stop, digest, due) VALUES (900 << 16 | 1, 6, x'aa', 0);
         INSERT INTO texts (thing, state, changed, size, content, held)
           VALUES (900, 2, 1, 6, 'x', 'x');",
    )
    .expect("as it was read");
    drop(db);
    let ideas = Ideas::new("ideas-1");
    let read = world.bytes.asked().len();
    let asked = world.built(Some(Arc::clone(&ideas) as Arc<dyn Embedder>));
    assert_eq!(meant(&asked), ["d.md", "e.md", "f.md"]);
    asked.until_words("bocian", &[]);
    for of_it in [
        "SELECT count(*) FROM things WHERE id = 900",
        "SELECT count(*) FROM passages WHERE id >> 16 = 900",
        "SELECT count(*) FROM vectors WHERE digest = x'aa'",
    ] {
        assert_eq!(count(&world.index_file(), of_it), 0, "{of_it}");
    }
    assert!(ideas.given().is_empty(), "nothing is embedded again");
    assert_eq!(world.bytes.asked().len(), read, "nor read");
}
