//! What one file makes the index grow by, whatever is in it (JS/AD-2).

use super::*;

/// The bytes a passage's vector takes, by the file of a drive that has them.
const VECTOR: u64 = 530;

/// The bytes the index of a drive with this one file takes, all its passages
/// embedded.
fn size_of(name: &str, text: &str) -> u64 {
    let world = World::new();
    world.file(10, ROOT, name, text);
    let asked = world.built(None);
    assert_eq!(asked.index().indexed, 1, "{name}");
    // Its pages, not the file: what is still in the log goes into them, and
    // that is never more than some megabytes however many files there are.
    let db = rusqlite::Connection::open(world.index_file()).expect("the file");
    let number = |sql: &str| -> u64 {
        db.query_row(sql, [], |row| row.get::<_, i64>(0))
            .map_or(0, i64::unsigned_abs)
    };
    let pages = number("PRAGMA page_count") * number("PRAGMA page_size");
    pages + number("SELECT count(DISTINCT digest) FROM meanings") * VECTOR
}

/// Numbers no two of which are alike, five to a line.
fn words(size: usize) -> Vec<String> {
    let mut chance = 0x9E37_79B9_7F4A_7C15_u64;
    let mut word = || {
        chance ^= chance << 13;
        chance ^= chance >> 7;
        chance ^= chance << 17;
        format!("{:09x}", chance % (1 << 36))
    };
    (0..size / 50)
        .map(|_| [(); 5].map(|()| word()).join(" "))
        .collect()
}

#[test]
fn no_file_makes_the_index_many_times_its_size() {
    const SIZE: usize = 512 << 10;
    let long = "a long heading that goes on ".repeat(10);
    let shapes: [(&str, &str, String); 8] = [
        (
            "prose",
            "a.md",
            "Plain words of an ordinary text here.\n\n".repeat(SIZE / 39),
        ),
        ("words never twice", "a.md", words(SIZE).join("\n")),
        (
            "the sections of a README",
            "a.md",
            format!("## How to begin\n\n{}\n\n", "Plain words here. ".repeat(20))
                .repeat(SIZE / 380),
        ),
        (
            "two long headings over many",
            "a.md",
            format!("# {long}\n## {long}\n") + &"### a\nb\n".repeat(SIZE / 8),
        ),
        (
            "small sections, none alike",
            "a.md",
            words(SIZE)
                .iter()
                .map(|line| format!("# {}\n", line.replacen(' ', "\n", 1)))
                .collect(),
        ),
        (
            "paragraphs far apart",
            "a.txt",
            (0..SIZE / 80)
                .map(|n| format!("{n} b c d{}", "\n".repeat(66)))
                .collect(),
        ),
        (
            "a page of headings",
            "a.html",
            format!("<h1>{long}</h1><h2>{long}</h2>") + &"<h3>a</h3>b".repeat(SIZE / 11),
        ),
        ("a table", "a.csv", "1;2;3;4;5;6;7;8;9\n".repeat(SIZE / 18)),
    ];
    let empty = size_of("a.md", "x");
    for (what, name, text) in shapes {
        let grown = size_of(name, &text) - empty;
        let size = text.len() as u64;
        println!(
            "{what:<28} {} KB, {:.1} times itself",
            size >> 10,
            grown as f64 / size as f64
        );
        assert!(grown < 8 * size + (512 << 10), "{what}: {grown}");
    }
}

/// Folders inside one another: each has its own path.
#[test]
fn deep_folders_keep_the_end_of_their_paths() {
    let world = World::new();
    let name = |n: u32| format!("{} f{n}", "x".repeat(200));
    let folders = (0..200).map(|n| {
        let parent = if n == 0 { ROOT } else { 1_000 + n - 1 };
        world.entry(1_000 + n, parent, &name(n), "dir", None)
    });
    world.write(folders.collect());
    world.file(10, 1_199, "umowa.md", "Zwrot kaucji.");
    let asked = world.built(None);
    let db = rusqlite::Connection::open(world.index_file()).expect("the file");
    let longest: i64 = db
        .query_row("SELECT max(length(path)) FROM folders", [], |row| {
            row.get(0)
        })
        .expect("folders");
    assert!((600..=1_024).contains(&longest), "{longest}");
    assert_eq!(asked.words("umowa f199"), ["umowa.md"]);
    assert_eq!(asked.words("umowa f197"), ["umowa.md"]);
    // One far above is moved: nothing of it was kept here, and nothing is
    // written again.
    let moved = world.entry(1_003, 1_002, "inaczej", "dir", None);
    world.write(vec![moved]);
    asked.until_words("umowa f199", &["umowa.md"]);
}
