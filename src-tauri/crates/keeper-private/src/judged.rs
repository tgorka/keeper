//! What each text said of itself, by its content id, in a file of this device's
//! own state. A content never changes, so it is judged once; the number of the
//! rule stands beside the answer, and an answer of another rule is none.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keeper_graph_protocol::private::{is_private, judge, Judged};
use rusqlite::{params, Connection};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::hidden::{can_hold_a_tag, is_json_document, max_bytes_for};

/// The number of the rule ([`keeper_graph_protocol::private`]) the answers were
/// made by. It rises when the rule's answers change.
pub const RULE: i64 = 2;

/// A longer text is not read: nobody can say that it carries no mark.
pub const MOST: u64 = 16 * 1024 * 1024;

/// The largest saved panel JSON read for its tags; a larger one is private.
pub const PANEL_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// How deep in a recording's JSON document its tags may stand.
const JSON_DEPTH: usize = 4;

/// The content id of the empty file, which says nothing.
const EMPTY: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS judged (content TEXT PRIMARY KEY, \
     rule INTEGER NOT NULL, open INTEGER NOT NULL, document INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID";

/// What one content's bytes said of themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Verdict {
    /// Whether the text carries no private mark under the rule.
    pub(crate) open: bool,
    /// Whether the bytes parsed as a JSON object (required for JSON documents).
    pub(crate) document: bool,
}

/// Read `bytes` for the private mark:
/// - A JSON object whose top-level has numeric `format` and string `panel_id`
///   (a saved panel) checks top-level `tags` only, up to [`PANEL_MAX_BYTES`].
/// - Any other JSON object (recording manifests) checks `tags`/`tag` members
///   recursively up to depth [`JSON_DEPTH`] and also [`judge`].
/// - Any other text goes by [`judge`].
///
/// Oversized or invalid UTF-8 bytes fail closed.
pub(crate) fn read_bytes(bytes: &[u8]) -> Verdict {
    let Ok(len) = u64::try_from(bytes.len()) else {
        return Verdict {
            open: false,
            document: false,
        };
    };
    if len > MOST {
        return Verdict {
            open: false,
            document: false,
        };
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Verdict {
            open: false,
            document: false,
        };
    };
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text).trim_start();
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            let is_panel = map.get("format").is_some_and(Value::is_number)
                && map.get("panel_id").is_some_and(Value::is_string);
            let open = if is_panel {
                len <= PANEL_MAX_BYTES && !map.get("tags").is_some_and(is_marked_value)
            } else {
                !holds_tag(&Value::Object(map), 0) && judge(text) == Judged::Open
            };
            return Verdict {
                open,
                document: true,
            };
        }
    }
    Verdict {
        open: judge(text) == Judged::Open,
        document: false,
    }
}

fn is_marked_value(value: &Value) -> bool {
    match value {
        Value::String(text) => text.split(',').any(is_private),
        Value::Array(items) => items.iter().any(is_marked_value),
        _ => false,
    }
}

fn holds_tag(value: &Value, depth: usize) -> bool {
    if depth >= JSON_DEPTH {
        return false;
    }
    match value {
        Value::Object(map) => map.iter().any(|(key, val)| {
            ((key.eq_ignore_ascii_case("tags") || key.eq_ignore_ascii_case("tag"))
                && is_marked_value(val))
                || holds_tag(val, depth + 1)
        }),
        Value::Array(items) => items.iter().any(|item| holds_tag(item, depth + 1)),
        _ => false,
    }
}

/// Whether `bytes` of a file named `name` are open under the shared rule.
/// Non-taggable files return `true` (their node and folders decide). Taggable
/// files fail closed when oversized, non-UTF-8, unparseable JSON (for JSON
/// documents), or marked private/unknown.
#[must_use]
pub fn judge_bytes(name: &str, bytes: &[u8]) -> bool {
    if !can_hold_a_tag(name) {
        return true;
    }
    if !u64::try_from(bytes.len()).is_ok_and(|len| len <= max_bytes_for(name)) {
        return false;
    }
    let verdict = read_bytes(bytes);
    if is_json_document(name) {
        verdict.open && verdict.document
    } else {
        verdict.open
    }
}

/// The answers, all in memory and each written to the file as it is made.
/// The SQLite file is opened lazily on first write when absent, so read-only
/// invocations that judge no text never create files in the state directory.
pub(crate) struct Judgements {
    path: Option<PathBuf>,
    file: Mutex<Option<Connection>>,
    /// What each content said of itself.
    known: Mutex<HashMap<String, Verdict>>,
    moved: AtomicU64,
}

impl Judgements {
    /// The answers kept at `path`. When `path` does not exist yet it is not
    /// created until an answer is persisted. One that cannot be opened is not
    /// kept: then each text is judged once in every run of keeper.
    pub(crate) fn at(path: Option<&Path>) -> Self {
        let opened = path
            .filter(|path| path.exists())
            .and_then(|path| match open(path) {
                Ok(opened) => Some(opened),
                Err(error) => {
                    tracing::warn!(%error, "which texts are private is not kept on this device");
                    None
                }
            });
        let (file, known) = match opened {
            Some((file, known)) => (Some(file), known),
            None => (None, HashMap::new()),
        };
        Self {
            path: path.map(Path::to_path_buf),
            file: Mutex::new(file),
            known: Mutex::new(known),
            moved: AtomicU64::new(0),
        }
    }

    fn known(&self) -> MutexGuard<'_, HashMap<String, Verdict>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `content` is open as plain text; `None` while no text of it was judged.
    pub(crate) fn open(&self, content: &str) -> Option<bool> {
        if content == EMPTY {
            return Some(true);
        }
        self.known().get(content).map(|verdict| verdict.open)
    }

    /// Whether `content` is open for a file named `name` with known `size`.
    /// Enforces per-type size bounds and requires a valid JSON object for JSON
    /// documents (`manifest.json`, `recording.json`, saved panels).
    pub(crate) fn open_for(&self, name: &str, content: &str, size: Option<u64>) -> Option<bool> {
        if size.is_some_and(|bytes| bytes > max_bytes_for(name)) {
            return Some(false);
        }
        let json = is_json_document(name);
        if content == EMPTY {
            return Some(!json);
        }
        self.known()
            .get(content)
            .map(|verdict| verdict.open && (!json || verdict.document))
    }

    /// Every content judged to be open.
    pub(crate) fn all_open(&self) -> Vec<String> {
        let known = self.known();
        let open = known.iter().filter(|(_, verdict)| verdict.open);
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
        let verdict = read_bytes(bytes);
        self.known().insert(content.to_owned(), verdict);
        self.moved.fetch_add(1, Ordering::AcqRel);
        if let Some(path) = &self.path {
            let mut slot = self.file.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.is_none() {
                match open(path) {
                    Ok((conn, _)) => *slot = Some(conn),
                    Err(error) => {
                        tracing::warn!(%error, "which texts are private is not kept on this device");
                    }
                }
            }
            if let Some(file) = slot.as_ref() {
                let kept = file.execute(
                    "INSERT OR REPLACE INTO judged (content, rule, open, document) VALUES (?1, ?2, ?3, ?4)",
                    params![content, RULE, verdict.open, verdict.document],
                );
                if let Err(error) = kept {
                    tracing::warn!(%error, "an answer about a text is not kept on this device");
                }
            }
        }
        Some(verdict.open)
    }
}

/// `sha256:<hex>` of `bytes`.
pub(crate) fn content_id(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn open(path: &Path) -> Result<(Connection, HashMap<String, Verdict>), Box<dyn std::error::Error>> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let file = Connection::open(path)?;
    file.busy_timeout(std::time::Duration::from_secs(2))?;
    file.pragma_update(None, "journal_mode", "WAL")?;
    file.execute_batch(SCHEMA)?;
    // Upgrade a v1 table created before `document` existed.
    let _ = file.execute(
        "ALTER TABLE judged ADD COLUMN document INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let known = {
        let mut rows =
            file.prepare("SELECT content, open, document FROM judged WHERE rule = ?1")?;
        let rows = rows.query_map([RULE], |row| {
            Ok((
                row.get(0)?,
                Verdict {
                    open: row.get(1)?,
                    document: row.get(2)?,
                },
            ))
        })?;
        rows.collect::<Result<HashMap<String, Verdict>, _>>()?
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
    fn v1_database_upgrades_and_rejudges_under_rule_2() {
        const { assert!(RULE >= 2) };
        let home = tempfile::tempdir().expect("home");
        let path = home.path().join("state").join("private.db");
        std::fs::create_dir_all(path.parent().expect("dir")).expect("dir");
        let db = Connection::open(&path).expect("v1 db");
        db.execute_batch(
            "CREATE TABLE judged (content TEXT PRIMARY KEY, rule INTEGER NOT NULL, open INTEGER NOT NULL) WITHOUT ROWID",
        )
        .expect("v1 schema");
        let bytes = b"---\ntags: [/PRIVATE/client]\n---\nBody.\n";
        let cid = content_id(bytes);
        db.execute(
            "INSERT INTO judged (content, rule, open) VALUES (?1, 1, 1)",
            params![cid],
        )
        .expect("v1 row");
        drop(db);

        let upgraded = Judgements::at(Some(&path));
        assert_eq!(upgraded.open(&cid), None, "v1 row must be invalidated");
        assert_eq!(upgraded.judge(&cid, bytes), Some(false));
    }

    #[test]
    fn htm_recording_json_and_saved_panel_judgements() {
        // .htm follows the shared rule.
        assert!(judge_bytes("page.htm", b"<p>Hello</p>"));
        assert!(!judge_bytes("page.htm", b"<p>Secret #private</p>"));

        // Recording documents inspect tags/tag up to depth 4 and also the text rule.
        assert!(judge_bytes(
            "manifest.json",
            br#"{"title":"Call","meta":{"tags":["work"]}}"#
        ));
        assert!(!judge_bytes(
            "manifest.json",
            br#"{"title":"Call","a":{"b":{"tags":["private/client"]}}}"#
        ));
        assert!(!judge_bytes(
            "recording.json",
            br#"{"title":"Call #private"}"#
        ));
        // Unparseable or empty JSON documents fail closed.
        assert!(!judge_bytes("manifest.json", b"not json"));
        assert!(!judge_bytes("recording.json", b""));

        // Saved panels inspect top-level `tags` only, ignoring nested state/components.
        let open_panel = br##"{"format":1,"panel_id":"p1","tags":["work"],"state":{"tags":["private"],"body":"#private"}}"##;
        assert!(judge_bytes("board.panel.json", open_panel));
        assert!(judge_bytes("board.panel (2).json", open_panel));
        let priv_panel = br#"{"format":1,"panel_id":"p1","tags":["private/a"],"state":{}}"#;
        assert!(!judge_bytes("board.panel.json", priv_panel));
        assert!(!judge_bytes("board.panel.json", b"{broken"));
        // Oversized saved panel (> 2 MiB) fails closed.
        let big_pad = "a".repeat(PANEL_MAX_BYTES as usize + 64);
        let big_panel = format!(r#"{{"format":1,"panel_id":"p1","tags":[],"pad":"{big_pad}"}}"#);
        assert!(!judge_bytes("board.panel.json", big_panel.as_bytes()));
    }

    #[test]
    fn missing_database_is_not_created_until_first_judgement() {
        let home = tempfile::tempdir().expect("home");
        let path = home.path().join("private.db");
        let judged = Judgements::at(Some(&path));
        assert!(!path.exists(), "read-only open must not create private.db");
        let cid = content_id(b"hello");
        assert_eq!(judged.open(&cid), None);
        assert!(!path.exists(), "miss lookup must not create private.db");
        assert_eq!(judged.judge(&cid, b"hello"), Some(true));
        assert!(path.exists(), "first judgement creates private.db");
        assert_eq!(Judgements::at(Some(&path)).open(&cid), Some(true));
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
