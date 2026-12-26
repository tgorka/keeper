use keeper_keyed::{begin, refusal, Core, Why, JUST_MADE};
use rusqlite::{Connection, OpenFlags};

use crate::support::{files, fill, key, rows, table, Home};

fn why(path: impl AsRef<std::path::Path>) -> Option<Why> {
    refusal(&Connection::open(path).expect_err("refused"))
}

#[test]
fn locked_changes_nothing_and_makes_nothing() {
    let home = Home::new();
    let keyed = home.opened();
    // A log that a crash left, with rows the file does not have.
    let db = Connection::open(home.data.join("a.db")).expect("opens");
    db.pragma_update(None, "journal_mode", "WAL").expect("WAL");
    table(&db, 20);
    let left = files(&home.data);
    drop(db);
    for (path, bytes) in &left {
        std::fs::write(path, bytes).expect("as after a crash");
    }
    std::fs::write(home.data.join("empty.db"), b"").expect("empty");
    std::fs::write(home.data.join("plain.db"), b"SQLite format 3\0").expect("plain");
    keyed.lock();
    let before = files(&home.data);
    for name in ["keeper.db", "a.db", "empty.db", "plain.db", "new.db"] {
        let path = home.data.join(name);
        assert_eq!(why(&path), Some(Why::Locked), "{name}");
        for flags in [
            OpenFlags::SQLITE_OPEN_READ_ONLY,
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        ] {
            let error = Connection::open_with_flags(&path, flags).expect_err("refused");
            assert_eq!(refusal(&error), Some(Why::Locked), "{name}");
        }
    }
    assert!(before == files(&home.data), "something changed");
}

/// Whether a connection is let in is settled before the file is touched, so none
/// is let in to its first page and not to the next (keeper-search and
/// keeper-notes promise this). A file nobody may read tells: to touch it would
/// be another error.
#[cfg(unix)]
#[test]
fn who_is_let_in_is_settled_before_the_file_is_read() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = Home::new();
    let keyed = home.opened();
    let path = home.data.join("a.db");
    fill(&path, 3);
    let mode = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&path, mode).expect("set");
    };
    mode(0);
    // Whoever may read everything learns nothing here.
    if std::fs::File::open(&path).is_ok() {
        return;
    }
    let looked = format!("file:{}?immutable=1", path.display());
    for name in [path.display().to_string(), looked] {
        let touched = Connection::open(&name).expect_err("not readable");
        assert_eq!(refusal(&touched), None);
    }
    keyed.lock();
    let looked = format!("file:{}?immutable=1", path.display());
    for name in [path.display().to_string(), looked] {
        assert_eq!(why(&name), Some(Why::Locked), "{name}");
    }
    mode(0o600);
}

#[test]
fn an_empty_database_is_damage_and_not_a_new_one() {
    let home = Home::new();
    let _keyed = home.opened();
    let path = home.data.join("a.db");
    std::fs::write(&path, b"").expect("empty");
    assert_eq!(why(&path), Some(Why::EmptyFile));
    assert_eq!(std::fs::metadata(&path).expect("there").len(), 0);
    // It had something in it, and lost it while the program runs.
    let own = home.data.join("b.db");
    fill(&own, 1);
    drop(Connection::open(&own).expect("opens"));
    std::fs::write(&own, b"").expect("cut");
    assert_eq!(why(&own), Some(Why::EmptyFile));
}

/// Two parts of keeper open a new database before either has written.
#[test]
fn a_file_made_in_this_process_may_still_be_empty() {
    let home = Home::new();
    let _keyed = home.opened();
    let path = home.data.join("a.db");
    let first = Connection::open(&path).expect("opens");
    let second = Connection::open(&path).expect("opens");
    table(&first, 1);
    assert_eq!(rows(&second).expect("reads"), 1);
}

/// A store makes its file itself, for its mode, and says so.
#[test]
fn whoever_made_the_file_says_so() {
    let home = Home::new();
    let _keyed = home.opened();
    let path = home.data.join("a.db");
    std::fs::write(&path, b"").expect("made");
    let address = format!("file:{}?{JUST_MADE}=1", path.display());
    table(&Connection::open(address).expect("opens"), 1);
    assert_eq!(
        rows(&Connection::open(&path).expect("opens")).expect("reads"),
        1
    );
}

#[test]
fn a_missing_core_database_is_damage() {
    let home = Home::new();
    let keyed = home.opened();
    keyed.lock();
    keyed.unlock(key(1), Core::MustBeThere).expect("open");
    let state = home.data.join("wire/state.db");
    std::fs::remove_file(&state).expect("gone");
    assert_eq!(why(&state), Some(Why::CoreMissing));
    assert!(!state.exists());
    // Also where a store makes the file itself.
    std::fs::write(&state, b"").expect("made");
    let address = format!("file:{}?{JUST_MADE}=1", state.display());
    assert_eq!(why(address), Some(Why::CoreMissing));
    // Any other may be made.
    fill(&home.data.join("a.db"), 1);
}

#[test]
fn a_plain_database_among_closed_ones_is_refused_by_name() {
    let home = Home::new();
    let elsewhere = home.data.join("archive.db");
    let named = home.data.join("a-domain.a-person.search");
    fill(&elsewhere, 3);
    fill(&named, 3);
    let _keyed = home.opened();
    let before = files(&home.data);
    for (path, name) in [(&elsewhere, "archive.db"), (&named, "a *.search file")] {
        let error = Connection::open(path).expect_err("refused");
        assert_eq!(refusal(&error), Some(Why::PlainFile));
        let said = error.to_string();
        assert!(said.ends_with(name), "{said}");
        assert!(!said.contains("person"), "{said}");
    }
    assert!(before == files(&home.data), "something changed");
}

/// What is said holds no path and no key, and nothing goes to stderr but what
/// the test prints itself: SQLCipher writes its errors there by default.
#[test]
fn nothing_is_said_beside_the_error() {
    const CHILD: &str = "KEEPER_KEYED_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let home = Home::new();
        let keyed = home.opened();
        keyed.lock();
        let wrong = keyed
            .unlock(key(2), Core::MustBeThere)
            .expect_err("refused");
        let shut = Connection::open(home.data.join("a.db")).expect_err("refused");
        for said in [
            wrong.to_string(),
            shut.to_string(),
            format!("{wrong:?} {shut:?}"),
        ] {
            assert!(!said.contains(&home.data.display().to_string()), "{said}");
            assert!(!said.contains("0101") && !said.contains("0202"), "{said}");
        }
        keyed.unlock(key(1), Core::MustBeThere).expect("open");
        // SQLCipher meets a damaged page and has something to say.
        let path = home.data.join("keeper.db");
        let mut bytes = std::fs::read(&path).expect("reads");
        bytes[2_000] ^= 1;
        std::fs::write(&path, bytes).expect("damaged");
        rows(&Connection::open(&path).expect("opens")).expect_err("damaged");
        return;
    }
    let name = "refused::nothing_is_said_beside_the_error";
    let done = std::process::Command::new(std::env::current_exe().expect("this program"))
        .args([name, "--exact", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .expect("runs");
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{said}");
    assert!(said.trim().is_empty(), "{said}");
}

#[test]
fn a_program_that_cannot_find_its_directory_is_told_so() {
    let home = Home::new();
    let device = keeper_keyed::Device::new(home.data.join("not there"), &["keeper.db"]);
    let error = begin().expect("begun").locked(&device).expect_err("told");
    assert!(!error.to_string().contains("not there"), "{error}");
}
