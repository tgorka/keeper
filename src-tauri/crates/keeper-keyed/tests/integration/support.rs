use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use keeper_keyed::{begin, Core, Device, Key, Keyed};
use rusqlite::Connection;

pub const MARK: &str = "PLAINMARKER";
pub const CORE: &[&str] = &["keeper.db", "wire/state.db"];

pub struct Home {
    _dir: tempfile::TempDir,
    pub data: PathBuf,
    pub outside: PathBuf,
}

impl Home {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("a directory");
        let data = dir.path().join("data");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(data.join("wire")).expect("data");
        std::fs::create_dir(&outside).expect("outside");
        Self {
            _dir: dir,
            data,
            outside,
        }
    }

    pub fn device(&self) -> Device {
        Device::new(&self.data, CORE)
    }

    pub fn core(&self) -> [PathBuf; 2] {
        [self.data.join(CORE[0]), self.data.join(CORE[1])]
    }

    /// A program whose data is open, and its two core databases.
    pub fn opened(&self) -> Keyed {
        let keyed = begin()
            .expect("begun")
            .locked(&self.device())
            .expect("told");
        keyed.unlock(key(1), Core::FirstStart).expect("open");
        for path in self.core() {
            fill(&path, 3);
        }
        keyed
    }
}

pub fn key(n: u8) -> Key {
    Key::raw(format!("x'{}'", format!("{n:02x}").repeat(32)).into()).expect("a key")
}

pub fn text(n: i64) -> String {
    format!("{MARK} {n} written by hand")
}

pub fn table(db: &Connection, rows: i64) {
    db.execute_batch("CREATE TABLE IF NOT EXISTS t (n INTEGER PRIMARY KEY, body TEXT)")
        .expect("a table");
    for n in 0..rows {
        db.execute("INSERT INTO t (body) VALUES (?1)", [text(n)])
            .expect("a row");
    }
}

pub fn fill(path: &Path, rows: i64) {
    table(&Connection::open(path).expect("opens"), rows);
}

pub fn rows(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row("SELECT count(*) FROM t", [], |row| row.get(0))
}

/// Every file below `dir` with its bytes.
pub fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).expect("lists") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            let bytes = std::fs::read(&path).expect("reads");
            found.insert(path, bytes);
        }
    }
    found
}

pub fn holds(bytes: &[u8], word: &str) -> bool {
    bytes
        .windows(word.len())
        .any(|window| window == word.as_bytes())
}

/// No file below `dir` holds the marker or begins as a plain database.
pub fn nothing_plain(dir: &Path) {
    for (path, bytes) in files(dir) {
        assert!(!holds(&bytes, MARK), "{path:?} holds the marker");
        assert!(!bytes.starts_with(b"SQLite format 3"), "{path:?} is plain");
    }
}
