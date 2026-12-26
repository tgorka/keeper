//! Source code by its words (D-68): E11-REQ-28.

use keeper_graph_api::GraphSearchReason;
use keeper_ports::Unit;
use keeper_testkit::hub::Hub;
use rusqlite::Connection;

use super::meanings::Ideas;
use super::*;
use crate::room;

fn count(world: &World, sql: &str) -> i64 {
    let db = Connection::open(world.index_file()).expect("the file");
    db.query_row(sql, [], |row| row.get(0)).expect("a count")
}

/// The one file `text` finds and its line.
fn line(asked: &Asked, text: &str) -> (String, String, Vec<String>) {
    let hits = asked.hits(GraphSearchMode::Words, text);
    assert_eq!(titles(&hits).len(), 1, "{text}: {:?}", titles(&hits));
    let marked = marked(&hits[0].passage).into_iter().map(str::to_owned);
    let marked = marked.collect();
    (plain(&hits[0].title), plain(&hits[0].passage), marked)
}

#[test]
fn a_word_inside_source_code_finds_the_file_with_its_line() {
    let world = World::new();
    world.folder(2, ROOT, "files");
    world.folder(3, 2, "code");
    for (n, name, text) in [
        (
            10,
            "main.rs",
            "mod tide;\n\nfn main() {\n    // Read before the mooring opens.\n    \
             tide::table();\n}\n",
        ),
        (
            11,
            "query.sql",
            "-- by berth\nSELECT name\nFROM berths\nWHERE vacant;\n",
        ),
        (
            12,
            "Dockerfile",
            "FROM scratch\nCOPY lantern /lantern\nCMD [\"/lantern\"]\n",
        ),
    ] {
        world.file(n, 3, name, text);
    }
    let asked = world.built(None);
    for (text, name, shown, hit) in [
        (
            "mooring",
            "main.rs",
            "// Read before the mooring opens.",
            "mooring",
        ),
        ("vacant", "query.sql", "WHERE vacant;", "vacant"),
        ("scratch", "Dockerfile", "FROM scratch", "scratch"),
    ] {
        let found = line(&asked, text);
        assert_eq!(found, (name.into(), shown.into(), vec![hit.to_owned()]));
        let hits = asked.hits(GraphSearchMode::Best, text);
        assert_eq!(hits[0].reasons, [GraphSearchReason::Words]);
    }
    assert_eq!((asked.index().indexed, asked.index().total), (3, 3));
}

#[test]
fn a_name_is_found_whole_and_by_each_of_its_words() {
    let world = World::new();
    world.file(10, ROOT, "a.ts", "let when = parseDate(text);\n");
    let asked = world.built(None);
    for (text, hit) in [
        ("date", "Date"),
        ("parsedate", "parseDate"),
        ("parseDate", "parseDate"),
        ("\"parse date\"", "parseDate"),
    ] {
        let (name, shown, marked) = line(&asked, text);
        assert_eq!((name.as_str(), marked), ("a.ts", vec![hit.to_owned()]));
        assert_eq!(shown, "let when = parseDate(text);");
    }
    // As a name with underscores is, and as it is typed.
    world.file(11, ROOT, "b.py", "parse_date = theText\n");
    let both = |text: &str| {
        until(text, || {
            let mut found = asked.words(text);
            found.sort();
            found == ["a.ts", "b.py"]
        });
    };
    for text in ["date", "parse_date", "pars"] {
        both(text);
    }
    assert_eq!(asked.words("parsedate"), ["a.ts"]);
    assert_eq!(asked.words("text -when"), ["b.py"]);
    // Two names beside each other are no phrase, nor three letters a beginning.
    assert!(asked.words("\"date text\"").is_empty());
    assert!(asked.words("dat").is_empty());
    // A note is read as it was before: a name in it is one word.
    world.file(12, ROOT, "c.md", "See parseDate there, if you like.");
    asked.until_words("parsedate", &["c.md", "a.ts"]);
    both("date");
}

#[test]
fn what_nobody_wrote_or_is_too_large_is_found_by_its_name_alone() {
    let world = World::new();
    world.folder(2, ROOT, "vendor");
    world.folder(3, 2, "lib");
    let word = "let lighthouse = 1;\n";
    let long = |size: usize| word.repeat(size / word.len() + 1);
    world.file(10, ROOT, "huge.rs", long(2 << 20));
    world.file(11, ROOT, "large.rs", long(1 << 20));
    world.file(12, ROOT, "cargo.lock", "name = \"lighthouse\"\n");
    world.file(13, ROOT, "app.min.js", word);
    world.file(14, ROOT, "bundle.js", word.replace('\n', "").repeat(200));
    world.file(15, 3, "copied.go", word);
    world.file(16, ROOT, "old.c", b"/* lighthouse \xb1 */\n");
    world.file(17, ROOT, "mine.rs", word);
    world.file(18, 3, "notes.md", "A lighthouse of a vendor.");
    let asked = world.built(None);
    let mut found = asked.words("lighthouse");
    found.sort();
    assert_eq!(found, ["mine.rs", "notes.md"]);
    for (text, name) in [
        ("huge", "huge.rs"),
        ("large", "large.rs"),
        ("cargo lock", "cargo.lock"),
        ("app min", "app.min.js"),
        ("bundle", "bundle.js"),
        ("copied", "copied.go"),
        ("old", "old.c"),
    ] {
        assert_eq!(asked.words(text), [name]);
    }
    // What its name tells is not even asked for.
    let mut read = world.bytes.asked();
    read.sort();
    assert_eq!(read, [14, 16, 17, 18].map(id));

    // The folder is somebody else's no more, and then it is again.
    world.folder(2, ROOT, "own");
    until("it is read", || asked.words("lighthouse").len() == 3);
    world.folder(2, ROOT, "vendor");
    until("it goes", || asked.words("lighthouse").len() == 2);
}

/// Neither where a note stands among the others nor whether it is there at all
/// hangs on the source code of the drive.
#[test]
fn notes_are_ranked_as_if_there_were_no_source_code() {
    let world = World::new();
    world.folder(2, ROOT, "code");
    let code = "fn deposit() { calendar(); lock(month); paid }\n";
    for n in 0..60 {
        // Up to three passages of it.
        let text = code.repeat(1 + n as usize % 3 * 200);
        world.file(100 + n, 2, &format!("c{n}.rs"), text);
    }
    // Their names are among the others in any case.
    world.rules("version = 1\n[words]\nexclude = [\"code\"]\n");
    let notes = [
        "The deposit is paid back in a month, says the calendar.",
        "A deposit is a deposit, and a deposit is paid.",
        "Nothing of the kind. The deposit, though, is a long story that goes on and on for a while.",
        "In the calendar there is a day for it.",
    ];
    for (n, text) in (10..).zip(notes) {
        world.file(n, ROOT, &format!("n{n}.md"), text);
    }
    let asked = world.built(Some(Ideas::new("ideas-1")));
    // Of so many hits those that are notes.
    let ask = |mode, text: &str, most| {
        let question = SearchQuestion {
            text: text.to_owned(),
            mode,
            nodes: false,
            nearest: Some(NEAREST),
            most,
            until: None,
        };
        let ranking = asked.0.rank(SERVER, DB, &question).expect("an index");
        let hits = ranking.ranked.iter();
        let hits = hits.map(|hit| (plain(&hit.title), hit.score));
        hits.filter(|(title, _)| title.starts_with('n'))
            .collect::<Vec<_>>()
    };
    let questions = ["deposit", "calendar deposit lock", "deposit month", "paid"];
    let modes = [
        GraphSearchMode::Words,
        GraphSearchMode::Best,
        GraphSearchMode::Meaning,
    ];
    let all = || {
        let asked = questions
            .iter()
            .flat_map(|text| modes.map(|mode| (mode, *text)));
        let asked = asked.flat_map(|(mode, text)| [3, 2_000].map(|most| ask(mode, text, most)));
        asked.collect::<Vec<_>>()
    };
    let before = all();
    assert!(before[0].len() == 3 && before[7].len() == 4, "{before:?}");
    world.rules("version = 1\n");
    until("the code is there", || {
        asked.words("calendar deposit lock").len() >= 60
    });
    asked.until_built();
    assert_eq!(all(), before);
    // Of what is worth the same the note is first.
    let first = &asked.words("deposit")[..3];
    assert!(first.iter().all(|name| name.starts_with('n')), "{first:?}");

    // A thing of the map that a file of source code is of has its words too, and
    // takes no note's place with them either.
    world.node(50, "Program", "", json!({}));
    world.bind(100, 50);
    let has_it = || {
        let hits = asked.hits(GraphSearchMode::Words, "calendar deposit lock");
        hits.iter().any(|hit| hit.node.is_some())
    };
    until("the node is there", has_it);
    assert_eq!(all(), before);
}

/// Source code has no vector, and nothing of it is given to the model.
#[test]
fn source_code_has_no_meaning() {
    let world = World::new();
    world.file(
        10,
        ROOT,
        "a.rs",
        "// Zwrot kaucji, refund of the deposit.\n",
    );
    world.file(11, ROOT, "b.md", "Zwrot kaucji następuje w ciągu miesiąca.");
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(Arc::clone(&ideas) as Arc<dyn Embedder>));
    let hits = asked.hits(GraphSearchMode::Meaning, "deposit");
    assert_eq!(titles(&hits), ["b.md"]);
    assert_eq!(ideas.given().len(), 1);
    assert_eq!(asked.words("kaucji").len(), 2);
}

const LEFT_OUT: &str = "version = 1\n[words]\nexclude = [\"files/code\"]\n";

/// A drive with 40 programs of 100 KB and a note in `files/code`.
fn programs() -> World {
    let world = World::new();
    world.folder(2, ROOT, "files");
    world.folder(3, 2, "code");
    for n in 0..40 {
        let lines = (0..3_000).map(|line| format!("let lighthouse{line} = keepOf{n}({line});\n"));
        world.file(10 + n, 3, &format!("c{n}.rs"), lines.collect::<String>());
    }
    world.file(9, 3, "readme.md", "The program of a lighthouse.");
    world
}

fn size(world: &World) -> u64 {
    std::fs::metadata(world.index_file()).map_or(0, |file| file.len())
}

/// The switch: what the drive's list leaves out of the words goes, from the
/// disk too, which has its room back, and is wanted no more.
#[test]
fn source_code_that_is_left_out_goes_and_the_disk_is_given_back() {
    let world = programs();
    let asked = world.built(None);
    assert_eq!(asked.words("keep").len(), 40);
    world.rules(LEFT_OUT);
    asked.until_words("keep", &[]);
    assert!(
        asked.words("lighthouse").is_empty(),
        "the folder is left out whole"
    );
    assert_eq!(asked.words("c7"), ["c7.rs"], "its name still is found");
    until("they are let go", || world.bytes.let_go().len() == 41);
    until("the disk has it back", || size(&world) < 1 << 20);
    for table in ["passages", "code", "texts"] {
        let sql = format!("SELECT count(*) FROM {table}");
        assert_eq!(count(&world, &sql), 0, "{table}");
    }
    let bytes = std::fs::read(world.index_file()).expect("the file");
    assert!(!bytes.windows(10).any(|part| part == b"lighthouse"));

    world.rules("version = 1\n");
    until("it comes back", || asked.words("keep").len() == 40);
}

/// The source code of a drive that leaves it out went, the words of the names
/// were swept, and a stop came before the rest: an index with megabytes nothing
/// is in. `vacuum` is what its file may give back.
fn left_behind(vacuum: &str) -> World {
    let world = programs();
    world.file(62, ROOT, "stays.md", "The lighthouse stays.");
    let asked = world.built(None);
    world.rules(LEFT_OUT);
    asked.until_words("keep", &[]);
    until("all of it went", || {
        count(&world, "SELECT count(*) FROM texts") == 1
    });
    drop(asked);
    assert!(size(&world) > 4 << 20, "nothing is given back yet");
    let db = Connection::open(world.index_file()).expect("the file");
    db.execute_batch(&format!(
        "DELETE FROM meta WHERE key = 'sweep'; PRAGMA auto_vacuum = {vacuum}; VACUUM;"
    ))
    .expect("as it was left");
    assert_eq!(count(&world, LEFT), 1);
    // What VACUUM gave back is needed again, for a moment.
    db.execute_batch(
        "CREATE TABLE more (text TEXT);
         WITH RECURSIVE n (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM n WHERE n < 4000)
         INSERT INTO more SELECT hex(randomblob(1000)) FROM n;
         DROP TABLE more;",
    )
    .expect("much of nothing");
    drop(db);
    world
}

const LEFT: &str = "SELECT count(*) FROM meta WHERE key = 'sweep code'";

fn no_word_is_left(world: &World) {
    let bytes = std::fs::read(world.index_file()).expect("the file");
    assert!(!bytes.windows(6).any(|part| part == b"keepof"));
}

/// A stop between the two does not leave it there: the next start goes on.
#[test]
fn what_a_stop_left_behind_goes_with_the_next_start() {
    let world = left_behind("INCREMENTAL");
    let watched = Watched::new();
    let _asked = world.follow(None);
    until("it is swept", || count(&world, LEFT) == 0);
    until("the disk has it back", || size(&world) < 1 << 20);
    no_word_is_left(&world);
    watched.saw_none();
}

/// Where SQLite tells its numbers in words the disk has it back too, and
/// questions are answered.
#[test]
fn an_index_shrinks_where_numbers_are_told_in_words() {
    IN_WORDS.store(true, Ordering::SeqCst);
    let world = left_behind("INCREMENTAL");
    let asked = world.follow(None);
    until("the disk has it back", || size(&world) < 1 << 20);
    asked.until_words("lighthouse", &["stays.md"]);
    assert_eq!(asked.index().problem, None);
    IN_WORDS.store(false, Ordering::SeqCst);
}

/// An index of a version that could give nothing back stays as large as it is:
/// its words go all the same, nothing it holds is written anywhere else, and
/// nothing is read or embedded again.
#[test]
fn an_old_index_keeps_its_size_and_all_it_holds() {
    let world = left_behind("NONE");
    let (read, before) = (world.bytes.asked().len(), size(&world));
    let watched = Watched::new();
    let asked = world.follow(None);
    until("it is swept", || count(&world, LEFT) == 0);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(asked.words("lighthouse"), ["stays.md"]);
    drop(asked);
    watched.saw_none();
    assert_eq!(count(&world, "PRAGMA auto_vacuum"), 0);
    assert!(size(&world) >= before, "{} of {before}", size(&world));
    assert_eq!(world.bytes.asked().len(), read);
    no_word_is_left(&world);
}

/// Before the drive's list is known nothing of its source code is asked for:
/// it may leave it out.
#[test]
fn source_code_waits_until_it_is_known_what_is_left_out() {
    let world = programs();
    let general = Hub::new().replica("ana.1");
    let mut domain = world.domain(None);
    domain.default = Some(Arc::clone(&general) as Arc<dyn Replica>);
    let indexes = Arc::new(Indexes::open(vec![domain]));
    Arc::clone(&indexes).follow();
    let asked = Asked(indexes);
    asked.until_words("lighthouse", &["readme.md"]);
    asked.until_built();
    // Nor when the drive moves meanwhile, and it is looked at once more.
    world.file(60, ROOT, "later.rs", "let later = keepOf60(1);\n");
    asked.until_words("later", &["later.rs"]);
    world.file(61, ROOT, "later.md", "The lighthouse again.");
    until("the second note", || asked.words("lighthouse").len() == 2);
    assert_eq!(world.bytes.asked(), [id(9), id(61)], "the notes alone");
    // The domain's documents are here, and none of them is a list.
    general
        .subscribe(Unit::of("dir", "general"))
        .expect("a unit");
    general.sync_now();
    until("it is read", || asked.words("keep").len() == 41);
}

/// There is room for so much source code, whatever a drive has; what was changed
/// last has it.
#[test]
fn the_oldest_source_code_goes_where_there_is_no_room() {
    let world = World::new();
    let text = |word: &str| format!("let {word} = 1; {}\n", "x".repeat(1_000));
    let size = text("aaaa").len() as u64;
    let file = |n: u32, word: &str| world.file(n, ROOT, &format!("{word}.rs"), text(word));
    for (n, word) in [(10, "bird"), (11, "crow"), (12, "duck")] {
        file(n, word);
    }
    // A note takes no room.
    world.file(
        13,
        ROOT,
        "note.md",
        format!("A bird. {}", "Word. ".repeat(2_000)),
    );
    let indexes = |most| {
        let indexes = Arc::new(Indexes::with(
            vec![world.domain(None)],
            true,
            most,
            Unreadable::MadeAnew,
        ));
        Arc::clone(&indexes).follow();
        Asked(indexes)
    };
    let asked = indexes(2 * size + 10);
    asked.until_built();
    let found = |word: &str| {
        let hits = asked.hits(GraphSearchMode::Words, &format!("\"let {word}\""));
        !hits.is_empty()
    };
    assert_eq!(["bird", "crow", "duck"].map(found), [false, true, true]);
    assert_eq!(asked.words("bird").len(), 2, "by its name");
    assert!(!world.bytes.asked().contains(&id(10)), "nor asked for");
    assert_eq!((asked.index().indexed, asked.index().total), (3, 4));

    // A newer one takes the place of the oldest, and one that goes makes room.
    file(20, "eels");
    until("the newest is there", || found("eels"));
    assert_eq!(["bird", "crow", "duck"].map(found), [false, false, true]);
    assert_eq!(world.bytes.let_go(), [id(10), id(11)]);
    world.delete("files_entries", 20);
    until("the one before has room again", || found("crow"));
    assert!(!found("eels") && !found("bird"));
    drop(asked);

    // So it is after a restart, and with more room all of them are read.
    let asked = indexes(2 * size + 10);
    asked.until_built();
    assert_eq!(asked.words("\"let crow\""), ["crow.rs"]);
    assert!(asked.words("\"let bird\"").is_empty());
    drop(asked);
    let asked = indexes(room::MOST);
    asked.until_words("\"let bird\"", &["bird.rs"]);
}

/// What turns out to be no source code leaves its room to other, and its
/// verdict hangs on its name.
#[test]
fn a_file_that_comes_to_nothing_takes_no_room() {
    let world = World::new();
    let line = "let lantern = require('./lantern');";
    world.file(10, ROOT, "old.js", format!("{line}\n").repeat(100));
    world.file(11, ROOT, "bundle.js", line.repeat(100));
    let indexes = Arc::new(Indexes::with(
        vec![world.domain(None)],
        true,
        5_000,
        Unreadable::MadeAnew,
    ));
    Arc::clone(&indexes).follow();
    let asked = Asked(indexes);
    asked.until_words("lantern", &["old.js"]);
    // The same bytes under a name no tool makes small.
    world.delete("files_entries", 10);
    world.file(11, ROOT, "bundle.ts", line.repeat(100));
    asked.until_words("lantern", &["bundle.ts"]);
    world.file(11, ROOT, "bundle.js", line.repeat(100));
    asked.until_words("lantern", &[]);
}

/// Two drives with a source file each, and their indexes with room for so many
/// bytes of them.
struct Two {
    one: World,
    other: World,
    indexes: Arc<Indexes>,
}

const BOTH: &str = "lantern";

impl Two {
    fn new(most: impl Fn(u64) -> u64) -> Self {
        let (one, other) = (World::new(), World::new());
        let text = |word: &str| format!("fn {word}() {{ {BOTH}() }} // {}\n", "x".repeat(1_000));
        one.file(10, ROOT, "a.rs", text("one"));
        other.file(10, ROOT, "b.rs", text("two"));
        // Its rows say whose they are.
        other.write(vec![retold(&other, ROOT, "notes", "dir", None)]);
        other.write(vec![retold(&other, 10, "b.rs", "file", Some(&text("two")))]);
        let mut second = other.domain(None);
        "other".clone_into(&mut second.source.database);
        let most = most(text("one").len() as u64);
        let indexes = Arc::new(Indexes::with(
            vec![one.domain(None), second],
            true,
            most,
            Unreadable::MadeAnew,
        ));
        Arc::clone(&indexes).follow();
        Self {
            one,
            other,
            indexes,
        }
    }

    /// What `text` finds in each.
    fn ask(&self, text: &str) -> [Vec<String>; 2] {
        [DB, "other"].map(|domain| {
            let question = SearchQuestion {
                text: text.to_owned(),
                mode: GraphSearchMode::Words,
                nodes: false,
                nearest: Some(NEAREST),
                most: 10,
                until: None,
            };
            let ranking = self.indexes.rank(SERVER, domain, &question);
            titles(&ranking.expect("an index").ranked)
        })
    }
}

/// INV-1: one word in two drives has two answers, one a drive.
#[test]
fn each_drive_answers_for_itself() {
    let two = Two::new(|_| room::MOST);
    until("both are read", || two.ask(BOTH) == [["a.rs"], ["b.rs"]]);
    assert_eq!(two.ask("one"), [vec!["a.rs".to_owned()], vec![]]);
    assert_eq!(two.ask("two"), [vec![], vec!["b.rs".to_owned()]]);
}

/// The drives of a computer have one room together, and neither says to the
/// other more than how many bytes it holds.
#[test]
fn two_drives_share_the_room() {
    let two = Two::new(|size| size + 10);
    let sum = || two.ask(BOTH).concat().len();
    until("one of them has the room", || sum() == 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(sum(), 1);
    // Whichever it was gives it up, and the other is told.
    let (had, name) = match two.ask(BOTH)[0].is_empty() {
        true => (&two.other, "a.rs"),
        false => (&two.one, "b.rs"),
    };
    had.delete("files_entries", 10);
    until("the other has it now", || two.ask(BOTH).concat() == [name]);
}

/// A row of `world` as the domain `other` has it.
fn retold(world: &World, n: u32, name: &str, kind: &str, text: Option<&str>) -> RowOp {
    let mut op = world.entry(n, ROOT, name, kind, text.map(str::as_bytes));
    if let RowOp::Upsert { values, .. } = &mut op {
        values.insert("domain".to_owned(), json!("other"));
    }
    op
}

/// An index made before source code had words of its own is brought up: that is
/// read anew, and of the notes nothing.
#[test]
fn an_index_from_before_has_its_source_code_read_anew() {
    let world = World::new();
    world.file(
        10,
        ROOT,
        "a.md",
        "Zwrot kaucji w ciągu miesiąca, i nic więcej.",
    );
    world.file(11, ROOT, "b.rs", "let when = parseDate(text);\n");
    world.file(12, ROOT, "cargo.lock", "name = \"serde\"\n");
    world.file(13, ROOT, "gone.rs", "let gone = parseDate(text);\n");
    drop(world.built(Some(Ideas::new("ideas-1"))));
    let db = Connection::open(world.index_file()).expect("the file");
    // As the version before had them: words beside those of notes, a lock
    // file's too.
    let thing = |n: u32| -> i64 {
        db.query_row("SELECT id FROM things WHERE entry = ?1", [id(n)], |row| {
            row.get(0)
        })
        .expect("a thing")
    };
    for (n, words) in [
        (11, "let when parsedate text"),
        (12, "name serde"),
        (13, "let gone"),
    ] {
        let thing = thing(n);
        db.execute_batch(&format!(
            "DELETE FROM passages WHERE id >> 16 = {thing};
             INSERT INTO passages (id, heading, text) VALUES ({thing} << 16 | 1, '', '{words}');
             INSERT INTO words (rowid, text) VALUES ({thing} << 16 | 1, '{words}');
             INSERT OR REPLACE INTO texts (thing, state, changed, size, content, held)
               VALUES ({thing}, 2, 1, 6, 'x', 'x');",
        ))
        .expect("as it was read");
    }
    db.execute_batch(
        "DROP TABLE code; DROP INDEX texts_code; DROP INDEX texts_state;
         ALTER TABLE texts DROP COLUMN code;
         CREATE INDEX texts_state ON texts (state, changed);
         UPDATE meta SET value = '5' WHERE key = 'version';",
    )
    .expect("as it was");
    drop(db);
    let read = world.bytes.asked().len();
    let held = b"let gone = parseDate(text);\n";
    world.bytes.answer(&id(13), Read::NotHere);
    let ideas = Ideas::new("ideas-1");
    let asked = world.built(Some(Arc::clone(&ideas) as Arc<dyn Embedder>));
    asked.until_words("date", &["b.rs"]);
    asked.until_built();
    assert_eq!(asked.words("kaucji"), ["a.md"]);
    assert!(asked.words("serde").is_empty(), "a lock file no more");
    assert!(
        asked.words("\"let gone\"").is_empty(),
        "it is to come first"
    );
    assert!(ideas.given().is_empty(), "nothing is embedded again");
    let again = world.bytes.asked().split_off(read);
    assert!(!again.contains(&id(10)), "nor a note read: {again:?}");
    let sql = "SELECT count(*) FROM words WHERE words MATCH 'when OR serde OR gone'";
    assert_eq!(count(&world, sql), 1, "the name of one of them");
    world.bytes.answer(
        &id(13),
        Read::Text(String::from_utf8_lossy(held).into_owned()),
    );
    world.bytes.tell(&[13], None);
    asked.until_words("\"let gone\"", &["gone.rs"]);
}
