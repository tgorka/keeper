//! What each text said of itself, by its content id, in a file of this device's
//! own state. A content never changes, so it is judged once; the number of the
//! rule stands beside the answer, and an answer of another rule is none.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keeper_graph_protocol::private::{is_private, judge, Judged};
use rusqlite::{params, Connection};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::hidden::{can_hold_a_tag, is_recording_document, is_saved_panel, max_bytes_for, Roles};

/// The number of the rule ([`keeper_graph_protocol::private`]) the answers were
/// made by. It rises when the rule's answers change.
pub const RULE: i64 = 3;

/// A longer text is not read: nobody can say that it carries no mark.
pub const MOST: u64 = 16 * 1024 * 1024;

/// The largest saved panel JSON read for its tags; a larger one is private.
pub const PANEL_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// How deep in a recording's JSON document its tags may stand.
const JSON_DEPTH: usize = 4;

/// The content id of the empty file, which says nothing.
const EMPTY: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS judged (content TEXT PRIMARY KEY, \
     rule INTEGER NOT NULL, open INTEGER NOT NULL, recording INTEGER NOT NULL DEFAULT 0, \
     panel INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID";

/// What one content's bytes said of themselves under each filename role.
///
/// Storing separate role verdicts per content id ensures the same bytes cached
/// under one filename role never bypass another role's rule (for example,
/// panel-shaped JSON carrying `#private` or nested `meta.tags: ["private"]`
/// stays private as `.md`, `.htm`, `manifest.json`, or `recording.json`, while
/// remaining open only as a saved panel `*.panel.json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Verdict {
    /// Shared text classifier (`judge`), up to [`MOST`] bytes, strict UTF-8.
    pub(crate) text: bool,
    /// Recording JSON (`manifest.json` / `recording.json`): valid JSON object,
    /// no private `tags`/`tag` within depth [`JSON_DEPTH`], and `text == true`.
    pub(crate) recording: bool,
    /// Saved panel JSON (`*.panel.json`): at most [`PANEL_MAX_BYTES`], valid
    /// JSON object; checks top-level `tags` only for a saved-panel object
    /// (numeric `format` and string `panel_id`), and otherwise falls back to
    /// `recording`.
    pub(crate) panel: bool,
}

/// Read `bytes` for the private mark under every filename role.
///
/// Oversized or invalid UTF-8 bytes fail closed.
pub(crate) fn read_bytes(bytes: &[u8]) -> Verdict {
    let closed = Verdict {
        text: false,
        recording: false,
        panel: false,
    };
    let Ok(len) = u64::try_from(bytes.len()) else {
        return closed;
    };
    if len > MOST {
        return closed;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return closed;
    };
    let text_open = judge(text) == Judged::Open;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text).trim_start();
    let (recording, panel) = if trimmed.starts_with('{') {
        match serde_json::from_str::<Value>(trimmed) {
            Ok(Value::Object(map)) => {
                let is_panel = map.get("format").is_some_and(Value::is_number)
                    && map.get("panel_id").is_some_and(Value::is_string);
                let top_open = !map.get("tags").is_some_and(is_marked_value);
                let recording_open = !holds_tag(&Value::Object(map), 0) && text_open;
                let panel_open =
                    len <= PANEL_MAX_BYTES && if is_panel { top_open } else { recording_open };
                (recording_open, panel_open)
            }
            _ => (false, false),
        }
    } else {
        (false, false)
    };
    Verdict {
        text: text_open,
        recording,
        panel,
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
/// documents), or marked private/unknown under their filename's role.
#[must_use]
pub fn judge_bytes(name: &str, bytes: &[u8]) -> bool {
    if !can_hold_a_tag(name) {
        return true;
    }
    if !u64::try_from(bytes.len()).is_ok_and(|len| len <= max_bytes_for(name)) {
        return false;
    }
    let verdict = read_bytes(bytes);
    if is_saved_panel(name) {
        verdict.panel
    } else if is_recording_document(name) {
        verdict.recording
    } else {
        verdict.text
    }
}

/// Outcome of one [`Judgements::judge_batch`] call, separating in-memory
/// verdicts from durable SQLite persistence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchOutcome {
    /// Number of previously unknown content ids newly judged in memory.
    pub(crate) judged: usize,
    /// Number of those verdicts durably persisted (equals `judged` when no
    /// backing file is configured or the SQLite transaction succeeded; `0` if
    /// opening or writing the database failed).
    pub(crate) persisted: usize,
}

/// Sanitized error category for SQLite failures so database paths never appear
/// in logs.
fn sqlite_error_kind(error: &rusqlite::Error) -> &'static str {
    match error {
        rusqlite::Error::SqliteFailure(code, _) => match code.code {
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => {
                "sqlite_busy"
            }
            rusqlite::ErrorCode::CannotOpen => "sqlite_cantopen",
            rusqlite::ErrorCode::ReadOnly => "sqlite_readonly",
            rusqlite::ErrorCode::DiskFull => "sqlite_full",
            rusqlite::ErrorCode::SystemIoFailure => "sqlite_io",
            rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase => {
                "sqlite_corrupt"
            }
            rusqlite::ErrorCode::PermissionDenied => "sqlite_perm",
            _ => "sqlite_error",
        },
        _ => "sqlite_error",
    }
}

enum OpenError {
    Io(std::io::ErrorKind),
    Sqlite(rusqlite::Error),
}

impl OpenError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Io(std::io::ErrorKind::PermissionDenied) => "io_permission_denied",
            Self::Io(std::io::ErrorKind::NotFound) => "io_not_found",
            Self::Io(std::io::ErrorKind::AlreadyExists) => "io_already_exists",
            Self::Io(_) => "io_error",
            Self::Sqlite(error) => sqlite_error_kind(error),
        }
    }
}

impl From<std::io::Error> for OpenError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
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
                    tracing::warn!(
                        kind = error.kind(),
                        "which texts are private is not kept on this device"
                    );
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

    /// Whether `content` is already judged (or is the empty content).
    pub(crate) fn has(&self, content: &str) -> bool {
        content == EMPTY || self.known().contains_key(content)
    }

    /// Whether `content` is open as plain text; `None` while no text of it was judged.
    pub(crate) fn open(&self, content: &str) -> Option<bool> {
        if content == EMPTY {
            return Some(true);
        }
        self.known().get(content).map(|verdict| verdict.text)
    }

    /// Whether `content` is open for a file named `name` with known `size`.
    /// Dispatches strictly by filename role (`*.panel.json`, recording JSON, or
    /// text/markup) and enforces per-type size bounds.
    pub(crate) fn open_for(&self, name: &str, content: &str, size: Option<u64>) -> Option<bool> {
        if size.is_some_and(|bytes| bytes > max_bytes_for(name)) {
            return Some(false);
        }
        if is_saved_panel(name) {
            if content == EMPTY {
                return Some(false);
            }
            return self.known().get(content).map(|verdict| verdict.panel);
        }
        if is_recording_document(name) {
            if content == EMPTY {
                return Some(false);
            }
            return self.known().get(content).map(|verdict| verdict.recording);
        }
        if content == EMPTY {
            return Some(true);
        }
        self.known().get(content).map(|verdict| verdict.text)
    }

    /// Whether `content` is open under every role in `roles` with known `size`.
    /// Returns `Some(true)` when `roles` is empty, `Some(false)` when oversized
    /// or private under any active role, and `None` when not yet judged.
    pub(crate) fn open_for_roles(
        &self,
        roles: Roles,
        content: &str,
        size: Option<u64>,
    ) -> Option<bool> {
        if roles.is_none() {
            return Some(true);
        }
        if roles.panel && size.is_some_and(|bytes| bytes > PANEL_MAX_BYTES) {
            return Some(false);
        }
        if (roles.text || roles.recording) && size.is_some_and(|bytes| bytes > MOST) {
            return Some(false);
        }
        if content == EMPTY {
            return Some(!roles.panel && !roles.recording);
        }
        let verdict = *self.known().get(content)?;
        Some(
            (!roles.text || verdict.text)
                && (!roles.recording || verdict.recording)
                && (!roles.panel || verdict.panel),
        )
    }

    /// Whether `content` was already judged not open under every role (text,
    /// recording JSON, and saved panel JSON).
    pub(crate) fn is_all_private(&self, content: &str) -> bool {
        if content == EMPTY {
            return false;
        }
        self.known()
            .get(content)
            .is_some_and(|verdict| !verdict.text && !verdict.recording && !verdict.panel)
    }

    /// Every content judged to be open as plain text/markup.
    pub(crate) fn all_open_text(&self) -> Vec<String> {
        let known = self.known();
        known
            .iter()
            .filter(|(_, verdict)| verdict.text)
            .map(|(content, _)| content.clone())
            .chain([EMPTY.to_owned()])
            .collect()
    }

    /// Every content judged to be open as a recording JSON document.
    pub(crate) fn all_open_recording(&self) -> Vec<String> {
        let known = self.known();
        known
            .iter()
            .filter(|(_, verdict)| verdict.recording)
            .map(|(content, _)| content.clone())
            .collect()
    }

    /// Every content judged to be open as a saved panel JSON document.
    pub(crate) fn all_open_panel(&self) -> Vec<String> {
        let known = self.known();
        known
            .iter()
            .filter(|(_, verdict)| verdict.panel)
            .map(|(content, _)| content.clone())
            .collect()
    }

    /// Rises with every new answer.
    pub(crate) fn moved(&self) -> u64 {
        self.moved.load(Ordering::Acquire)
    }

    /// Judge `bytes`, when they are those of `content`. A text the rule cannot
    /// read to the end of its tags is not open. Returns the plain-text verdict.
    pub(crate) fn judge(&self, content: &str, bytes: &[u8]) -> Option<bool> {
        if crate::cancel::is_over() {
            return None;
        }
        if content != content_id(bytes) {
            return None;
        }
        let verdict = read_bytes(bytes);
        if let Some(path) = &self.path {
            let mut slot = self.file.lock().unwrap_or_else(PoisonError::into_inner);
            if crate::cancel::is_over() {
                return None;
            }
            {
                let mut known = self.known();
                if crate::cancel::is_over() {
                    return None;
                }
                known.insert(content.to_owned(), verdict);
            }
            self.moved.fetch_add(1, Ordering::AcqRel);
            if slot.is_none() {
                match open(path) {
                    Ok((conn, _)) => *slot = Some(conn),
                    Err(error) => {
                        tracing::warn!(
                            kind = error.kind(),
                            "which texts are private is not kept on this device"
                        );
                    }
                }
            }
            if let Some(file) = slot.as_ref() {
                let kept = file.execute(
                    "INSERT OR REPLACE INTO judged (content, rule, open, recording, panel) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        content,
                        RULE,
                        verdict.text,
                        verdict.recording,
                        verdict.panel
                    ],
                );
                if let Err(error) = kept {
                    tracing::warn!(
                        kind = sqlite_error_kind(&error),
                        "an answer about a text is not kept on this device"
                    );
                }
            }
        } else {
            if crate::cancel::is_over() {
                return None;
            }
            self.known().insert(content.to_owned(), verdict);
            self.moved.fetch_add(1, Ordering::AcqRel);
        }
        Some(verdict.text)
    }

    /// Judge a batch of `(content, bytes)` pairs, verifying each SHA-256 content
    /// id and parsing its verdict outside the locks, then persisting all new
    /// verdicts in one SQLite transaction. Reports both newly judged in-memory
    /// contents and how many were durably persisted. Never opens or creates the
    /// backing SQLite file when nothing new is judged or when an active thread
    /// deadline has already expired.
    pub(crate) fn judge_batch(&self, items: &[(String, Vec<u8>)]) -> BatchOutcome {
        let mut evaluated: Vec<(String, Verdict)> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for (content, bytes) in items {
            if crate::cancel::is_over() {
                return BatchOutcome::default();
            }
            if content == EMPTY || !seen.insert(content.as_str()) {
                continue;
            }
            if content.as_str() != content_id(bytes) {
                continue;
            }
            evaluated.push((content.clone(), read_bytes(bytes)));
        }
        if evaluated.is_empty() || crate::cancel::is_over() {
            return BatchOutcome::default();
        }
        // Fast path: skip the file lock entirely when every item is already known.
        {
            let known = self.known();
            if evaluated
                .iter()
                .all(|(content, _)| known.contains_key(content.as_str()))
            {
                return BatchOutcome::default();
            }
        }
        if let Some(path) = &self.path {
            // Acquire `self.file` before committing into `self.known` so a
            // caller cancelled while waiting on the database mutex aborts
            // cleanly without opening `private.db`, writing rows, or stranding
            // unpersisted entries in memory.
            let mut slot = self.file.lock().unwrap_or_else(PoisonError::into_inner);
            if crate::cancel::is_over() {
                return BatchOutcome::default();
            }
            let mut fresh: Vec<(String, Verdict)> = Vec::new();
            {
                let mut known = self.known();
                if crate::cancel::is_over() {
                    return BatchOutcome::default();
                }
                for (content, verdict) in evaluated {
                    if let std::collections::hash_map::Entry::Vacant(entry) = known.entry(content) {
                        let key = entry.key().clone();
                        entry.insert(verdict);
                        fresh.push((key, verdict));
                    }
                }
            }
            if fresh.is_empty() {
                return BatchOutcome::default();
            }
            let judged = fresh.len();
            self.moved
                .fetch_add(u64::try_from(judged).unwrap_or(u64::MAX), Ordering::AcqRel);
            if slot.is_none() {
                match open(path) {
                    Ok((conn, _)) => *slot = Some(conn),
                    Err(error) => {
                        tracing::warn!(
                            kind = error.kind(),
                            "which texts are private is not kept on this device"
                        );
                    }
                }
            }
            let persisted = if let Some(file) = slot.as_mut() {
                match persist_batch(file, &fresh) {
                    Ok(()) => judged,
                    Err(error) => {
                        tracing::warn!(
                            kind = sqlite_error_kind(&error),
                            "answers about texts are not kept on this device"
                        );
                        0
                    }
                }
            } else {
                0
            };
            return BatchOutcome { judged, persisted };
        }

        if crate::cancel::is_over() {
            return BatchOutcome::default();
        }
        let mut fresh = 0usize;
        {
            let mut known = self.known();
            for (content, verdict) in evaluated {
                if let std::collections::hash_map::Entry::Vacant(entry) = known.entry(content) {
                    entry.insert(verdict);
                    fresh += 1;
                }
            }
        }
        if fresh == 0 {
            return BatchOutcome::default();
        }
        self.moved
            .fetch_add(u64::try_from(fresh).unwrap_or(u64::MAX), Ordering::AcqRel);
        BatchOutcome {
            judged: fresh,
            persisted: fresh,
        }
    }
}

fn persist_batch(file: &mut Connection, rows: &[(String, Verdict)]) -> rusqlite::Result<()> {
    let tx = file.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT OR REPLACE INTO judged (content, rule, open, recording, panel) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (content, verdict) in rows {
            stmt.execute(params![
                content,
                RULE,
                verdict.text,
                verdict.recording,
                verdict.panel
            ])?;
        }
    }
    tx.commit()
}

/// `sha256:<hex>` of `bytes`.
pub(crate) fn content_id(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn install_busy_handler(file: &mut Connection) -> rusqlite::Result<()> {
    let timeout = std::time::Duration::from_secs(2);
    let step = std::time::Duration::from_millis(10);
    let mut until: Option<std::time::Instant> = None;
    file.busy_handler(Some(move |tries: i32| {
        if crate::cancel::is_over() {
            return false;
        }
        let now = std::time::Instant::now();
        let end = if tries == 0 {
            let end = now + timeout;
            until = Some(end);
            end
        } else {
            until.unwrap_or(now)
        };
        if now >= end {
            return false;
        }
        let sleep_for = end.saturating_duration_since(now).min(step);
        std::thread::sleep(sleep_for);
        !crate::cancel::is_over()
    }))
}

fn open(path: &Path) -> Result<(Connection, HashMap<String, Verdict>), OpenError> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut file = Connection::open(path)?;
    install_busy_handler(&mut file)?;
    file.pragma_update(None, "journal_mode", "WAL")?;
    file.pragma_update(None, "synchronous", "NORMAL")?;
    file.execute_batch(SCHEMA)?;
    // Upgrade v1/v2 tables created before per-role columns existed.
    let _ = file.execute(
        "ALTER TABLE judged ADD COLUMN recording INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let _ = file.execute(
        "ALTER TABLE judged ADD COLUMN panel INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let known = {
        let mut rows =
            file.prepare("SELECT content, open, recording, panel FROM judged WHERE rule = ?1")?;
        let rows = rows.query_map([RULE], |row| {
            Ok((
                row.get(0)?,
                Verdict {
                    text: row.get(1)?,
                    recording: row.get(2)?,
                    panel: row.get(3)?,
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
    fn v1_and_v2_databases_upgrade_and_rejudge_under_rule_3() {
        const { assert!(RULE >= 3) };
        let home = tempfile::tempdir().expect("home");

        // v1 schema (no document/recording/panel columns)
        let v1_path = home.path().join("state").join("v1.db");
        std::fs::create_dir_all(v1_path.parent().expect("dir")).expect("dir");
        let db = Connection::open(&v1_path).expect("v1 db");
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

        let upgraded = Judgements::at(Some(&v1_path));
        assert_eq!(upgraded.open(&cid), None, "v1 row must be invalidated");
        assert_eq!(upgraded.judge(&cid, bytes), Some(false));

        // v2 schema (had `document` column and cached a single verdict for panel-shaped JSON)
        let v2_path = home.path().join("state").join("v2.db");
        let db = Connection::open(&v2_path).expect("v2 db");
        db.execute_batch(
            "CREATE TABLE judged (content TEXT PRIMARY KEY, rule INTEGER NOT NULL, \
             open INTEGER NOT NULL, document INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID",
        )
        .expect("v2 schema");
        let panel_payload = br##"{"format":1,"panel_id":"p1","tags":["work"],"meta":{"tags":["private"]},"body":"#private"}"##;
        let pcid = content_id(panel_payload);
        db.execute(
            "INSERT INTO judged (content, rule, open, document) VALUES (?1, 2, 1, 1)",
            params![pcid],
        )
        .expect("v2 row");
        drop(db);

        let upgraded_v2 = Judgements::at(Some(&v2_path));
        assert_eq!(
            upgraded_v2.open_for("note.md", &pcid, Some(panel_payload.len() as u64)),
            None,
            "v2 row must be invalidated"
        );
        assert_eq!(upgraded_v2.judge(&pcid, panel_payload), Some(false));
        assert_eq!(
            upgraded_v2.open_for("note.md", &pcid, Some(panel_payload.len() as u64)),
            Some(false)
        );
        assert_eq!(
            upgraded_v2.open_for("x.panel.json", &pcid, Some(panel_payload.len() as u64)),
            Some(true)
        );
        drop(upgraded_v2);

        // Reload from disk and verify per-role verdicts persisted cleanly.
        let reloaded = Judgements::at(Some(&v2_path));
        assert_eq!(
            reloaded.open_for("note.md", &pcid, Some(panel_payload.len() as u64)),
            Some(false)
        );
        assert_eq!(
            reloaded.open_for("page.htm", &pcid, Some(panel_payload.len() as u64)),
            Some(false)
        );
        assert_eq!(
            reloaded.open_for("manifest.json", &pcid, Some(panel_payload.len() as u64)),
            Some(false)
        );
        assert_eq!(
            reloaded.open_for("recording.json", &pcid, Some(panel_payload.len() as u64)),
            Some(false)
        );
        assert_eq!(
            reloaded.open_for("x.panel.json", &pcid, Some(panel_payload.len() as u64)),
            Some(true)
        );
    }

    #[test]
    fn panel_shaped_json_never_bypasses_non_panel_filename_roles() {
        let payload = br##"{"format":1,"panel_id":"p1","tags":["work"],"meta":{"tags":["private"]},"body":"#private"}"##;
        let cid = content_id(payload);
        let size = Some(payload.len() as u64);

        // Direct judge_bytes checks across all five filename roles.
        for private_name in ["note.md", "page.htm", "manifest.json", "recording.json"] {
            assert!(
                !judge_bytes(private_name, payload),
                "{private_name} must classify as Private"
            );
        }
        assert!(
            judge_bytes("x.panel.json", payload),
            "x.panel.json must classify as Open"
        );

        // Order-independence against the same persistent private.db cache.
        for order in [
            [
                "x.panel.json",
                "note.md",
                "page.htm",
                "manifest.json",
                "recording.json",
            ],
            [
                "note.md",
                "x.panel.json",
                "manifest.json",
                "page.htm",
                "recording.json",
            ],
            [
                "manifest.json",
                "recording.json",
                "page.htm",
                "note.md",
                "x.panel.json",
            ],
        ] {
            let home = tempfile::tempdir().expect("home");
            let path = home.path().join("private.db");
            let judged = Judgements::at(Some(&path));
            let _ = judged.judge(&cid, payload);
            for name in order {
                let expected = name == "x.panel.json";
                assert_eq!(
                    judged.open_for(name, &cid, size),
                    Some(expected),
                    "in-memory order {order:?}, name {name}"
                );
            }
            drop(judged);
            let reopened = Judgements::at(Some(&path));
            for name in order {
                let expected = name == "x.panel.json";
                assert_eq!(
                    reopened.open_for(name, &cid, size),
                    Some(expected),
                    "reopened order {order:?}, name {name}"
                );
            }
        }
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
    fn judge_batch_persists_valid_items_skips_bad_and_stays_lazy_when_empty() {
        let home = tempfile::tempdir().expect("home");
        let path = home.path().join("private.db");
        let judged = Judgements::at(Some(&path));

        // Empty or all-invalid/empty-content batches must not create private.db.
        assert_eq!(judged.judge_batch(&[]), BatchOutcome::default());
        assert_eq!(
            judged.judge_batch(&[
                (content_id(b""), Vec::new()),
                (content_id(b"a"), b"wrong".to_vec()),
            ]),
            BatchOutcome::default()
        );
        assert!(!path.exists(), "no-op batch must not create private.db");
        assert_eq!(judged.moved(), 0);

        let open = b"Open words.\n".to_vec();
        let secret = b"Secret #private\n".to_vec();
        let panel =
            br##"{"format":1,"panel_id":"p1","tags":["work"],"state":{"body":"#private"}}"##
                .to_vec();
        let (open_cid, secret_cid, panel_cid) =
            (content_id(&open), content_id(&secret), content_id(&panel));
        let added = judged.judge_batch(&[
            (open_cid.clone(), open.clone()),
            (open_cid.clone(), open),
            (secret_cid.clone(), secret),
            (panel_cid.clone(), panel.clone()),
            (content_id(b"tampered"), b"other".to_vec()),
        ]);
        assert_eq!(
            added,
            BatchOutcome {
                judged: 3,
                persisted: 3,
            },
            "duplicates and mismatched hashes are skipped"
        );
        assert_eq!(judged.moved(), 3);
        assert!(path.exists());
        assert!(judged.has(&open_cid));
        assert!(judged.has(&secret_cid));
        assert!(judged.has(&panel_cid));
        // Second batch with already-known contents adds nothing and does not bump moved.
        assert_eq!(
            judged.judge_batch(&[(panel_cid.clone(), panel.clone())]),
            BatchOutcome::default()
        );
        assert_eq!(judged.moved(), 3);
        drop(judged);

        let reopened = Judgements::at(Some(&path));
        assert_eq!(reopened.open(&open_cid), Some(true));
        assert_eq!(reopened.open(&secret_cid), Some(false));
        assert_eq!(
            reopened.open_for("note.md", &panel_cid, Some(panel.len() as u64)),
            Some(false)
        );
        assert_eq!(
            reopened.open_for("board.panel.json", &panel_cid, Some(panel.len() as u64)),
            Some(true)
        );

        // When the backing path cannot be opened (e.g. a directory), verdicts
        // are recorded in memory with `persisted == 0` and sanitized error kind
        // contains no path.
        let blocked_dir = home.path().join("cannot_open_dir");
        std::fs::create_dir(&blocked_dir).expect("dir");
        let err = match super::open(&blocked_dir) {
            Ok(_) => panic!("directory cannot open"),
            Err(err) => err,
        };
        assert!(
            !err.kind().contains("cannot_open_dir") && !err.kind().contains('/'),
            "sanitized error kind must never embed paths: {}",
            err.kind()
        );
        let unwritable = Judgements::at(Some(&blocked_dir));
        let payload = b"In-memory only.\n".to_vec();
        let outcome = unwritable.judge_batch(&[(content_id(&payload), payload)]);
        assert_eq!(
            outcome,
            BatchOutcome {
                judged: 1,
                persisted: 0,
            }
        );
    }

    #[test]
    fn the_empty_file_is_open_and_without_a_file_nothing_is_lost_meanwhile() {
        let judged = Judgements::at(None);
        assert_eq!(judged.open(&content_id(b"")), Some(true));
        assert_eq!(judged.judge(&content_id(b"a"), b"a"), Some(true));
        assert_eq!(judged.open(&content_id(b"a")), Some(true));
        let mut open = judged.all_open_text();
        open.sort();
        let mut both = vec![content_id(b""), content_id(b"a")];
        both.sort();
        assert_eq!(open, both);
    }

    #[test]
    fn judge_batch_skips_db_open_and_persist_when_cancelled_while_waiting_on_file_lock() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let home = tempfile::tempdir().expect("home");
        let path = home.path().join("private.db");
        let judged = Arc::new(Judgements::at(Some(&path)));
        let bytes = b"Open words waiting behind file mutex.\n".to_vec();
        let cid = content_id(&bytes);

        let off = Arc::new(AtomicBool::new(false));
        let entering = Arc::new(AtomicBool::new(false));

        // Hold the database mutex while a foreground caller attempts `judge_batch`.
        let guard = judged.file.lock().expect("file lock");
        let worker_judged = Arc::clone(&judged);
        let worker_off = Arc::clone(&off);
        let worker_entering = Arc::clone(&entering);
        let worker_cid = cid.clone();
        let worker_bytes = bytes.clone();
        let handle = std::thread::spawn(move || {
            crate::with_deadline(
                Instant::now() + Duration::from_secs(60),
                worker_off,
                move || {
                    worker_entering.store(true, Ordering::Release);
                    worker_judged.judge_batch(&[(worker_cid, worker_bytes)])
                },
            )
        });
        while !entering.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        // Let the worker thread reach `self.file.lock()`, then cancel and release.
        std::thread::sleep(Duration::from_millis(20));
        off.store(true, Ordering::Release);
        drop(guard);

        let outcome = handle.join().expect("worker joined");
        assert_eq!(
            outcome,
            BatchOutcome::default(),
            "cancelled caller must not persist after acquiring file mutex"
        );
        assert!(
            !path.exists(),
            "cancelled caller must not create private.db after acquiring file mutex"
        );
        assert!(
            !judged.has(&cid),
            "cancelled caller must not strand unpersisted verdict in memory"
        );
        assert_eq!(judged.moved(), 0);

        // A subsequent uncancelled call creates private.db and persists cleanly.
        let persisted = judged.judge_batch(&[(cid.clone(), bytes)]);
        assert_eq!(
            persisted,
            BatchOutcome {
                judged: 1,
                persisted: 1,
            }
        );
        assert!(path.exists());
        assert!(judged.has(&cid));
    }
}
