//! Every store of keeper's on a device whose data is protected (D-118): its own
//! code, the real hook, and processes that are killed.
//!
//! Each test drives children of this same program ([`child`]), since a process
//! tells its state once and has to die when it is killed.
#![cfg(any(target_os = "macos", target_os = "linux"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

#[path = "closed_stores/image.rs"]
mod image;
#[path = "closed_stores/measure.rs"]
mod measure;
#[path = "closed_stores/stores.rs"]
mod stores;

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use keeper_keyed::{begin, Core, Device, Key};
use stores::{Home, MARK};

const MODE: &str = "KEEPER_CLOSED_STORES_MODE";
const DATA: &str = "KEEPER_CLOSED_STORES_DATA";
const TOLD: &str = "KEEPER_CLOSED_STORES_TOLD";
const LOG: &str = "KEEPER_CLOSED_STORES_LOG";

const CORE: &[&str] = &["keeper.db", "wire/state.db"];
const PLAIN: &[u8] = b"SQLite format 3\0";

/// How a child's data stands.
#[derive(Clone, Copy)]
enum Told {
    Never,
    Locked,
    /// Locked, after another key was refused.
    WrongKey,
    First,
    Open,
}

fn told(name: &str, data: &Path) {
    let key = |byte: &str| Key::raw(format!("x'{}'", byte.repeat(32)).into()).expect("a key");
    let untold = begin().expect("begun");
    if name == "Never" {
        return untold.never_protected().expect("told");
    }
    let keyed = untold.locked(&Device::new(data, CORE)).expect("told");
    match name {
        "Locked" => {}
        "WrongKey" => {
            keyed
                .unlock(key("22"), Core::MustBeThere)
                .expect_err("another key");
        }
        "First" => keyed.unlock(key("11"), Core::FirstStart).expect("open"),
        "Open" => keyed.unlock(key("11"), Core::MustBeThere).expect("open"),
        other => panic!("{other}"),
    }
}

/// Not a test of its own: what a child does. Without [`MODE`] it does nothing.
#[test]
fn child() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    let data = PathBuf::from(std::env::var_os(DATA).expect("a directory"));
    told(&std::env::var(TOLD).expect("a state"), &data);
    let log = std::env::var_os(LOG).map(PathBuf::from);
    stores::run(&mode, &Home::at(&data), log.as_deref()).expect("done");
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let world = Self {
            dir: tempfile::tempdir().expect("a directory"),
        };
        for place in ["data", "tmp"] {
            let place = world.dir.path().join(place);
            std::fs::create_dir(&place).expect("made");
            private(&place);
        }
        std::fs::write(world.log(), "").expect("a log");
        world
    }
    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }
    fn tmp(&self) -> PathBuf {
        self.dir.path().join("tmp")
    }
    /// What each store confirmed, over every kill.
    fn log(&self) -> PathBuf {
        self.dir.path().join("log")
    }

    fn command(&self, mode: &str, told: Told) -> Command {
        let told = match told {
            Told::Never => "Never",
            Told::Locked => "Locked",
            Told::WrongKey => "WrongKey",
            Told::First => "First",
            Told::Open => "Open",
        };
        let mut command = Command::new(std::env::current_exe().expect("this program"));
        command
            .args(["child", "--exact", "--nocapture"])
            .env(MODE, mode)
            .env(DATA, self.data())
            .env(TOLD, told)
            .env(LOG, self.log())
            .env("TMPDIR", self.tmp());
        command
    }

    fn run(&self, mode: &str, told: Told) -> Vec<String> {
        let Output {
            status,
            stdout,
            stderr,
        } = self.command(mode, told).output().expect("runs");
        let said = String::from_utf8_lossy(&stdout).into_owned();
        let stderr = String::from_utf8_lossy(&stderr);
        assert!(
            status.success() || mode == "hot",
            "{mode}: {said}\n{stderr}"
        );
        assert!(
            mode != "check" || !(said.contains("LOST") || said.contains("body: false")),
            "{said}"
        );
        said.lines().map(str::to_owned).collect()
    }

    /// Lets a child write to every store in turn and kills it after `writes`
    /// were confirmed, wherever it is by then.
    fn work_and_kill(&self, writes: usize) {
        let mut child = self
            .command("work", Told::Open)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("runs");
        let mut log = std::fs::OpenOptions::new()
            .append(true)
            .open(self.log())
            .expect("a log");
        let mut said = BufReader::new(child.stdout.take().expect("its words")).lines();
        let mut confirmed = 0;
        for line in said.by_ref() {
            let line = line.expect("a line");
            writeln!(log, "{line}").expect("noted");
            confirmed += usize::from(line.split(' ').count() == 2);
            if confirmed == writes {
                child.kill().expect("killed");
            }
        }
        child.wait().expect("ended");
        assert!(confirmed >= writes, "only {confirmed} writes");
    }
}

fn private(dir: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).expect("private");
}

fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).expect("lists") {
        let path = entry.expect("an entry").path();
        // A process may still be at work: a file that is gone again is nothing.
        if path.is_dir() {
            found.extend(files(&path));
        } else if let Ok(bytes) = std::fs::read(&path) {
            found.insert(path, bytes);
        }
    }
    found
}

fn is_database(path: &Path) -> bool {
    let ending = path.extension().and_then(|ending| ending.to_str());
    ending.is_some_and(|e| ["db", "sqlite", "sqlite3", "search", "graph-queue"].contains(&e))
}

fn databases(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<_> = files(dir).into_keys().collect();
    found.retain(|path| is_database(path));
    found
}

fn holds_the_marker(bytes: &[u8]) -> bool {
    bytes.windows(MARK.len()).any(|at| at == MARK.as_bytes())
}

fn nothing_plain(world: &World) {
    for dir in [world.data(), world.tmp()] {
        for (path, bytes) in files(&dir) {
            assert!(!holds_the_marker(&bytes), "{path:?} holds the marker");
            assert!(!bytes.starts_with(PLAIN), "{path:?} is plain");
        }
    }
}

/// What the SQLite of this machine's Python says about each file: another
/// program than keeper, with no SQLCipher in it.
fn asked_elsewhere(paths: &[PathBuf]) -> Vec<String> {
    const ASK: &str = "
import sqlite3, sys, urllib.parse
for path in sys.argv[1:]:
    try:
        db = sqlite3.connect('file:' + urllib.parse.quote(path) + '?immutable=1', uri=True)
        db.execute('SELECT count(*) FROM sqlite_master').fetchone()
        print('ok')
    except sqlite3.Error as error:
        print(error)
";
    let done = Command::new("python3")
        .args(["-c", ASK])
        .args(paths)
        .output()
        .expect("python3 runs");
    assert!(done.status.success(), "{done:?}");
    let said = String::from_utf8(done.stdout).expect("text");
    said.lines().map(str::to_owned).collect()
}

/// Every store there is to know: a new one belongs in `stores.rs`.
const DATABASES: usize = 15;

#[test]
fn every_store_lives_through_three_kills_and_shows_nothing() {
    let world = World::new();
    world.run("fill", Told::First);
    nothing_plain(&world);
    let all = databases(&world.data());
    assert!(all.len() >= DATABASES, "{all:?}");
    for round in 0..3 {
        world.work_and_kill(150 + 37 * round);
        let left = files(&world.data());
        assert!(
            left.iter()
                .any(|(path, bytes)| path.to_string_lossy().ends_with("-wal") && !bytes.is_empty()),
            "no log was left"
        );
        nothing_plain(&world);
        let said = world.run("check", Told::Open);
        let whole = said.iter().filter(|line| line.starts_with("integrity "));
        assert!(whole.clone().count() >= DATABASES, "{said:#?}");
        assert!(
            whole.clone().all(|line| line.ends_with(": ok")),
            "{said:#?}"
        );
        assert!(
            said.iter()
                .any(|line| line.starts_with("search: ") && line != "search: 0 found"),
            "{said:#?}"
        );
    }
    let empty: Vec<_> = databases(&world.data())
        .into_iter()
        .filter(|path| std::fs::metadata(path).is_ok_and(|file| file.len() == 0))
        .collect();
    assert_eq!(empty, Vec::<PathBuf>::new());
    let all = databases(&world.data());
    for (path, said) in all.iter().zip(asked_elsewhere(&all)) {
        assert_eq!(said, "file is not a database", "{path:?}");
    }
}

/// Killed inside a write, with a rollback journal beside the database.
#[test]
fn a_journal_left_by_a_kill_shows_nothing_and_takes_the_write_back() {
    let world = World::new();
    world.run("fill", Told::First);
    world.run("hot", Told::Open);
    let journal = std::fs::read(world.data().join("wire/state.db-journal")).expect("a journal");
    assert!(journal.len() > 4096, "{}", journal.len());
    nothing_plain(&world);
    let said = world.run("check", Told::Open);
    let state = said
        .iter()
        .find(|line| line.contains("integrity wire/state.db"));
    assert!(
        state.is_some_and(|line| line.ends_with(": ok")),
        "{said:#?}"
    );
}

/// The names `open` tries, and the one that answers with a number.
const TRIED: [&str; 11] = [
    "keeper.db",
    "state",
    "replica",
    "queue",
    "a2ui",
    "archive",
    "files",
    "notes",
    "agents.db",
    "matrix",
    "search",
];

/// Opens every store by its own code: each is refused with `sentence`, and no
/// byte changes.
fn refused(world: &World, told: Told, stores: &[&str], sentence: &str) {
    let before = files(&world.data());
    let said = world.run("open", told);
    for store in stores {
        let line = said
            .iter()
            .find(|line| line.starts_with(&format!("{store}: ")))
            .unwrap_or_else(|| panic!("nothing about {store}: {said:#?}"));
        if *store == "search" {
            assert_eq!(line, "search: 0 found");
        } else {
            assert!(line.contains(sentence), "{line}");
        }
    }
    let after = files(&world.data());
    let changed: Vec<_> = after
        .iter()
        .filter(|(path, bytes)| before.get(*path) != Some(*bytes))
        .map(|(path, _)| path)
        .chain(before.keys().filter(|path| !after.contains_key(*path)))
        // Whoever asks first takes the directory's lock, which is no store.
        .filter(|path| !path.ends_with("keeper.lock"))
        // Beside a core database, which is closed and opens where the data is open.
        .filter(|path| {
            let beside = ["keeper.db-wal", "keeper.db-shm"];
            !matches!(told, Told::Open) || !beside.iter().any(|name| path.ends_with(name))
        })
        .collect();
    assert_eq!(changed, Vec::<&PathBuf>::new());
}

/// SQLite's words for every refusal; the reason is in its code
/// (`keeper_keyed::refusal`), which a store's own error does not carry.
const DENIED: &str = "authorization denied";

#[test]
fn locked_or_with_another_key_every_store_is_refused_and_no_byte_changes() {
    let world = World::new();
    world.run("fill", Told::First);
    world.work_and_kill(60);
    refused(&world, Told::Locked, &TRIED, DENIED);
    refused(&world, Told::WrongKey, &TRIED, DENIED);
    let before = files(&world.data());
    let said = world.run("anew", Told::Locked);
    assert!(
        said.iter().any(|line| line == "notes: refused true"),
        "{said:#?}"
    );
    assert!(
        before == files(&world.data()),
        "a rebuild while locked took something"
    );
    world.run("check", Told::Open);
}

/// Refused `StateStore::open` (locked or wrong key) must leave an existing
/// `wire/state.db`'s permissions untouched; once authorized, it narrows them
/// to 0600.
#[test]
fn refused_state_store_leaves_metadata_untouched() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    world.run("fill", Told::First);
    let state_db = world.data().join("wire/state.db");
    std::fs::set_permissions(&state_db, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    for told in [Told::Locked, Told::WrongKey] {
        refused(&world, told, &["state"], DENIED);
        let after = std::fs::metadata(&state_db).expect("metadata");
        assert_eq!(
            after.permissions().mode() & 0o777,
            0o644,
            "refused StateStore::open mutated permissions"
        );
    }
    world.run("check", Told::Open);
    let narrowed = std::fs::metadata(&state_db).expect("metadata");
    assert_eq!(narrowed.permissions().mode() & 0o777, 0o600);
}

#[test]
fn locked_with_nothing_there_makes_no_file() {
    let world = World::new();
    refused(&world, Told::Locked, &TRIED, DENIED);
    world.run("fill", Told::First);
}

/// A migration that broke off, or an older keeper: some stores are plain.
#[test]
fn plain_stores_among_closed_ones_are_refused_and_left_alone() {
    let closed = World::new();
    closed.run("fill", Told::First);
    let plain = World::new();
    plain.run("fill", Told::Never);
    for (path, bytes) in files(&plain.data()) {
        let rest = path.strip_prefix(plain.data()).expect("below").to_owned();
        if CORE.iter().all(|core| !rest.starts_with(core)) && is_database(&path) {
            std::fs::write(closed.data().join(rest), bytes).expect("put there");
        }
    }
    let others: Vec<_> = TRIED[2..].to_vec();
    refused(&closed, Told::Open, &others, DENIED);
}

/// Never protected: plain files that any SQLite opens.
#[test]
fn off_every_store_is_a_plain_file() {
    let world = World::new();
    world.run("fill", Told::Never);
    world.run("check", Told::Never);
    let all = databases(&world.data());
    assert!(all.len() >= DATABASES, "{all:?}");
    for (path, said) in all.iter().zip(asked_elsewhere(&all)) {
        assert_eq!(said, "ok", "{path:?}");
    }
    assert!(files(&world.data())
        .values()
        .any(|bytes| holds_the_marker(bytes)));
}
