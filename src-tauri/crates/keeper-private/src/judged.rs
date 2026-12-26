//! What each text said of itself, by its content id, in a file of this device's
//! own state. A content never changes, so it is judged once; the number of the
//! rule stands beside the answer, and an answer of another rule is none.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keeper_graph_protocol::private::{judge, Judged};
use rusqlite::{params, Connection};
use sha2::{Digest as _, Sha256};

/// The number of the rule ([`keeper_graph_protocol::private`]) the answers were
/// made by. It rises when the rule's answers change.
pub const RULE: i64 = 1;

/// A longer text is not read: nobody can say that it carries no mark.
pub const MOST: u64 = 16 * 1024 * 1024;

/// The content id of the empty file, which says nothing.
const EMPTY: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS judged (content TEXT PRIMARY KEY, \
     rule INTEGER NOT NULL, open INTEGER NOT NULL) WITHOUT ROWID";

/// The answers, all in memory and each written to the file as it is made.
pub(crate) struct Judgements {
    file: Option<Mutex<Connection>>,
    /// Whether each content is open.
    known: Mutex<HashMap<String, bool>>,
    moved: AtomicU64,
}

impl Judgements {
    /// The answers kept at `path`. One that cannot be opened is not kept: then
    /// each text is judged once in every run of keeper.
    pub(crate) fn at(path: Option<&Path>) -> Self {
        let opened = path.and_then(|path| match open(path) {
            Ok(opened) => Some(opened),
            Err(error) => {
                tracing::warn!(%error, "which texts are private is not kept on this device");
                None
            }
        });
        let (file, known) = match opened {
            Some((file, known)) => (Some(Mutex::new(file)), known),
            None => (None, HashMap::new()),
        };
        Self {
            file,
            known: Mutex::new(known),
            moved: AtomicU64::new(0),
        }
    }

    fn known(&self) -> MutexGuard<'_, HashMap<String, bool>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `content` is open; `None` while no text of it was judged.
    pub(crate) fn open(&self, content: &str) -> Option<bool> {
        if content == EMPTY {
            return Some(true);
        }
        self.known().get(content).copied()
    }

    /// Every content judged to be open.
    pub(crate) fn all_open(&self) -> Vec<String> {
        let known = self.known();
        let open = known.iter().filter(|(_, open)| **open);
        open.map(|(content, _)| content.clone())
            .chain([EMPTY.to_owned()])
            .collect()
    }

    /// Rises with every new answer.
    pub(crate) fn moved(&self) -> u64 {
        self.moved.load(Ordering::Acquire)
    }

    /// Judge `bytes`, when they are those of `content`. A text the rule cannot
    /// read to the end of its tags is not open.
    pub(crate) fn judge(&self, content: &str, bytes: &[u8]) -> Option<bool> {
        if content != content_id(bytes) {
            return None;
        }
        let open = u64::try_from(bytes.len()).is_ok_and(|size| size <= MOST)
            && std::str::from_utf8(bytes).is_ok_and(|text| judge(text) == Judged::Open);
        self.known().insert(content.to_owned(), open);
        self.moved.fetch_add(1, Ordering::AcqRel);
        if let Some(file) = &self.file {
            let file = file.lock().unwrap_or_else(PoisonError::into_inner);
            let kept = file.execute(
                "INSERT OR REPLACE INTO judged (content, rule, open) VALUES (?1, ?2, ?3)",
                params![content, RULE, open],
            );
            if let Err(error) = kept {
                tracing::warn!(%error, "an answer about a text is not kept on this device");
            }
        }
        Some(open)
    }
}

/// `sha256:<hex>` of `bytes`.
pub(crate) fn content_id(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn open(path: &Path) -> Result<(Connection, HashMap<String, bool>), Box<dyn std::error::Error>> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let file = Connection::open(path)?;
    file.busy_timeout(std::time::Duration::from_secs(2))?;
    file.pragma_update(None, "journal_mode", "WAL")?;
    file.execute_batch(SCHEMA)?;
    let known = {
        let mut rows = file.prepare("SELECT content, open FROM judged WHERE rule = ?1")?;
        let rows = rows.query_map([RULE], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<HashMap<String, bool>, _>>()?
    };
    Ok((file, known))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_kept_by_content_and_by_rule() {
        let home = tempfile::tempdir().expect("home");
        let path = home.path().join("state").join("private.db");
        let (open, marked, broken) = (
            b"Words.\n".as_slice(),
            b"Words. #private\n".as_slice(),
            b"---\ntags: [a\n".as_slice(),
        );
        let first = Judgements::at(Some(&path));
        assert_eq!(first.open(&content_id(open)), None);
        assert_eq!(first.judge(&content_id(open), open), Some(true));
        assert_eq!(first.judge(&content_id(marked), marked), Some(false));
        assert_eq!(first.judge(&content_id(broken), broken), Some(false));
        assert_eq!(first.judge(&content_id(&[0xff]), &[0xff]), Some(false));
        assert_eq!(first.judge(&content_id(open), marked), None, "other bytes");
        assert_eq!(first.moved(), 4);
        drop(first);

        let again = Judgements::at(Some(&path));
        assert_eq!(again.open(&content_id(open)), Some(true));
        assert_eq!(again.open(&content_id(marked)), Some(false));
        assert_eq!(again.open(&content_id(broken)), Some(false));
        drop(again);

        let file = Connection::open(&path).expect("file");
        file.execute("UPDATE judged SET rule = rule - 1", [])
            .expect("an earlier rule");
        assert_eq!(Judgements::at(Some(&path)).open(&content_id(open)), None);
    }

    #[test]
    fn the_empty_file_is_open_and_without_a_file_nothing_is_lost_meanwhile() {
        let judged = Judgements::at(None);
        assert_eq!(judged.open(&content_id(b"")), Some(true));
        assert_eq!(judged.judge(&content_id(b"a"), b"a"), Some(true));
        assert_eq!(judged.open(&content_id(b"a")), Some(true));
        let mut open = judged.all_open();
        open.sort();
        let mut both = vec![content_id(b""), content_id(b"a")];
        both.sort();
        assert_eq!(open, both);
    }
}
