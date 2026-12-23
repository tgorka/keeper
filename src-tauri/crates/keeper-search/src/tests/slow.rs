//! One file that costs too much costs the others nothing (E05-REQ-08).

use keeper_settings_api::search::SearchDoc;
use rusqlite::Connection;

use super::*;
use crate::store::{self, Trouble};
use crate::write::{self, Took};

const GO_ON: &dyn Fn() -> Result<(), Trouble> = &|| Ok(());

/// The indexes of `world`, in which a text may take `too_long`.
fn opened(world: &World, too_long: Duration) -> Indexes {
    let mut indexes = Indexes::open(vec![world.domain(None)]);
    Arc::get_mut(&mut indexes.drives[0])
        .expect("nobody else has it")
        .too_long = too_long;
    indexes
}

/// What the writer does at a start: a pass, and every text that is due.
fn read_all(indexes: &Indexes, db: &mut Connection) -> usize {
    let drive = &indexes.drives[0];
    let both = write::Halves {
        files: true,
        graph: true,
    };
    write::pass(drive, db, both, (&SearchDoc::default(), true), None, GO_ON).expect("a pass");
    let mut asked = 0;
    loop {
        let took = write::texts(drive, db, GO_ON).expect("texts");
        if took.asked == 0 {
            return asked;
        }
        asked += took.asked;
    }
}

#[test]
fn a_text_that_takes_too_long_is_put_aside_and_tried_after_the_others() {
    let world = World::new();
    world.file(10, ROOT, "a.html", "<p>Zwrot kaucji.</p>");
    world.file(11, ROOT, "b.md", "# Umowa\n\nZwrot kaucji.");
    let file = world.index_file();
    let found = |indexes: Indexes| Asked(Arc::new(indexes)).words("kaucji").len();

    let indexes = opened(&world, Duration::ZERO);
    let mut db = store::open(&file).expect("the file");
    assert_eq!(read_all(&indexes, &mut db), 2);
    let progress = indexes.drives[0].progress();
    assert_eq!((progress.due, progress.held, progress.missing), (0, 0, 2));
    let left: i64 = db
        .query_row("SELECT count(*) FROM passages", [], |row| row.get(0))
        .expect("a count");
    assert_eq!(left, 0, "nothing is left of what was begun");
    assert_eq!(found(indexes), 0);

    // The next start does not begin with them. Each is tried when the others
    // are read, one at a time, the one that failed less often first.
    let indexes = opened(&world, Duration::ZERO);
    world.file(12, ROOT, "c.md", "Nowy.");
    assert_eq!(read_all(&indexes, &mut db), 1);
    let again = |indexes: &Indexes, db: &mut Connection| -> Took {
        write::slow(&indexes.drives[0], db, GO_ON).expect("a try")
    };
    for _ in 0..2 * 3 {
        assert_eq!(again(&indexes, &mut db).asked, 1);
    }
    assert_eq!(
        again(&indexes, &mut db).asked,
        0,
        "three times each, and no more"
    );
    drop(indexes);

    // Its bytes changed: it is as any other.
    let indexes = opened(&world, write::TOO_LONG);
    world.file(11, ROOT, "b.md", "# Aneks\n\nZwrot kaucji w maju.");
    assert_eq!(read_all(&indexes, &mut db), 1);
    assert_eq!(found(indexes), 1);
}

#[test]
fn one_that_was_only_unlucky_is_read_the_second_time() {
    let world = World::new();
    world.file(10, ROOT, "a.md", "# Umowa\n\nZwrot kaucji.");
    let mut db = store::open(&world.index_file()).expect("the file");
    read_all(&opened(&world, Duration::ZERO), &mut db);
    let indexes = opened(&world, write::TOO_LONG);
    write::slow(&indexes.drives[0], &mut db, GO_ON).expect("a try");
    assert_eq!(indexes.drives[0].progress().held, 1);
    assert_eq!(Asked(Arc::new(indexes)).words("kaucji"), ["a.md"]);
}

/// It took 36 seconds, and again at every start.
#[test]
fn a_page_made_to_be_slow_is_read_like_any_other() {
    let world = World::new();
    let page = format!(
        "{}<a b=\">\"{} kaucja",
        "<a ".repeat(65_000),
        "x ".repeat(100_000)
    );
    world.file(5_000, ROOT, "page.html", &page);
    for n in 0..100 {
        world.file(
            10 + n,
            ROOT,
            &format!("n{n}.md"),
            format!("Zwykłe słowa numer{n}."),
        );
    }
    let asked = world.built(None);
    assert_eq!(asked.index().indexed, 101);
    assert_eq!(asked.words("numer7 słowa"), ["n7.md"]);
    assert_eq!(asked.words("kaucja"), ["page.html"]);
}

/// The index goes on, and says that a text is not in it.
#[test]
fn an_index_with_a_text_put_aside_is_ready() {
    let world = World::new();
    world.file(10, ROOT, "umowa.md", "Zwrot kaucji.");
    let asked = Asked(Arc::new(opened(&world, Duration::ZERO)));
    Arc::clone(&asked.0).follow();
    asked.until_built();
    let index = asked.index();
    assert_eq!((index.indexed, index.total), (0, 1));
    assert_eq!(asked.words("umowa"), ["umowa.md"], "its name is");
}
