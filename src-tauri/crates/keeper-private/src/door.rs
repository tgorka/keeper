//! Where a call from the socket meets a domain's rows and texts.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
    ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase, WindowState,
};
use serde_json::{json, Map, Value};
use tokio::sync::watch;

use crate::cancel;
use crate::hidden::{unread_entries, Hidden, Roles, Unread};
use crate::judged::{Judgements, MOST};
use crate::rows::{Rows, TABLES};
use crate::sql::{self, Told};
use crate::told::{
    all_ids, cmp_decimal, filter_evidence_snapshot, filter_files_history, is_canonical_decimal,
    is_positive_decimal, prev_decimal, validate_event_ops, validate_history_event, EntryHistory,
    HistoryQuery, HistoryReplay, Sight,
};
use crate::{let_in, Agreement};

/// Reads texts of a domain's files, for judging them alone.
pub trait Texts: Send + Sync {
    /// The bytes of `content`, of the entry `entry`, when they are on this
    /// device and at most `most`. Asks no server.
    fn here(&self, at: At<'_>, content: &str, most: u64) -> Option<Vec<u8>>;
    /// The same, brought here from the server.
    fn fetch(&self, at: At<'_>, content: &str, size: u64, most: u64) -> Option<Vec<u8>>;
}

/// An entry of a domain of a server.
#[derive(Clone, Copy, Debug)]
pub struct At<'a> {
    pub server: &'a str,
    pub domain: &'a str,
    pub entry: &'a str,
}

/// Where a synced notes vault lives inside a domain's drive.
#[derive(Clone, Copy, Debug)]
pub struct NoteVault<'a> {
    pub drive: &'a str,
    pub subfolder: &'a str,
    pub default_template: Option<&'a str>,
}

/// Of a composition without files: nothing can be read, so whatever can hold a
/// tag stays unread.
struct NoTexts;

impl Texts for NoTexts {
    fn here(&self, _: At<'_>, _: &str, _: u64) -> Option<Vec<u8>> {
        None
    }
    fn fetch(&self, _: At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
        None
    }
}

/// How long one call judges what is on this device.
const LOOKS: Duration = Duration::from_millis(250);
/// After a foreground call hits [`LOOKS`] on an unchanged replica revision,
/// wait this long before running another foreground local scan on the same
/// revision so multi-query calls (such as chunked `graph.search`) do not burn
/// their deadline re-scanning on every SQL chunk while background warming runs.
const RELOOK: Duration = Duration::from_secs(2);
/// Maximum local files accumulated before flushing one SQLite transaction.
const JUDGE_BATCH: usize = 128;
/// Maximum raw file bytes buffered in memory before flushing one batch.
const JUDGE_BATCH_BYTES: usize = 8 * 1024 * 1024;
/// How many files one call has brought, how large they may be and how long it
/// goes on starting another one.
const FETCHES: usize = 4;
/// How many explicitly referenced unread files a single change-admission check
/// (`Door::names_a_change`) may fetch and judge (bounded by `MOST` and
/// `FETCH_LOOKS`).
const REMOTE_QUERY_FETCHES: usize = 32;
const FETCH_MOST: u64 = 1024 * 1024;
const FETCH_LOOKS: Duration = Duration::from_secs(2);
/// How long nothing is asked for after the server gave nothing.
const RESTS: Duration = Duration::from_secs(1);
/// How long a text that was not on this device is not looked for again.
const AWAY: Duration = Duration::from_millis(200);
/// How often a statement is read again when the rows moved under it.
const AGAIN: usize = 5;

/// Outcome of one quiet local background warming pass over a domain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Warmed {
    /// Number of previously unjudged local contents newly judged in memory.
    pub judged: usize,
    /// Number of newly judged contents durably persisted to `private.db`
    /// (equals `judged` when no backing database is configured or all writes
    /// succeeded; lower when database open/write failed).
    pub persisted: usize,
    /// Number of unread taggable entries still unjudged after this pass.
    pub remaining: usize,
    /// Whether the pass stopped early because `stop` became true or the caller
    /// asked to stop between batches.
    pub stopped: bool,
}

/// Outcome of one bounded foreground `read_here` pass.
#[derive(Clone, Copy, Debug, Default)]
struct ReadHere {
    judged: bool,
    capped: bool,
    cancelled: bool,
}

/// Maximum pages walked when reconstructing one entry's full history.
const HISTORY_PAGES: usize = 64;
/// Maximum events requested per `files.history` page (`keeper-files-api::history::LIMIT_MAX`).
const HISTORY_LIMIT: usize = 100;
/// Maximum distinct entries kept in the incremental history replay cache.
const HISTORY_CACHE_MAX: usize = 512;

/// One reading of a domain's rows and what follows from it.
struct Kept {
    revision: Option<String>,
    rows: Arc<Rows>,
    judged: u64,
    hidden: Arc<Hidden>,
    /// When the last foreground `read_here` pass on this revision stopped early
    /// at [`LOOKS`].
    capped_at: Option<Instant>,
}

/// Cached chronological replay for one entry together with the continuity anchor
/// `(seq, event_id)` of the last event applied to `replay`. On refresh we query
/// from `after = seq - 1` and verify the first returned event has the exact same
/// `(seq, event_id)`; if not (e.g. the server was restored to an earlier sequence
/// or replaced history), we discard the cache and replay cleanly from `"0"`.
#[derive(Clone)]
struct CachedHistory {
    replay: HistoryReplay,
    last_event: (String, String),
}

/// Extracts `(seq, event_id)` from one `files.history` event item when valid
/// (canonical positive decimal `seq` and non-empty `id`), used to prove
/// continuity across page boundaries and incremental cache refreshes.
fn event_anchor(item: &Value) -> Option<(String, String)> {
    let event = item.get("event")?;
    let seq = event
        .get("seq")?
        .as_str()
        .filter(|s| is_positive_decimal(s))?;
    let id = event.get("id")?.as_str()?;
    if id.is_empty() {
        return None;
    }
    Some((seq.to_owned(), id.to_owned()))
}

/// Validates a single `files.history` response page against the contract:
/// `events` array within `limit`, canonical `scanned_through >= after_seq`,
/// strictly ascending event sequences `> after_seq` with valid `(seq, id)`,
/// non-empty validated `ops` arrays (matching `expected_entity` and `op_count`
/// when present), `scanned_through >= last_event.seq`, and `scanned_through ==
/// last_event.seq` when full (`events.len() == limit`).
fn validate_history_page<'a>(
    page: &'a Map<String, Value>,
    after_seq: &str,
    limit: usize,
    expected_entity: Option<&str>,
) -> Option<(&'a [Value], &'a str)> {
    if page.len() != 2 {
        return None;
    }
    let events = page.get("events")?.as_array()?;
    if events.len() > limit {
        return None;
    }
    let scanned_seq = page
        .get("scanned_through")?
        .as_str()
        .filter(|s| is_canonical_decimal(s))?;
    if cmp_decimal(scanned_seq, after_seq).is_lt() {
        return None;
    }
    let mut prev_seq = after_seq;
    for item in events {
        let item_obj = item.as_object()?;
        if item_obj.len() != 2 {
            return None;
        }
        let ev = validate_history_event(item_obj.get("event")?)?;
        if cmp_decimal(ev.seq, prev_seq).is_le() {
            return None;
        }
        let ops = item_obj.get("ops")?.as_array()?;
        let validated_ops = validate_event_ops(&ev, ops, expected_entity)?;
        let saw_entry = validated_ops
            .iter()
            .any(|map| map.get("entity_type").and_then(Value::as_str) == Some("entry"));
        if expected_entity.is_some() && !saw_entry {
            return None;
        }
        prev_seq = ev.seq;
    }
    if cmp_decimal(scanned_seq, prev_seq).is_lt() {
        return None;
    }
    if events.len() == limit && (events.is_empty() || scanned_seq != prev_seq) {
        return None;
    }
    Some((events.as_slice(), scanned_seq))
}

type Held = Arc<Mutex<Option<Kept>>>;
type HistoryCacheKey = (String, String, String);

struct Inner {
    judged: Judgements,
    texts: Arc<dyn Texts>,
    held: Mutex<HashMap<(String, String), Held>>,
    history_roles: Mutex<HashMap<HistoryCacheKey, CachedHistory>>,
    away: Mutex<HashMap<String, Instant>>,
    rests: Mutex<Option<Instant>>,
    /// Notes a person let into one conversation. Nothing fills it
    /// ([`crate::ONE_NOTE_FOR_ONE_CONVERSATION`]).
    agreed: Vec<Agreement>,
}

type LesserMap = HashMap<(String, String), Arc<Lesser>>;

/// Stands between whoever calls over the socket and the domains of this device.
#[derive(Clone)]
pub struct Door {
    inner: Arc<Inner>,
    /// The lesser replica of each domain, one for as long as its own is the same:
    /// what is worked out over one is kept by which replica it is.
    lesser: Arc<Mutex<LesserMap>>,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Door {
    /// A door that keeps what each text said at `kept` and reads texts through
    /// `texts`. Several share one, so that a text is judged once.
    #[must_use]
    pub fn new(kept: Option<&Path>, texts: Arc<dyn Texts>) -> Self {
        Self {
            inner: Arc::new(Inner {
                judged: Judgements::at(kept),
                texts,
                held: Mutex::default(),
                history_roles: Mutex::default(),
                away: Mutex::default(),
                rests: Mutex::default(),
                agreed: Vec::new(),
            }),
            lesser: Arc::default(),
        }
    }

    /// The door of a composition that gave none: no text can be read, so no file
    /// that can hold a tag is shown.
    #[must_use]
    pub fn unread() -> Self {
        Self::new(None, Arc::new(NoTexts))
    }

    /// `source` without what is left out of its domain on `server`.
    #[must_use]
    pub fn source(&self, server: &str, source: &Source) -> Source {
        let key = (server.to_owned(), source.database.clone());
        let mut all = lock(&self.lesser);
        let kept = all
            .get(&key)
            .filter(|kept| Arc::ptr_eq(&kept.inner, &source.replica));
        let lesser = match kept {
            Some(kept) => Arc::clone(kept),
            None => {
                let lesser = Arc::new(Lesser {
                    inner: Arc::clone(&source.replica),
                    door: Arc::clone(&self.inner),
                    server: server.to_owned(),
                    domain: source.database.clone(),
                });
                // What was kept of another replica of this name says nothing of it.
                lock(&self.inner.held).remove(&key);
                lock(&self.inner.history_roles)
                    .retain(|(s, d, _), _| !(s == &key.0 && d == &key.1));
                all.insert(key, Arc::clone(&lesser));
                lesser
            }
        };
        Source {
            replica: lesser,
            ..source.clone()
        }
    }

    /// Whether `text`, wherever it was read, may go out: it has no mark, and that
    /// can be told.
    #[must_use]
    pub fn open_text(&self, text: &str) -> bool {
        let content = crate::judged::content_id(text.as_bytes());
        let open = self.inner.judged.open(&content);
        open.or_else(|| self.inner.judged.judge(&content, text.as_bytes())) == Some(true)
    }

    /// Whether `input` names something that is left out of `source`: an id, a
    /// link, or a path with or without its drive. `changes` asks also for what
    /// lies in a folder it names. A file it names that nobody has read is read
    /// for this, from the server too.
    ///
    /// # Errors
    /// The rows could not be read: then nobody knows.
    pub fn names(
        &self,
        server: &str,
        source: &Source,
        input: &Value,
        changes: bool,
    ) -> Result<bool, ReplicaError> {
        let replica = source.replica.as_ref();
        let mut hidden = self.inner.current(server, &source.database, replica)?;
        let mut named = self.named(replica, &hidden, input, changes)?;
        let waits: Vec<Unread> = hidden
            .unread
            .iter()
            .filter(|unread| {
                named.contains(&unread.entry) || self.is_node_of(&hidden, &named, unread)
            })
            .cloned()
            .collect();
        if !waits.is_empty()
            && self
                .inner
                .bring(server, &source.database, &waits, MOST, waits.len())
        {
            hidden = self.inner.current(server, &source.database, replica)?;
            named = self.named(replica, &hidden, input, changes)?;
        }
        named.retain(|id| !let_in(&self.inner.agreed, id, None));
        Ok(!named.is_empty())
    }

    /// Whether a node was named, so that its unread file has to be read to tell.
    fn is_node_of(&self, hidden: &Hidden, named: &HashSet<String>, unread: &Unread) -> bool {
        let nodes = hidden.of_entry.get(&unread.entry);
        nodes.is_some_and(|nodes| nodes.iter().any(|node| named.contains(node)))
    }

    /// What of `input` is left out.
    fn named(
        &self,
        replica: &dyn Replica,
        hidden: &Hidden,
        input: &Value,
        changes: bool,
    ) -> Result<HashSet<String>, ReplicaError> {
        let mut ids = HashSet::new();
        all_ids(input, &mut ids);
        let mut named = hidden_among(replica, hidden, &ids)?;
        if changes {
            named.extend(ids.into_iter().filter(|id| hidden.holding.contains(id)));
        }
        paths(input, &mut |drive, path| {
            named.extend(hidden.at_path(drive, path).cloned());
            if changes && hidden.below_path(drive, path) {
                named.insert(path.to_owned());
            }
        });
        Ok(named)
    }

    /// Whether `content` of a file named `name` with optional `size` is known to
    /// be open under the shared rule. Returns `false` if private, unknown, or not
    /// yet judged.
    #[must_use]
    pub fn is_content_open(&self, name: &str, content: &str, size: Option<u64>) -> bool {
        self.inner.judged.open_for(name, content, size) == Some(true)
    }

    /// Whether `content` was already judged not open under every role (text,
    /// recording JSON, and saved panel JSON), regardless of its file's current name.
    #[must_use]
    pub fn is_content_known_private(&self, content: &str) -> bool {
        self.inner.judged.is_all_private(content)
    }

    /// [`Door::names`] of a note of `vault` that `input` names by its `path`,
    /// destination folder (`dest`), or effective `template` (explicit or
    /// `vault.default_template`). When `changes` is true, the vault root
    /// (`vault.subfolder` and its ancestors) is always checked as well so
    /// creating a note inside an initially empty private role folder is refused
    /// even without `dest`.
    ///
    /// # Errors
    /// The rows could not be read: then nobody knows.
    pub fn names_note(
        &self,
        server: &str,
        source: &Source,
        vault: NoteVault<'_>,
        input: &Value,
        changes: bool,
    ) -> Result<bool, ReplicaError> {
        self.look(server, source, |sight| {
            let matches =
                |rel: &str| note_is_private(sight.hidden, vault.drive, vault.subfolder, rel);
            if changes && matches("") {
                return true;
            }
            if input
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(matches)
            {
                return true;
            }
            if input
                .get("dest")
                .and_then(Value::as_str)
                .filter(|dest| !dest.trim_matches('/').is_empty())
                .is_some_and(matches)
            {
                return true;
            }
            let template = input
                .get("template")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|tpl| !tpl.is_empty())
                .or_else(|| {
                    vault
                        .default_template
                        .map(str::trim)
                        .filter(|tpl| !tpl.is_empty())
                });
            if let Some(tpl) = template {
                if matches(tpl) {
                    return true;
                }
                if !tpl.contains('/') && matches(&format!("templates/{tpl}")) {
                    return true;
                }
            }
            false
        })
    }

    /// [`Door::without`] of an answer about the notes of a vault in `drive`
    /// rooted at `subfolder` (`""` for the drive root).
    ///
    /// # Errors
    /// The rows could not be read: then nobody knows.
    pub fn without_notes(
        &self,
        server: &str,
        source: &Source,
        drive: &str,
        subfolder: &str,
        answer: Value,
    ) -> Result<Option<Value>, ReplicaError> {
        self.look(server, source, |sight| {
            without_notes(&answer, &|path| {
                note_is_private(sight.hidden, drive, subfolder, path)
            })
        })
    }

    /// Which of `notes`, vault-relative paths under `subfolder` of `drive`, are
    /// left out.
    ///
    /// # Errors
    /// The rows could not be read: then nobody knows.
    pub fn notes_left_out(
        &self,
        server: &str,
        source: &Source,
        drive: &str,
        subfolder: &str,
        notes: &[&str],
    ) -> Result<HashSet<String>, ReplicaError> {
        self.look(server, source, |sight| {
            let left = notes
                .iter()
                .filter(|path| note_is_private(sight.hidden, drive, subfolder, path));
            left.map(|path| (*path).to_owned()).collect()
        })
    }

    /// `answer` without what in it says something of what is left out; `None`
    /// when it is about that itself.
    ///
    /// # Errors
    /// The rows could not be read: then nobody knows.
    pub fn without(
        &self,
        server: &str,
        source: &Source,
        answer: Value,
    ) -> Result<Option<Value>, ReplicaError> {
        self.look(server, source, |sight| sight.without(answer))
    }

    /// Whether nothing at all is left out of `source`: then what reads it whole
    /// may run for anybody.
    ///
    /// # Errors
    /// The rows could not be read.
    pub fn leaves_out_nothing(&self, server: &str, source: &Source) -> Result<bool, ReplicaError> {
        self.look(server, source, |sight| sight.hidden.nothing())
    }

    /// Whether `input` names a proposal or an event, by its id, that says something
    /// of what is left out of `source`: who decides on one has to be the person.
    ///
    /// # Errors
    /// The rows could not be read: then nobody knows.
    pub fn names_a_change(
        &self,
        server: &str,
        source: &Source,
        input: &Value,
    ) -> Result<bool, ReplicaError> {
        let mut ids = HashSet::new();
        all_ids(input, &mut ids);
        if ids.is_empty() {
            return Ok(false);
        }
        let ids_json = json!(json!(ids).to_string());
        let replica = source.replica.as_ref();
        let mut hidden = self.inner.current(server, &source.database, replica)?;
        let lesser = self.source(server, source);
        for (table, id, ops_table) in [
            ("kg_proposals", "proposal_id", None),
            ("files_proposals", "proposal_id", None),
            ("kg_events", "id", Some("kg_event_ops")),
            ("files_events", "id", Some("files_event_ops")),
        ] {
            let Some(cols) = hidden.meta.columns.get(table) else {
                continue;
            };
            let has_op_count = ops_table.is_some() && cols.iter().any(|c| c == "op_count");
            let sql = if has_op_count {
                format!(
                    "SELECT count(*) AS many, coalesce(sum(op_count), 0) AS ops FROM {table} \
                     WHERE {id} IN (SELECT value FROM json_each(?1))"
                )
            } else {
                format!(
                    "SELECT count(*) AS many, 0 AS ops FROM {table} \
                     WHERE {id} IN (SELECT value FROM json_each(?1))"
                )
            };
            let ops_sql = ops_table
                .filter(|t| hidden.meta.columns.contains_key(*t))
                .map(|t| {
                    format!(
                        "SELECT count(*) AS many FROM {t} \
                         WHERE event_id IN (SELECT value FROM json_each(?1))"
                    )
                });
            let counts = |r: &dyn Replica| -> Result<[Option<i64>; 3], ReplicaError> {
                cancel::check()?;
                let rows = r.query(&sql, std::slice::from_ref(&ids_json))?;
                let many = rows.first().and_then(|row| row.get("many")?.as_i64());
                let ops = rows.first().and_then(|row| row.get("ops")?.as_i64());
                let op_rows = match &ops_sql {
                    Some(q) => {
                        cancel::check()?;
                        let rows = r.query(q, std::slice::from_ref(&ids_json))?;
                        rows.first().and_then(|row| row.get("many")?.as_i64())
                    }
                    None => Some(0),
                };
                Ok([many, ops, op_rows])
            };
            if counts(replica)? != counts(lesser.replica.as_ref())? {
                if !hidden.unread.is_empty() {
                    let referenced = change_referenced_ids(replica, &hidden, table, &ids_json)?;
                    let labelled = labelled_entries(replica, &hidden)?;
                    let waits = unread_matching(&hidden, &labelled, &referenced);
                    if !waits.is_empty()
                        && self.inner.bring(
                            server,
                            &source.database,
                            &waits,
                            MOST,
                            waits.len().min(REMOTE_QUERY_FETCHES),
                        )
                    {
                        hidden = self.inner.current(server, &source.database, replica)?;
                        if counts(replica)? == counts(lesser.replica.as_ref())? {
                            continue;
                        }
                    }
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// How many files of `source` are left out for want of having been read, in
    /// `folder` or in all of it. For a folder a few of them are read first.
    ///
    /// # Errors
    /// The rows could not be read.
    pub fn unread_in(
        &self,
        server: &str,
        source: &Source,
        folder: Option<&str>,
    ) -> Result<usize, ReplicaError> {
        let replica = source.replica.as_ref();
        let of = |hidden: &Hidden| -> Vec<Unread> {
            let unread = hidden.unread.iter();
            unread
                .filter(|unread| folder.is_none() || unread.parent.as_deref() == folder)
                .cloned()
                .collect()
        };
        let mut unread = of(self
            .inner
            .current(server, &source.database, replica)?
            .as_ref());
        if folder.is_some()
            && !unread.is_empty()
            && self
                .inner
                .bring(server, &source.database, &unread, FETCH_MOST, FETCHES)
        {
            unread = of(self
                .inner
                .current(server, &source.database, replica)?
                .as_ref());
        }
        Ok(unread.len())
    }

    /// Read what of `source` nobody has read yet (excluding labelled entries,
    /// which must not be fetched), for at most `most` time: for what goes over
    /// a whole drive again and again. How many are left.
    ///
    /// # Errors
    /// The rows could not be read.
    pub fn read_all(
        &self,
        server: &str,
        source: &Source,
        most: Duration,
    ) -> Result<usize, ReplicaError> {
        let (started, replica) = (Instant::now(), source.replica.as_ref());
        loop {
            cancel::check()?;
            let hidden = self.inner.current(server, &source.database, replica)?;
            let labelled = labelled_entries(replica, &hidden)?;
            let waits: Vec<Unread> = hidden
                .unread
                .iter()
                .filter(|unread| {
                    !labelled.contains(&unread.entry)
                        && unread
                            .size
                            .is_some_and(|size| size <= MOST.min(unread.max_bytes))
                })
                .take(FETCHES)
                .cloned()
                .collect();
            let remaining = most.saturating_sub(started.elapsed());
            if waits.is_empty()
                || remaining.is_zero()
                || !self.inner.bring_for(
                    server,
                    &source.database,
                    &waits,
                    MOST,
                    waits.len(),
                    remaining,
                )
            {
                return Ok(hidden.unread.len());
            }
        }
    }

    /// Read what of `drive` in `source` nobody has read yet (excluding labelled
    /// entries, which must not be fetched), for at most `most` time. How many
    /// unread entries remain in `drive`.
    ///
    /// # Errors
    /// The rows could not be read.
    pub fn read_drive(
        &self,
        server: &str,
        source: &Source,
        drive: &str,
        most: Duration,
    ) -> Result<usize, ReplicaError> {
        let (started, replica) = (Instant::now(), source.replica.as_ref());
        let want = keeper_paths::names::name_fold(drive);
        loop {
            cancel::check()?;
            let hidden = self.inner.current(server, &source.database, replica)?;
            let labelled = labelled_entries(replica, &hidden)?;
            let drive_unread: Vec<Unread> = hidden
                .unread
                .iter()
                .filter(|unread| {
                    unread
                        .drive
                        .as_deref()
                        .is_some_and(|d| keeper_paths::names::name_fold(d) == want)
                })
                .cloned()
                .collect();
            let waits: Vec<Unread> = drive_unread
                .iter()
                .filter(|unread| {
                    !labelled.contains(&unread.entry)
                        && unread
                            .size
                            .is_some_and(|size| size <= MOST.min(unread.max_bytes))
                })
                .take(FETCHES)
                .cloned()
                .collect();
            let remaining = most.saturating_sub(started.elapsed());
            if waits.is_empty()
                || remaining.is_zero()
                || !self.inner.bring_for(
                    server,
                    &source.database,
                    &waits,
                    MOST,
                    waits.len(),
                    remaining,
                )
            {
                return Ok(drive_unread.len());
            }
        }
    }

    /// Judge a few of `versions` of `entry` named `name` (a content and its size)
    /// that nobody has judged, the first ones first.
    pub fn read_versions(
        &self,
        server: &str,
        domain: &str,
        entry: &str,
        name: &str,
        versions: &[(String, u64)],
    ) {
        let max_bytes = crate::hidden::max_bytes_for(name);
        let waits: Vec<Unread> = versions
            .iter()
            .filter(|(content, size)| {
                *size <= max_bytes
                    && self
                        .inner
                        .judged
                        .open_for(name, content, Some(*size))
                        .is_none()
            })
            .map(|(content, size)| Unread {
                entry: entry.to_owned(),
                drive: None,
                parent: None,
                content: content.clone(),
                size: Some(*size),
                max_bytes,
            })
            .collect();
        self.inner
            .bring(server, domain, &waits, FETCH_MOST.min(max_bytes), FETCHES);
    }

    /// Quietly judge unread taggable files of `source` that are already present
    /// on this device using this door's configured [`Texts`] (`Texts::here`
    /// only — never contacts the server).
    ///
    /// # Errors
    /// The replica's `files_entries` rows could not be read.
    pub fn warm_here(
        &self,
        server: &str,
        source: &Source,
        stop: &AtomicBool,
        between_batches: impl FnMut() -> bool,
    ) -> Result<Warmed, ReplicaError> {
        self.warm_here_with(
            server,
            source,
            self.inner.texts.as_ref(),
            stop,
            between_batches,
        )
    }

    /// Quietly judge unread taggable files of `source` that are already present
    /// on this device using `texts` (`Texts::here` only — never contacts the
    /// server).
    ///
    /// Reads live file rows without blocking foreground queries, processes
    /// local files in bounded batches (`JUDGE_BATCH` / `JUDGE_BATCH_BYTES`),
    /// persists each batch in a single SQLite transaction, and invokes
    /// `between_batches` after each persisted batch. Stops early (flushing any
    /// bytes already read) whenever `stop` becomes `true` or `between_batches`
    /// returns `false`.
    ///
    /// # Errors
    /// The replica's `files_entries` rows could not be read.
    pub fn warm_here_with(
        &self,
        server: &str,
        source: &Source,
        texts: &dyn Texts,
        stop: &AtomicBool,
        mut between_batches: impl FnMut() -> bool,
    ) -> Result<Warmed, ReplicaError> {
        if stop.load(Ordering::Relaxed) {
            return Ok(Warmed {
                stopped: true,
                ..Warmed::default()
            });
        }
        let domain = &source.database;
        let replica = source.replica.as_ref();
        let unread = self.inner.unread_for_warm(server, domain, replica)?;
        if unread.is_empty() {
            return Ok(Warmed::default());
        }
        let mut batch: Vec<(String, Vec<u8>)> = Vec::with_capacity(JUDGE_BATCH);
        let mut batch_seen: HashSet<String> = HashSet::with_capacity(JUDGE_BATCH);
        let mut batch_bytes: usize = 0;
        let mut attempts: usize = 0;
        let mut judged: usize = 0;
        let mut persisted: usize = 0;
        let mut stopped = false;

        for item in &unread {
            if stop.load(Ordering::Relaxed) {
                stopped = true;
                break;
            }
            if self.inner.judged.has(&item.content) || batch_seen.contains(item.content.as_str()) {
                continue;
            }
            let at = At {
                server,
                domain,
                entry: &item.entry,
            };
            attempts += 1;
            if let Some(bytes) = texts.here(at, &item.content, item.max_bytes) {
                batch_bytes = batch_bytes.saturating_add(bytes.len());
                batch_seen.insert(item.content.clone());
                batch.push((item.content.clone(), bytes));
            }
            if batch.len() >= JUDGE_BATCH
                || batch_bytes >= JUDGE_BATCH_BYTES
                || attempts >= JUDGE_BATCH
            {
                if !batch.is_empty() {
                    let out = self.inner.judged.judge_batch(&batch);
                    judged += out.judged;
                    persisted += out.persisted;
                    batch.clear();
                    batch_seen.clear();
                    batch_bytes = 0;
                }
                attempts = 0;
                if stop.load(Ordering::Relaxed) || !between_batches() {
                    stopped = true;
                    break;
                }
            }
        }
        if !batch.is_empty() {
            let out = self.inner.judged.judge_batch(&batch);
            judged += out.judged;
            persisted += out.persisted;
        }
        let remaining = unread
            .iter()
            .filter(|item| !self.inner.judged.has(&item.content))
            .count();
        Ok(Warmed {
            judged,
            persisted,
            remaining,
            stopped,
        })
    }

    /// See with what is left out of `source` now.
    fn look<T>(
        &self,
        server: &str,
        source: &Source,
        see: impl FnOnce(&Sight<'_>) -> T,
    ) -> Result<T, ReplicaError> {
        let hidden = self
            .inner
            .current(server, &source.database, source.replica.as_ref())?;
        Ok(see(&Sight {
            hidden: &hidden,
            judged: &self.inner.judged,
            also: HashSet::new(),
            from_elsewhere: false,
        }))
    }
}

impl Inner {
    /// What is left out of the rows as they are now, for what no statement
    /// checks afterwards.
    fn current(
        &self,
        server: &str,
        domain: &str,
        replica: &dyn Replica,
    ) -> Result<Arc<Hidden>, ReplicaError> {
        cancel::check()?;
        let (_, now) = replica.query_at("SELECT 1 AS one FROM sqlite_master LIMIT 0", &[])?;
        cancel::check()?;
        let moved = {
            let held = self.held(server, domain);
            let kept = lock(&held);
            now != kept.as_ref().and_then(|kept| kept.revision.clone())
        };
        let (hidden, _) = self.hidden(server, domain, replica, moved)?;
        Ok(hidden)
    }

    fn held(&self, server: &str, domain: &str) -> Held {
        let key = (server.to_owned(), domain.to_owned());
        Arc::clone(lock(&self.held).entry(key).or_default())
    }

    /// Unread live taggable entries for quiet background warming. Reuses cached
    /// `Rows` when the replica revision matches (dropping the per-domain lock
    /// immediately), otherwise queries only `files_entries` live file rows.
    fn unread_for_warm(
        &self,
        server: &str,
        domain: &str,
        replica: &dyn Replica,
    ) -> Result<Vec<Unread>, ReplicaError> {
        let (_, now) = replica.query_at("SELECT 1 AS one FROM sqlite_master LIMIT 0", &[])?;
        let cached_rows = if now.is_some() {
            let held = self.held(server, domain);
            let kept = lock(&held);
            kept.as_ref()
                .filter(|kept| kept.revision == now)
                .map(|kept| Arc::clone(&kept.rows))
        } else {
            None
        };
        if let Some(rows) = cached_rows {
            return Ok(unread_entries(&rows.entries, &self.judged));
        }
        let live_files = Rows::live_files(replica)?;
        Ok(unread_entries(&live_files, &self.judged))
    }

    /// What is left out of the domain and the replica revision it was built at,
    /// captured together as one atomic snapshot.
    fn hidden(
        &self,
        server: &str,
        domain: &str,
        replica: &dyn Replica,
        moved: bool,
    ) -> Result<(Arc<Hidden>, Option<String>), ReplicaError> {
        cancel::check()?;
        let held = self.held(server, domain);
        let mut kept = lock(&held);
        let judged = self.judged.moved();
        // Where a replica does not tell its revision, nothing is kept.
        let stands = kept
            .as_ref()
            .filter(|kept| kept.revision.is_some() && !moved);
        if let Some(stands) = stands {
            let cooling = stands.capped_at.is_some_and(|at| at.elapsed() < RELOOK);
            if stands.judged == judged {
                if stands.hidden.unread.is_empty() || cooling {
                    return Ok((Arc::clone(&stands.hidden), stands.revision.clone()));
                }
                cancel::check()?;
                let looked = self.read_here(server, domain, &stands.hidden.unread);
                if looked.cancelled {
                    return Err(cancel::too_long());
                }
                let capped_at = looked.capped.then(Instant::now);
                // Re-read the counter after `read_here`: a concurrent warmer may
                // have published verdicts while `read_here` ran so `looked.judged`
                // was false even though `judged.moved()` advanced.
                if !looked.judged && self.judged.moved() == stands.judged {
                    let result = (Arc::clone(&stands.hidden), stands.revision.clone());
                    if let Some(entry) = kept.as_mut() {
                        entry.capped_at = capped_at;
                    }
                    return Ok(result);
                }
                cancel::check()?;
                let rows = Arc::clone(&stands.rows);
                let revision = stands.revision.clone();
                // Stamp `Kept.judged` with the generation captured *before*
                // `Hidden::of` so any concurrent judgement made during rebuild
                // still invalidates the snapshot on the next read.
                let built_at = self.judged.moved();
                let hidden = Arc::new(Hidden::of(&rows, &self.judged));
                *kept = Some(Kept {
                    revision: revision.clone(),
                    rows,
                    judged: built_at,
                    hidden: Arc::clone(&hidden),
                    capped_at,
                });
                return Ok((hidden, revision));
            }
            cancel::check()?;
            let rows = Arc::clone(&stands.rows);
            let revision = stands.revision.clone();
            let mut capped_at = stands.capped_at.filter(|at| at.elapsed() < RELOOK);
            let mut built_at = self.judged.moved();
            let mut hidden = Hidden::of(&rows, &self.judged);
            if !hidden.unread.is_empty() && capped_at.is_none() {
                cancel::check()?;
                let looked = self.read_here(server, domain, &hidden.unread);
                if looked.cancelled {
                    return Err(cancel::too_long());
                }
                capped_at = looked.capped.then(Instant::now);
                if looked.judged || self.judged.moved() != built_at {
                    cancel::check()?;
                    built_at = self.judged.moved();
                    hidden = Hidden::of(&rows, &self.judged);
                }
            }
            let hidden = Arc::new(hidden);
            *kept = Some(Kept {
                revision: revision.clone(),
                rows,
                judged: built_at,
                hidden: Arc::clone(&hidden),
                capped_at,
            });
            return Ok((hidden, revision));
        }
        cancel::check()?;
        let (rows, revision) = Rows::read(replica)?;
        cancel::check()?;
        let rows = Arc::new(rows);
        let mut built_at = self.judged.moved();
        let mut hidden = Hidden::of(&rows, &self.judged);
        let mut capped_at = None;
        if !hidden.unread.is_empty() {
            cancel::check()?;
            let looked = self.read_here(server, domain, &hidden.unread);
            if looked.cancelled {
                return Err(cancel::too_long());
            }
            capped_at = looked.capped.then(Instant::now);
            if looked.judged || self.judged.moved() != built_at {
                cancel::check()?;
                built_at = self.judged.moved();
                hidden = Hidden::of(&rows, &self.judged);
            }
        }
        let hidden = Arc::new(hidden);
        *kept = Some(Kept {
            revision: revision.clone(),
            rows,
            judged: built_at,
            hidden: Arc::clone(&hidden),
            capped_at,
        });
        Ok((hidden, revision))
    }

    /// Judge what of `unread` is on this device, for a moment, persisting in
    /// batches. Reports whether anything was judged, whether the scan stopped
    /// early at [`LOOKS`], and whether a thread deadline cancelled it.
    fn read_here(&self, server: &str, domain: &str, unread: &[Unread]) -> ReadHere {
        let started = Instant::now();
        let mut judged = false;
        let mut capped = false;
        let mut batch: Vec<(String, Vec<u8>)> = Vec::new();
        let mut batch_seen: HashSet<String> = HashSet::new();
        let mut batch_bytes: usize = 0;

        for unread in unread {
            if cancel::is_over() {
                return ReadHere {
                    judged,
                    capped: false,
                    cancelled: true,
                };
            }
            if started.elapsed() > LOOKS {
                capped = true;
                break;
            }
            if self.judged.has(&unread.content) || batch_seen.contains(unread.content.as_str()) {
                continue;
            }
            let looked = lock(&self.away).get(&unread.content).copied();
            if looked.is_some_and(|at| at.elapsed() < AWAY) {
                continue;
            }
            let at = At {
                server,
                domain,
                entry: &unread.entry,
            };
            match self.texts.here(at, &unread.content, unread.max_bytes) {
                Some(bytes) => {
                    if cancel::is_over() {
                        return ReadHere {
                            judged,
                            capped: false,
                            cancelled: true,
                        };
                    }
                    batch_bytes = batch_bytes.saturating_add(bytes.len());
                    batch_seen.insert(unread.content.clone());
                    batch.push((unread.content.clone(), bytes));
                    if batch.len() >= JUDGE_BATCH || batch_bytes >= JUDGE_BATCH_BYTES {
                        judged |= self.judged.judge_batch(&batch).judged > 0;
                        batch.clear();
                        batch_seen.clear();
                        batch_bytes = 0;
                    }
                }
                None => {
                    if cancel::is_over() {
                        return ReadHere {
                            judged,
                            capped: false,
                            cancelled: true,
                        };
                    }
                    lock(&self.away).insert(unread.content.clone(), Instant::now());
                }
            }
        }
        if cancel::is_over() {
            return ReadHere {
                judged,
                capped: false,
                cancelled: true,
            };
        }
        if !batch.is_empty() {
            judged |= self.judged.judge_batch(&batch).judged > 0;
        }
        ReadHere {
            judged,
            capped,
            cancelled: false,
        }
    }

    /// Judge up to `count` of `unread`, each brought from the server where it is
    /// not here and at most `most` long. Whether anything was judged.
    fn bring(
        &self,
        server: &str,
        domain: &str,
        unread: &[Unread],
        most: u64,
        count: usize,
    ) -> bool {
        self.bring_for(server, domain, unread, most, count, FETCH_LOOKS)
    }

    /// Like [`Inner::bring`], bounding fetch starts to `budget.min(FETCH_LOOKS)`.
    fn bring_for(
        &self,
        server: &str,
        domain: &str,
        unread: &[Unread],
        most: u64,
        count: usize,
        budget: Duration,
    ) -> bool {
        let started = Instant::now();
        let look_limit = budget.min(FETCH_LOOKS);
        let mut judged = false;
        let mut seen_contents: HashSet<&str> = HashSet::new();
        let few = unread
            .iter()
            .filter(|unread| {
                unread
                    .size
                    .is_some_and(|size| size <= most.min(unread.max_bytes))
                    && !self.judged.has(&unread.content)
                    && seen_contents.insert(unread.content.as_str())
            })
            .take(count);
        for unread in few {
            if cancel::is_over() || started.elapsed() > look_limit {
                break;
            }
            if self.judged.has(&unread.content) {
                continue;
            }
            let bound = most.min(unread.max_bytes);
            let at = At {
                server,
                domain,
                entry: &unread.entry,
            };
            let mut bytes = self
                .texts
                .here(at, &unread.content, bound)
                .filter(|bytes| crate::judged::content_id(bytes) == unread.content);
            if bytes.is_none() {
                if lock(&self.rests).is_some_and(|at| at.elapsed() < RESTS) {
                    break;
                }
                let size = unread.size.unwrap_or(bound);
                bytes = self.texts.fetch(at, &unread.content, size, bound);
                *lock(&self.rests) = bytes.is_none().then(Instant::now);
            }
            if let Some(bytes) = bytes {
                judged |= self.judged.judge(&unread.content, &bytes).is_some();
            }
        }
        judged
    }
}

/// Whether a change puts the mark on something, or carries a text that has it.
fn marks(value: &Value) -> bool {
    use keeper_graph_protocol::private::{is_private, judge, Judged};
    match value {
        Value::String(text) => judge(text) == Judged::Private,
        Value::Array(all) => all.iter().any(marks),
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            let tag = matches!(key.as_str(), "tag" | "tags" | "keeper:tag" | "text");
            (tag && value.as_str().is_some_and(is_private))
                || (tag
                    && value
                        .as_array()
                        .is_some_and(|tags| tags.iter().filter_map(Value::as_str).any(is_private)))
                || marks(value)
        }),
        _ => false,
    }
}

/// Whether vault-relative `rel` inside `drive`'s `subfolder` is left out.
///
/// When `subfolder` is known (non-empty), resolves the exact drive path
/// (`subfolder` for `rel == ""`, `subfolder/rel` otherwise) and checks every
/// ancestor up to the drive root via [`Hidden::at_path`]. When `subfolder` is
/// empty, falls back to [`Hidden::ends_at_or_below`].
fn note_is_private(hidden: &Hidden, drive: &str, subfolder: &str, rel: &str) -> bool {
    let sub = subfolder.trim().trim_matches('/');
    let rel = rel.trim().trim_matches('/');
    if sub.is_empty() {
        return hidden.ends_at_or_below(drive, rel);
    }
    let full = if rel.is_empty() {
        sub.to_owned()
    } else {
        format!("{sub}/{rel}")
    };
    hidden.at_path(Some(drive), &full).is_some()
}

/// `answer` without the members of its lists whose `path` is `left` out; `None`
/// when it is about such a one itself.
fn without_notes(answer: &Value, left: &impl Fn(&str) -> bool) -> Option<Value> {
    match answer {
        Value::Array(all) => {
            let kept = all.iter().filter_map(|value| without_notes(value, left));
            Some(Value::Array(kept.collect()))
        }
        Value::Object(fields) => {
            let path = fields.get("path").and_then(Value::as_str);
            // A tag is called by its path, too, and has a count.
            if path.is_some_and(left) && !fields.contains_key("count") {
                return None;
            }
            let mut removed_rows = 0u64;
            let mut out = Map::with_capacity(fields.len());
            for (key, value) in fields {
                let had = if key == "rows" {
                    value.as_array().map(Vec::len)
                } else {
                    None
                };
                let filtered = without_notes(value, left)?;
                if let (Some(had), Some(now)) = (had, filtered.as_array().map(Vec::len)) {
                    removed_rows = u64::try_from(had.saturating_sub(now)).unwrap_or(u64::MAX);
                }
                out.insert(key.clone(), filtered);
            }
            if removed_rows > 0 {
                if let Some(total) = out.get("total").and_then(Value::as_u64) {
                    out.insert(
                        "total".to_owned(),
                        Value::from(total.saturating_sub(removed_rows)),
                    );
                }
            }
            Some(Value::Object(out))
        }
        other => Some(other.clone()),
    }
}

/// Whether a `files_entry_sources.sources` cell holds a non-empty array (as JSON
/// or as its text), failing closed on malformed or double-encoded non-null values.
fn non_empty_sources(cell: &Value) -> bool {
    let check_parsed = |value: &Value| match value {
        Value::Array(items) => !items.is_empty(),
        Value::Null => false,
        _ => true,
    };
    match cell {
        Value::String(text) => {
            serde_json::from_str::<Value>(text).map_or(true, |parsed| check_parsed(&parsed))
        }
        other => check_parsed(other),
    }
}

/// Entry ids that carry non-empty source labels (`files_entry_sources`) and must
/// not be fetched eagerly by drive passes.
fn labelled_entries(
    replica: &dyn Replica,
    hidden: &Hidden,
) -> Result<HashSet<String>, ReplicaError> {
    if !hidden.meta.columns.contains_key("files_entry_sources") {
        return Ok(HashSet::new());
    }
    cancel::check()?;
    let rows = replica.query("SELECT id, sources FROM files_entry_sources", &[])?;
    Ok(rows
        .into_iter()
        .filter(|row| row.get("sources").is_some_and(non_empty_sources))
        .filter_map(|row| row.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect())
}

/// Unread taggable files in `hidden` referenced directly by entry id, through
/// a bound node, or through their parent folder / folder node in `ids`,
/// excluding labelled entries so fetching them never trips [`Inner::rests`].
fn unread_matching(
    hidden: &Hidden,
    labelled: &HashSet<String>,
    ids: &HashSet<String>,
) -> Vec<Unread> {
    if hidden.unread.is_empty() || ids.is_empty() {
        return Vec::new();
    }
    let entry_or_node_named = |entry_id: &str| {
        ids.contains(entry_id)
            || hidden
                .of_entry
                .get(entry_id)
                .is_some_and(|nodes| nodes.iter().any(|node| ids.contains(node)))
    };
    hidden
        .unread
        .iter()
        .filter(|unread| {
            !labelled.contains(&unread.entry)
                && (entry_or_node_named(&unread.entry)
                    || unread.parent.as_deref().is_some_and(entry_or_node_named))
        })
        .cloned()
        .collect()
}

/// Collect ULIDs referenced by the matching proposal/event rows in `table`
/// (parsing JSON string columns so `all_ids` can traverse nested payloads).
fn change_referenced_ids(
    replica: &dyn Replica,
    hidden: &Hidden,
    table: &str,
    ids_json: &Value,
) -> Result<HashSet<String>, ReplicaError> {
    let (target_table, id_col, wanted): (&str, &str, &[&str]) = match table {
        "kg_proposals" | "files_proposals" => (table, "proposal_id", &["change"]),
        "kg_events" => (
            "kg_event_ops",
            "event_id",
            &["entity_id", "before_value", "after_value"],
        ),
        "files_events" => (
            "files_event_ops",
            "event_id",
            &["entity_id", "before_value", "after_value"],
        ),
        _ => return Ok(HashSet::new()),
    };
    let Some(cols) = hidden.meta.columns.get(target_table) else {
        return Ok(HashSet::new());
    };
    if !cols.iter().any(|c| c == id_col) {
        return Ok(HashSet::new());
    }
    let present: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|col| cols.iter().any(|c| c == col))
        .collect();
    if present.is_empty() {
        return Ok(HashSet::new());
    }
    let sql = format!(
        "SELECT {} FROM {target_table} WHERE {id_col} IN (SELECT value FROM json_each(?1))",
        present.join(", ")
    );
    cancel::check()?;
    let rows = replica.query(&sql, std::slice::from_ref(ids_json))?;
    let mut found = HashSet::new();
    for row in rows {
        for value in row.into_values() {
            let parsed = match value {
                Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
                other => other,
            };
            all_ids(&parsed, &mut found);
        }
    }
    Ok(found)
}

/// Every place `input` names, with its drive where it says one.
fn paths(input: &Value, found: &mut impl FnMut(Option<&str>, &str)) {
    match input {
        Value::Array(all) => all.iter().for_each(|value| paths(value, found)),
        Value::Object(fields) => {
            let of = |key: &str| fields.get(key).and_then(Value::as_str);
            for key in ["path", "folder"] {
                if let Some(path) = of(key) {
                    found(of("drive"), path);
                }
            }
            if let Some(to) = of("to") {
                found(of("to_drive").or_else(|| of("drive")), to);
            }
            if let (Some(drive), None, None) = (of("drive"), of("path"), of("folder")) {
                found(Some(drive), "");
            }
            fields.values().for_each(|value| paths(value, found));
        }
        _ => {}
    }
}

/// Those of `ids` that are left out: nodes, entries, and the relations and texts
/// of the map that belong to such a node.
fn hidden_among(
    replica: &dyn Replica,
    hidden: &Hidden,
    ids: &HashSet<String>,
) -> Result<HashSet<String>, ReplicaError> {
    let (known, other): (Vec<&String>, Vec<&String>) =
        ids.iter().partition(|id| hidden.meta.known.contains(*id));
    let mut out: HashSet<String> = known
        .into_iter()
        .filter(|id| hidden.nodes.contains(*id) || hidden.entries.contains(*id))
        .cloned()
        .collect();
    if hidden.nodes.is_empty() || other.is_empty() {
        return Ok(out);
    }
    for (table, sides) in [
        ("kg_edges", &["from_id", "to_id"][..]),
        ("kg_contents", &["owner_node_id"][..]),
    ] {
        if !hidden.meta.columns.contains_key(table) {
            continue;
        }
        cancel::check()?;
        let rows = replica.query(
            &format!(
                "SELECT id, {} FROM {table} WHERE id IN (SELECT value FROM json_each(?1))",
                sides.join(", ")
            ),
            &[json!(json!(other).to_string())],
        )?;
        for row in rows {
            let of = |key: &str| row.get(key).and_then(Value::as_str);
            let is_out = sides
                .iter()
                .filter_map(|side| of(side))
                .any(|node| hidden.nodes.contains(node));
            if let (true, Some(id)) = (is_out, of("id")) {
                out.insert(id.to_owned());
            }
        }
    }
    Ok(out)
}

/// A replica that has only what may go out over the socket.
struct Lesser {
    inner: Arc<dyn Replica>,
    door: Arc<Inner>,
    server: String,
    domain: String,
}

/// What some tables' statements need besides ([`Told`]), read when they do.
struct Asked<'a> {
    judged: &'a Judgements,
    hidden: &'a Hidden,
    replica: &'a dyn Replica,
}

impl Told for Asked<'_> {
    fn open_text_contents(&self) -> Vec<String> {
        self.judged.all_open_text()
    }

    fn open_recording_contents(&self) -> Vec<String> {
        self.judged.all_open_recording()
    }

    fn open_panel_contents(&self) -> Vec<String> {
        self.judged.all_open_panel()
    }

    fn telling_nothing(&self, table: &str) -> Vec<String> {
        if cancel::is_over() {
            return Vec::new();
        }
        let columns = if table == "jobs" {
            "id, input, result, note, error_sentence, effects"
        } else {
            "id, change"
        };
        let rows = match self
            .replica
            .query(&format!("SELECT {columns} FROM {table}"), &[])
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, table, "what these rows name is not known");
                return Vec::new();
            }
        };
        let sight = Sight {
            hidden: self.hidden,
            judged: self.judged,
            also: HashSet::new(),
            // A job names files alone; a proposal names what it would make, too.
            from_elsewhere: table == "jobs",
        };
        rows.into_iter()
            .filter_map(|mut row| {
                let id = row.remove("id")?.as_str()?.to_owned();
                let quiet = row.into_iter().all(|(_, value)| {
                    let value = match value {
                        Value::String(text) => {
                            serde_json::from_str(&text).unwrap_or(Value::String(text))
                        }
                        value => value,
                    };
                    !sight.tells(&value) && !marks(&value)
                });
                quiet.then_some(id)
            })
            .collect()
    }
}

fn moves() -> ReplicaError {
    ReplicaError::Client("the rows here moved while they were read: try again".to_owned())
}

impl Lesser {
    /// `sql` over the lesser tables of `hidden`.
    fn over(&self, sql: &str, hidden: &Hidden) -> Result<String, ReplicaError> {
        cancel::check()?;
        let asked = Asked {
            judged: &self.door.judged,
            hidden,
            replica: self.inner.as_ref(),
        };
        let rewritten = sql::over(sql, hidden, &asked).ok_or_else(|| {
            ReplicaError::Client("this statement is not one that reads".to_owned())
        })?;
        cancel::check()?;
        Ok(rewritten)
    }

    /// Read `sql` through `read`, which answers with the revision its rows are
    /// of, until that is the one what is left out was worked out for.
    fn steady<T>(
        &self,
        sql: &str,
        read: impl Fn(&str) -> Result<(T, Option<String>), ReplicaError>,
    ) -> Result<T, ReplicaError> {
        cancel::check()?;
        if !sql::concerns(sql) {
            let (rows, _) = read(sql)?;
            cancel::check()?;
            return Ok(rows);
        }
        let mut moved = false;
        for _ in 0..AGAIN {
            cancel::check()?;
            let (hidden, expected) =
                self.door
                    .hidden(&self.server, &self.domain, self.inner.as_ref(), moved)?;
            cancel::check()?;
            let rewritten = self.over(sql, &hidden)?;
            cancel::check()?;
            let (rows, revision) = read(&rewritten)?;
            cancel::check()?;
            if revision.is_none() || revision == expected {
                return Ok(rows);
            }
            moved = true;
        }
        cancel::check()?;
        Err(moves())
    }

    /// Remove any cached replay for `entity_id` (for example after an error,
    /// empty refresh page, or restore where the entry has no events).
    fn evict_history(&self, entity_id: &str) {
        lock(&self.door.history_roles).remove(&(
            self.server.clone(),
            self.domain.clone(),
            entity_id.to_owned(),
        ));
    }

    /// Store or overwrite one entry's replay in the bounded history cache.
    fn cache_history(&self, entity_id: &str, entry: CachedHistory) {
        let mut cache = lock(&self.door.history_roles);
        let key = (
            self.server.clone(),
            self.domain.clone(),
            entity_id.to_owned(),
        );
        if !cache.contains_key(&key) && cache.len() >= HISTORY_CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, entry);
    }

    /// Reconstruct or incrementally advance chronological filename-role history
    /// for `entity_id` through the live server's head via the raw inner replica.
    /// Continuity is anchored to `(seq, event_id)` on BOTH cache refreshes and
    /// every multi-page boundary: each anchored request starts at `after = seq - 1`
    /// and requires `events[0]` to match `(seq, event_id)` exactly, restarting
    /// cleanly from `"0"` if continuity cannot be proved (e.g. a server restore
    /// under `scanned_through = max(after, head.seq)` or divergent event ID).
    /// Marks `incomplete` on transport/malformed/empty page errors, repeated
    /// continuity breaks, or pagination caps so filtering fails closed.
    fn fetch_entry_history(
        &self,
        entity_id: &str,
        base: Option<CachedHistory>,
    ) -> (HistoryReplay, Option<(String, String)>) {
        let mut attempt = base;
        for _ in 0..2 {
            let (mut replay, mut after_seq, mut expected_anchor, mut last_event) =
                match attempt.take() {
                    Some(cached) if !cached.replay.is_incomplete() => {
                        let anchor = cached.last_event;
                        if let Some(prev) = prev_decimal(&anchor.0) {
                            (cached.replay, prev, Some(anchor.clone()), Some(anchor))
                        } else {
                            (HistoryReplay::default(), "0".to_owned(), None, None)
                        }
                    }
                    _ => (HistoryReplay::default(), "0".to_owned(), None, None),
                };
            let mut complete = false;
            let mut restarted = false;
            for _ in 0..HISTORY_PAGES {
                if cancel::is_over() {
                    replay.mark_incomplete();
                    return (replay, None);
                }
                let params = json!({
                    "version": 1,
                    "after": after_seq,
                    "limit": HISTORY_LIMIT,
                    "filter": { "entity_id": entity_id },
                });
                let Ok(pages) = self.inner.remote_query("files.history", params) else {
                    replay.mark_incomplete();
                    return (replay, None);
                };
                if pages.len() != 1 {
                    // Empty or multi-row collection is a malformed response (matches
                    // `keeper-files`), never proof of completion; fail closed.
                    replay.mark_incomplete();
                    return (replay, None);
                }
                let page = &pages[0];
                // Detect non-contract server rollback where `scanned_through < after_seq`
                // before rejecting malformed pages.
                if expected_anchor.is_some()
                    && page
                        .get("scanned_through")
                        .and_then(Value::as_str)
                        .filter(|s| is_canonical_decimal(s))
                        .is_some_and(|scanned_seq| cmp_decimal(scanned_seq, &after_seq).is_lt())
                {
                    restarted = true;
                    break;
                }
                let Some((events, _scanned_seq)) =
                    validate_history_page(page, &after_seq, HISTORY_LIMIT, Some(entity_id))
                else {
                    replay.mark_incomplete();
                    return (replay, None);
                };

                let mut start_idx = 0;
                if let Some(anchor) = expected_anchor.take() {
                    let Some(first) = events.first() else {
                        restarted = true;
                        break;
                    };
                    if event_anchor(first).as_ref() != Some(&anchor) {
                        // Continuity could not be proved (server restored to an earlier
                        // head or diverged at `anchor.0`): rebuild cleanly from `"0"`.
                        restarted = true;
                        break;
                    }
                    let anchor_ops: Vec<&Map<String, Value>> = first
                        .get("ops")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_object)
                        .filter(|map| {
                            map.get("entity_type").and_then(Value::as_str) != Some("review")
                                && map.get("entity_id").and_then(Value::as_str) == Some(entity_id)
                        })
                        .collect();
                    if !replay.matches_event(&anchor, &anchor_ops) {
                        restarted = true;
                        break;
                    }
                    start_idx = 1;
                }

                for item in &events[start_idx..] {
                    let Some(anchor) = event_anchor(item) else {
                        replay.mark_incomplete();
                        return (replay, None);
                    };
                    let entity_ops: Vec<&Map<String, Value>> = item
                        .get("ops")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_object)
                        .filter(|map| {
                            map.get("entity_type").and_then(Value::as_str) != Some("review")
                                && map.get("entity_id").and_then(Value::as_str) == Some(entity_id)
                        })
                        .collect();
                    if !entity_ops.is_empty() {
                        replay.record_event(anchor.clone(), &entity_ops);
                        if replay.is_incomplete() {
                            return (replay, None);
                        }
                        last_event = Some(anchor);
                    }
                }
                if events.len() < HISTORY_LIMIT {
                    complete = true;
                    break;
                }
                // Full page: carry the last event's `(seq, event_id)` as the
                // continuity anchor into the next page (`after = seq - 1`) so a
                // restore or divergence between pages is detected and rebuilt.
                let Some(next_anchor) = events.last().and_then(event_anchor) else {
                    replay.mark_incomplete();
                    return (replay, None);
                };
                let Some(next_after) = prev_decimal(&next_anchor.0) else {
                    replay.mark_incomplete();
                    return (replay, None);
                };
                if cmp_decimal(&next_after, &after_seq).is_le() {
                    replay.mark_incomplete();
                    return (replay, None);
                }
                after_seq = next_after;
                expected_anchor = Some(next_anchor);
            }
            if restarted {
                continue;
            }
            if !complete {
                replay.mark_incomplete();
                return (replay, None);
            }
            return (replay, last_event);
        }
        let mut replay = HistoryReplay::default();
        replay.mark_incomplete();
        (replay, None)
    }

    /// Reconstruct per-entry historical filename-role decisions for all file
    /// entries in `rows`, warm any unclassified taggable historical contents,
    /// and filter `rows` with exact role verdicts.
    fn filter_history_rows(
        &self,
        rows: Vec<Map<String, Value>>,
        params: &Value,
        mut hidden: Arc<Hidden>,
        also: &HashSet<String>,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        // A valid `files.history` response carries exactly one `HistoryPage`
        // row (`keeper-files/src/command.rs:151`); reject empty or multi-row
        // responses before filtering so a second row can never replace an
        // invalid first page.
        if rows.len() != 1 {
            return Ok(Vec::new());
        }
        let Some(query) = HistoryQuery::parse(params) else {
            return Ok(Vec::new());
        };
        let mut observed: HashSet<String> = HashSet::new();
        for row in &rows {
            for item in row
                .get("events")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                for op in item
                    .get("ops")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if op.get("entity_type").and_then(Value::as_str) == Some("review") {
                        continue;
                    }
                    let Some(eid) = op.get("entity_id").and_then(Value::as_str) else {
                        continue;
                    };
                    if hidden.entries.contains(eid)
                        || hidden.nodes.contains(eid)
                        || also.contains(eid)
                    {
                        continue;
                    }
                    observed.insert(eid.to_owned());
                }
            }
        }

        let after_is_zero = query.after == "0";
        let has_narrow_filter = query.actor_id.is_some()
            || query.origin_class.is_some()
            || query.change_set_id.is_some();
        let single_entity = query.entity_id;
        let valid_complete_events = if rows.len() == 1 && after_is_zero && !has_narrow_filter {
            validate_history_page(&rows[0], "0", query.limit, single_entity)
                .filter(|(events, _)| events.len() < query.limit)
                .map(|(events, _)| events)
        } else {
            None
        };
        let page_is_complete = valid_complete_events.is_some();

        let mut histories: HashMap<String, Arc<EntryHistory>> = HashMap::new();
        if let (Some(first_events), None) = (valid_complete_events, single_entity) {
            let mut replays: HashMap<String, HistoryReplay> = HashMap::new();
            let mut anchors: HashMap<String, (String, String)> = HashMap::new();
            for item in first_events {
                let Some(item_anchor) = event_anchor(item) else {
                    continue;
                };
                let mut per_entity: HashMap<String, Vec<&Map<String, Value>>> = HashMap::new();
                for op in item
                    .get("ops")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(map) = op.as_object() else {
                        continue;
                    };
                    if map.get("entity_type").and_then(Value::as_str) == Some("review") {
                        continue;
                    }
                    let Some(eid) = map.get("entity_id").and_then(Value::as_str) else {
                        continue;
                    };
                    if observed.contains(eid) {
                        per_entity.entry(eid.to_owned()).or_default().push(map);
                    }
                }
                for (eid, entity_ops) in per_entity {
                    replays
                        .entry(eid.clone())
                        .or_default()
                        .record_event(item_anchor.clone(), &entity_ops);
                    anchors.insert(eid, item_anchor.clone());
                }
            }
            for (eid, replay) in replays {
                let snap = Arc::new(replay.snapshot(hidden.meta.entry_meta.get(&eid)));
                if let (Some(last_event), false) = (anchors.remove(&eid), replay.is_incomplete()) {
                    self.cache_history(&eid, CachedHistory { replay, last_event });
                } else {
                    self.evict_history(&eid);
                }
                histories.insert(eid, snap);
            }
        } else {
            for eid in &observed {
                if let (true, Some(first_events)) = (
                    page_is_complete && single_entity == Some(eid.as_str()),
                    valid_complete_events,
                ) {
                    let mut replay = HistoryReplay::default();
                    let mut last_event = None;
                    for item in first_events {
                        let Some(item_anchor) = event_anchor(item) else {
                            continue;
                        };
                        let entity_ops: Vec<&Map<String, Value>> = item
                            .get("ops")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_object)
                            .filter(|map| {
                                map.get("entity_type").and_then(Value::as_str) != Some("review")
                                    && map.get("entity_id").and_then(Value::as_str)
                                        == Some(eid.as_str())
                            })
                            .collect();
                        if !entity_ops.is_empty() {
                            replay.record_event(item_anchor.clone(), &entity_ops);
                            last_event = Some(item_anchor);
                        }
                    }
                    let snap = Arc::new(replay.snapshot(hidden.meta.entry_meta.get(eid)));
                    if let (Some(last_event), false) = (last_event, replay.is_incomplete()) {
                        self.cache_history(eid, CachedHistory { replay, last_event });
                    } else {
                        self.evict_history(eid);
                    }
                    histories.insert(eid.clone(), snap);
                    continue;
                }

                // Always prove continuity against the live server head before
                // reusing any cached replay so lagging replicas and restored
                // servers never retain stale roles.
                cancel::check()?;
                let cached = lock(&self.door.history_roles)
                    .get(&(self.server.clone(), self.domain.clone(), eid.clone()))
                    .cloned();
                let (replay, last_event) = self.fetch_entry_history(eid, cached);
                cancel::check()?;
                // Verify that every event touching `eid` in the caller's `rows`
                // belongs to the exact same timeline (identical `(seq, id)` and
                // ops) as the live `replay`; otherwise the server restored or
                // diverged between the caller's response and our replay, so we
                // must withhold `eid`'s ops from this stale response.
                let mut rows_consistent = !replay.is_incomplete();
                if rows_consistent {
                    'check_rows: for row in &rows {
                        for item in row
                            .get("events")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                        {
                            let row_ops: Vec<&Map<String, Value>> = item
                                .get("ops")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_object)
                                .filter(|map| {
                                    map.get("entity_type").and_then(Value::as_str) != Some("review")
                                        && map.get("entity_id").and_then(Value::as_str)
                                            == Some(eid.as_str())
                                })
                                .collect();
                            if row_ops.is_empty() {
                                continue;
                            }
                            let Some(item_anchor) = event_anchor(item) else {
                                rows_consistent = false;
                                break 'check_rows;
                            };
                            if !replay.matches_event(&item_anchor, &row_ops) {
                                rows_consistent = false;
                                break 'check_rows;
                            }
                        }
                    }
                }
                let mut snap = replay.snapshot(hidden.meta.entry_meta.get(eid));
                if !rows_consistent {
                    snap.incomplete = true;
                }
                if let (Some(last_event), false, true) =
                    (last_event, replay.is_incomplete(), rows_consistent)
                {
                    self.cache_history(eid, CachedHistory { replay, last_event });
                } else {
                    self.evict_history(eid);
                }
                histories.insert(eid.clone(), Arc::new(snap));
            }
        }

        // Warm unclassified taggable historical contents: first locally on
        // device (`read_here`), then within the fetch budget (`bring`).
        let mut to_warm: Vec<(Unread, Roles)> = Vec::new();
        let mut seen_cids: HashSet<String> = HashSet::new();
        for (eid, hist) in &histories {
            if hist.incomplete {
                continue;
            }
            for (cid, (roles, size)) in &hist.content_roles {
                if roles.is_none() || !seen_cids.insert(cid.clone()) {
                    continue;
                }
                if self
                    .door
                    .judged
                    .open_for_roles(*roles, cid, *size)
                    .is_none()
                {
                    to_warm.push((
                        Unread {
                            entry: eid.clone(),
                            drive: None,
                            parent: None,
                            content: cid.clone(),
                            size: *size,
                            max_bytes: roles.max_bytes(),
                        },
                        *roles,
                    ));
                }
            }
        }
        if !to_warm.is_empty() {
            cancel::check()?;
            let local_batch: Vec<Unread> = to_warm.iter().map(|(u, _)| u.clone()).collect();
            let looked = self
                .door
                .read_here(&self.server, &self.domain, &local_batch);
            if looked.cancelled {
                return Err(cancel::too_long());
            }
            let mut warmed = looked.judged;
            let still_unread: Vec<Unread> = to_warm
                .into_iter()
                .filter(|(u, roles)| {
                    self.door
                        .judged
                        .open_for_roles(*roles, &u.content, u.size)
                        .is_none()
                })
                .map(|(u, _)| u)
                .collect();
            if !still_unread.is_empty() {
                cancel::check()?;
                warmed |= self.door.bring(
                    &self.server,
                    &self.domain,
                    &still_unread,
                    FETCH_MOST,
                    FETCHES,
                );
                cancel::check()?;
            }
            if warmed {
                hidden = self
                    .door
                    .current(&self.server, &self.domain, self.inner.as_ref())?;
            }
        }

        Ok(rows
            .into_iter()
            .filter_map(|row| {
                filter_files_history(row, params, &hidden, &self.door.judged, also, &histories)
            })
            .collect())
    }

    /// Warm `unread` batches locally first (`read_here`) and then via bounded
    /// fetches (`bring`), skipping any `files_entry_sources`-labelled entries so
    /// a labelled entry never trips `rests`, and returning `true` when at least
    /// one new verdict was recorded.
    fn warm_unread_batch(&self, hidden: &Hidden, unread: &[Unread]) -> Result<bool, ReplicaError> {
        if unread.is_empty() {
            return Ok(false);
        }
        cancel::check()?;
        let labelled = labelled_entries(self.inner.as_ref(), hidden)?;
        let eligible: Vec<Unread> = unread
            .iter()
            .filter(|u| !labelled.contains(&u.entry))
            .cloned()
            .collect();
        if eligible.is_empty() {
            return Ok(false);
        }
        let looked = self.door.read_here(&self.server, &self.domain, &eligible);
        if looked.cancelled {
            return Err(cancel::too_long());
        }
        let mut warmed = looked.judged;
        let still_unread: Vec<Unread> = eligible
            .iter()
            .filter(|u| !self.door.judged.has(&u.content))
            .cloned()
            .collect();
        if !still_unread.is_empty() {
            cancel::check()?;
            warmed |= self.door.bring(
                &self.server,
                &self.domain,
                &still_unread,
                FETCH_MOST,
                FETCHES,
            );
            cancel::check()?;
        }
        Ok(warmed)
    }

    /// Atomically validate, warm, and filter a `files.preview_reversal` or
    /// `graph.preview_reversal` response. Fails closed with `CODE` on empty,
    /// multi-row, malformed, unheard, private, veiled, once-marked, or
    /// historically unprovable previews.
    fn filter_preview_reversal(
        &self,
        operation_id: &str,
        params: &Value,
        rows: Vec<Map<String, Value>>,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        let private = || ReplicaError::Rejected {
            code: crate::CODE.to_owned(),
            message: crate::SENTENCE.to_owned(),
        };
        if rows.len() != 1 {
            return Err(private());
        }
        let Some(row) = rows.into_iter().next() else {
            return Err(private());
        };
        let mut hidden = self
            .door
            .current(&self.server, &self.domain, self.inner.as_ref())?;
        cancel::check()?;
        let value = Value::Object(row);
        if operation_id == "files.preview_reversal" {
            if !validate_files_preview(&value, params, &hidden.meta.entry_meta) {
                return Err(private());
            }
            let ops = value
                .get("plan")
                .and_then(Value::as_array)
                .ok_or_else(private)?;
            let mut plan_entries: HashSet<&str> = HashSet::new();
            let mut plan_contents: HashSet<&str> = HashSet::new();
            for op in ops {
                let Some(op_map) = op.as_object() else {
                    return Err(private());
                };
                if let Some(id) = op_map.get("id").and_then(Value::as_str) {
                    plan_entries.insert(id);
                }
                if let Some(parent) = op_map.get("parent_id").and_then(Value::as_str) {
                    plan_entries.insert(parent);
                }
                if let Some(cid) = op_map.get("content_id").and_then(Value::as_str) {
                    plan_contents.insert(cid);
                }
            }
            if let Some(detail_entry) = value
                .get("detail")
                .and_then(|d| d.get("entity_id"))
                .and_then(Value::as_str)
                .filter(|id| hidden.meta.entry_meta.contains_key(*id))
            {
                plan_entries.insert(detail_entry);
            }
            // Warm live unread files touched directly by the plan, conflict detail,
            // or sharing content with the plan.
            let live_unread: Vec<Unread> = hidden
                .unread
                .iter()
                .filter(|u| {
                    plan_entries.contains(u.entry.as_str())
                        || plan_contents.contains(u.content.as_str())
                })
                .cloned()
                .collect();
            if self.warm_unread_batch(&hidden, &live_unread)? {
                hidden = self
                    .door
                    .current(&self.server, &self.domain, self.inner.as_ref())?;
                cancel::check()?;
            }

            // Reconstruct historical filename roles for every file entry touched by the plan
            // strictly from validated server history (`snapshot(None)`), failing closed on
            // empty, incomplete, or lagging history so renamed historical revisions cannot
            // bypass privacy and open historical revisions can be warmed before judgement.
            let mut histories: HashMap<String, Arc<EntryHistory>> = HashMap::new();
            let mut checked_contents: Vec<(String, String, Roles, Option<u64>)> = Vec::new();
            for op in ops {
                let Some(op_map) = op.as_object() else {
                    return Err(private());
                };
                let Some(entry_id) = op_map.get("id").and_then(Value::as_str) else {
                    return Err(private());
                };
                let meta = hidden.meta.entry_meta.get(entry_id);
                let op_kind = op_map.get("op").and_then(Value::as_str);
                let op_content = op_map.get("content_id").and_then(Value::as_str);
                let op_name = op_map.get("name").and_then(Value::as_str);
                let op_size = op_map.get("size").and_then(Value::as_u64);
                let is_file = meta.is_some_and(|m| m.file) || op_content.is_some();
                if !is_file {
                    continue;
                }
                if !histories.contains_key(entry_id) {
                    cancel::check()?;
                    let cached = lock(&self.door.history_roles)
                        .get(&(
                            self.server.clone(),
                            self.domain.clone(),
                            entry_id.to_owned(),
                        ))
                        .cloned();
                    let (replay, last_event) = self.fetch_entry_history(entry_id, cached);
                    cancel::check()?;
                    let Some(last_event) = last_event.filter(|_| !replay.is_incomplete()) else {
                        self.evict_history(entry_id);
                        return Err(private());
                    };
                    let snap = Arc::new(replay.snapshot(None));
                    self.cache_history(entry_id, CachedHistory { replay, last_event });
                    histories.insert(entry_id.to_owned(), snap);
                }
                let hist = histories.get(entry_id).ok_or_else(private)?;
                if hist.incomplete {
                    return Err(private());
                }
                // Verify `expected_revision` exists in replayed history so lagging/truncated
                // history cannot drop intermediate renames (e.g. `.bin -> .md -> .bin`).
                match op_map.get("expected_revision") {
                    Some(Value::String(exp_rev)) => {
                        if !hist.rev_content.contains_key(exp_rev) {
                            return Err(private());
                        }
                    }
                    Some(_) => return Err(private()),
                    None if op_kind != Some("create") => return Err(private()),
                    None => {}
                }
                let mut current_and_op_roles = Roles::NONE;
                if let Some(meta) = meta.filter(|m| m.file) {
                    current_and_op_roles.union(Roles::of_name(&meta.name));
                }
                if let Some(name) = op_name {
                    current_and_op_roles.union(Roles::of_name(name));
                }
                if let Some(cid) = op_content {
                    let Some((hist_roles, hist_size)) = hist.content_roles.get(cid) else {
                        // Every file op carrying `content_id` must match a content revision
                        // proved by the entry's validated server history.
                        return Err(private());
                    };
                    let mut roles = *hist_roles;
                    roles.union(current_and_op_roles);
                    checked_contents.push((
                        entry_id.to_owned(),
                        cid.to_owned(),
                        roles,
                        op_size.or(*hist_size),
                    ));
                }
                if let Some(meta) = meta.filter(|m| m.file) {
                    if let Some(meta_cid) = meta.content.as_deref() {
                        if Some(meta_cid) != op_content {
                            let Some((hist_roles, hist_size)) = hist.content_roles.get(meta_cid)
                            else {
                                return Err(private());
                            };
                            let mut roles = *hist_roles;
                            roles.union(current_and_op_roles);
                            checked_contents.push((
                                entry_id.to_owned(),
                                meta_cid.to_owned(),
                                roles,
                                meta.size.or(*hist_size),
                            ));
                        }
                    }
                }
            }

            let mut to_warm: Vec<Unread> = Vec::new();
            let mut seen_warm: HashSet<String> = HashSet::new();
            for (eid, cid, roles, size) in &checked_contents {
                if roles.is_none() || !seen_warm.insert(cid.clone()) {
                    continue;
                }
                if self
                    .door
                    .judged
                    .open_for_roles(*roles, cid, *size)
                    .is_none()
                {
                    to_warm.push(Unread {
                        entry: eid.clone(),
                        drive: None,
                        parent: None,
                        content: cid.clone(),
                        size: *size,
                        max_bytes: roles.max_bytes(),
                    });
                }
            }
            if self.warm_unread_batch(&hidden, &to_warm)? {
                hidden = self
                    .door
                    .current(&self.server, &self.domain, self.inner.as_ref())?;
                cancel::check()?;
            }
            for (_, cid, roles, size) in &checked_contents {
                if hidden.contents.contains(cid) {
                    return Err(private());
                }
                if !roles.is_none() {
                    if self.door.judged.open_for_roles(*roles, cid, *size) != Some(true) {
                        return Err(private());
                    }
                } else if self.door.judged.is_all_private(cid) {
                    return Err(private());
                }
            }
        } else {
            if !validate_graph_preview(&value, params, &hidden.meta.known, &hidden.meta.known_tags)
            {
                return Err(private());
            }
            // Warm any live unread open file referenced directly or via `hidden.of_entry`.
            if !hidden.unread.is_empty() {
                let mut ref_ids = HashSet::new();
                all_ids(&value, &mut ref_ids);
                let live_unread: Vec<Unread> = hidden
                    .unread
                    .iter()
                    .filter(|u| {
                        ref_ids.contains(u.entry.as_str())
                            || hidden.of_entry.get(&u.entry).is_some_and(|nodes| {
                                nodes.iter().any(|n| ref_ids.contains(n.as_str()))
                            })
                    })
                    .cloned()
                    .collect();
                if self.warm_unread_batch(&hidden, &live_unread)? {
                    hidden = self
                        .door
                        .current(&self.server, &self.domain, self.inner.as_ref())?;
                    cancel::check()?;
                }
            }
        }

        let mut ids = HashSet::new();
        all_ids(&value, &mut ids);
        if operation_id == "graph.preview_reversal"
            && (ids
                .iter()
                .any(|id| hidden.tags.contains(id) || hidden.marks.contains(id))
                || marks(&value)
                || touches_veiled_preview(&value, &hidden, &ids, self.inner.as_ref())?
                || touches_once_marked_preview(&hidden, &ids, self.inner.as_ref())?)
        {
            return Err(private());
        }
        let also = hidden_among(self.inner.as_ref(), &hidden, &ids)?;
        cancel::check()?;
        let sight = Sight {
            hidden: &hidden,
            judged: &self.door.judged,
            also,
            from_elsewhere: true,
        };
        if sight.tells(&value) {
            return Err(private());
        }
        match value {
            Value::Object(row) => Ok(vec![row]),
            _ => Err(private()),
        }
    }
}

impl Replica for Lesser {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }

    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.steady(sql, |sql| self.inner.query_at(sql, params))
    }

    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError> {
        self.steady(sql, |sql| {
            cancel::check()?;
            let covered = self.inner.query_covered(sql, params, base, units)?;
            cancel::check()?;
            // Revisions only rise: the same one after it is the same one in it.
            let (_, revision) = self
                .inner
                .query_at("SELECT 1 AS one FROM sqlite_master LIMIT 0", &[])?;
            Ok((covered, revision))
        })
    }

    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.inner.subscribe(unit)
    }

    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        self.inner.set_window(base, units)
    }

    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        self.inner.window_state(base)
    }

    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.inner.set_presence(scope_key, doc)
    }

    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.inner.presence(scope_key)
    }

    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.inner.commit_with_blobs(blobs, ops)
    }

    fn commit_with_blobs_superseding(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner
            .commit_with_blobs_superseding(blobs, ops, earlier)
    }

    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.fetch_blob(blob)
    }

    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.cached_blob(blob)
    }

    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        self.inner.delivery(commit_id)
    }

    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }

    fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
        self.inner.row_unheard(table, row_id)
    }

    /// The values of a refused commit are rows, too: none of a table that may be
    /// the lesser one is told.
    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        if TABLES.contains(&table) {
            return Ok(Vec::new());
        }
        self.inner.refused_commits(table)
    }

    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        self.inner.granted(table, variable)
    }

    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        self.inner.revoked_units(base)
    }

    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        self.inner.upload_refusals()
    }

    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        self.inner.blob_cache_bytes()
    }

    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }

    /// What the server answers, without what is left out of the domain here.
    fn remote_query(
        &self,
        operation_id: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        cancel::check()?;
        let rows = self.inner.remote_query(operation_id, params.clone())?;
        cancel::check()?;
        if matches!(
            operation_id,
            "graph.preview_reversal" | "files.preview_reversal"
        ) {
            return self.filter_preview_reversal(operation_id, &params, rows);
        }
        if rows.is_empty() {
            return Ok(rows);
        }
        let hidden = self
            .door
            .current(&self.server, &self.domain, self.inner.as_ref())?;
        cancel::check()?;
        let mut ids = HashSet::new();
        for value in rows.iter().flat_map(Map::values) {
            all_ids(value, &mut ids);
        }
        let also = hidden_among(self.inner.as_ref(), &hidden, &ids)?;
        cancel::check()?;
        if operation_id == "context.evidence_snapshot" {
            return Ok(rows
                .into_iter()
                .filter_map(|row| filter_evidence_snapshot(row, &hidden, &self.door.judged, &also))
                .collect());
        }
        if operation_id == "files.history" {
            return self.filter_history_rows(rows, &params, hidden, &also);
        }
        let sight = Sight {
            hidden: &hidden,
            judged: &self.door.judged,
            also,
            from_elsewhere: true,
        };
        Ok(rows
            .into_iter()
            .filter_map(|row| match sight.without(Value::Object(row)) {
                Some(Value::Object(row)) => Some(row),
                _ => None,
            })
            .collect())
    }

    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        self.inner.remote_command(operation_id, request_id, params)
    }

    fn sync_now(&self) {
        self.inner.sync_now();
    }

    /// The rows here move when its own move, and when a text was judged.
    fn state(&self) -> ReplicaState {
        let state = self.inner.state();
        let judged = self.door.judged.moved();
        ReplicaState {
            rows: state.rows.wrapping_add(judged),
            ..state
        }
    }

    fn lets_out(&self, change: &Value) -> bool {
        let hidden = self
            .door
            .current(&self.server, &self.domain, self.inner.as_ref());
        let tells = hidden.map(|hidden| {
            let sight = Sight {
                hidden: &hidden,
                judged: &self.door.judged,
                also: HashSet::new(),
                from_elsewhere: false,
            };
            sight.tells(change) || marks(change)
        });
        tells.is_ok_and(|tells| !tells)
    }

    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.inner.watch()
    }

    fn close(&self) {
        self.inner.close();
    }

    fn join(&self) -> bool {
        self.inner.join()
    }
}

/// Whether `graph.preview_reversal` touches a `hidden.veiled` node's
/// description/generated fields or any `kg_contents` owned by a veiled node.
fn touches_veiled_preview(
    value: &Value,
    hidden: &Hidden,
    ids: &HashSet<String>,
    replica: &dyn Replica,
) -> Result<bool, ReplicaError> {
    if hidden.veiled.is_empty() {
        return Ok(false);
    }
    if veiled_in_value(value, &hidden.veiled) {
        return Ok(true);
    }
    if !ids.is_empty() && hidden.meta.columns.contains_key("kg_contents") {
        cancel::check()?;
        let id_list: Vec<&String> = ids.iter().collect();
        let veiled_list: Vec<&String> = hidden.veiled.iter().collect();
        let rows = replica.query(
            "SELECT 1 FROM kg_contents \
             WHERE id IN (SELECT value FROM json_each(?1)) \
               AND owner_node_id IN (SELECT value FROM json_each(?2)) \
             LIMIT 1",
            &[
                json!(json!(id_list).to_string()),
                json!(json!(veiled_list).to_string()),
            ],
        )?;
        if !rows.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Recursively detect veiled content owners or veiled node description/generated
/// prose anywhere in a `graph.preview_reversal` value.
fn veiled_in_value(value: &Value, veiled: &HashSet<String>) -> bool {
    match value {
        Value::Array(items) => items.iter().any(|v| veiled_in_value(v, veiled)),
        Value::Object(map) => {
            if map
                .get("owner_node_id")
                .and_then(Value::as_str)
                .is_some_and(|id| veiled.contains(id))
            {
                return true;
            }
            let is_veiled_node = map
                .get("entity_id")
                .or_else(|| map.get("id"))
                .or_else(|| map.get("node_id"))
                .and_then(Value::as_str)
                .is_some_and(|id| veiled.contains(id));
            if is_veiled_node && has_non_null_veiled_field(value) {
                return true;
            }
            map.values().any(|v| veiled_in_value(v, veiled))
        }
        _ => false,
    }
}

fn has_non_null_veiled_field(value: &Value) -> bool {
    const VEILED_FIELDS: [&str; 6] = [
        "description",
        "description_source_id",
        "summary",
        "generated_title",
        "okf:summary",
        "okf:generated_title",
    ];
    match value {
        Value::Array(items) => items.iter().any(has_non_null_veiled_field),
        Value::Object(map) => map.iter().any(|(k, v)| {
            (VEILED_FIELDS.contains(&k.as_str()) && !v.is_null()) || has_non_null_veiled_field(v)
        }),
        _ => false,
    }
}

/// Whether `graph.preview_reversal` references any node (or content owned by a
/// node) that ever carried a `#private` mark in local `kg_event_ops`.
fn touches_once_marked_preview(
    hidden: &Hidden,
    ids: &HashSet<String>,
    replica: &dyn Replica,
) -> Result<bool, ReplicaError> {
    if hidden.marks.is_empty()
        || ids.is_empty()
        || !hidden.meta.columns.contains_key("kg_event_ops")
    {
        return Ok(false);
    }
    let mut nodes: HashSet<String> = ids.clone();
    if hidden.meta.columns.contains_key("kg_contents") {
        cancel::check()?;
        let id_list: Vec<&String> = ids.iter().collect();
        let rows = replica.query(
            "SELECT owner_node_id FROM kg_contents WHERE id IN (SELECT value FROM json_each(?1))",
            &[json!(json!(id_list).to_string())],
        )?;
        for row in rows {
            if let Some(owner) = row.get("owner_node_id").and_then(Value::as_str) {
                nodes.insert(owner.to_owned());
            }
        }
    }
    cancel::check()?;
    let marks_list: Vec<&String> = hidden.marks.iter().collect();
    let nodes_list: Vec<&String> = nodes.iter().collect();
    let rows = replica.query(
        "SELECT 1 FROM kg_event_ops \
         WHERE entity_type = 'node_tag' \
           AND json_valid(coalesce(after_value, before_value)) \
           AND json_extract(coalesce(after_value, before_value), '$.tag_id') \
               IN (SELECT value FROM json_each(?1)) \
           AND json_extract(coalesce(after_value, before_value), '$.node_id') \
               IN (SELECT value FROM json_each(?2)) \
         LIMIT 1",
        &[
            json!(json!(marks_list).to_string()),
            json!(json!(nodes_list).to_string()),
        ],
    )?;
    Ok(!rows.is_empty())
}

/// Validate a `files.preview_reversal` row structurally and reject any `WireOp`
/// entry/parent or conflict detail id absent from `entries`.
fn validate_files_preview(
    value: &Value,
    params: &Value,
    entries: &HashMap<String, crate::hidden::EntryMeta>,
) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let Some(target_event_id) = fields
        .get("target_event_id")
        .and_then(Value::as_str)
        .filter(|id| keeper_graph_protocol::is_ulid(id))
    else {
        return false;
    };
    if let Some(req_id) = params.get("event_id").and_then(Value::as_str) {
        if target_event_id != req_id {
            return false;
        }
    }
    let Some(status) = fields.get("status").and_then(Value::as_str) else {
        return false;
    };
    if !matches!(status, "ready" | "conflict" | "rejected") {
        return false;
    }
    let Some(ops) = fields.get("plan").and_then(Value::as_array) else {
        return false;
    };
    if status == "ready" && ops.is_empty() {
        return false;
    }
    for op in ops {
        let Some(op_map) = op.as_object() else {
            return false;
        };
        match op_map.get("id").and_then(Value::as_str) {
            Some(id) if entries.contains_key(id) => {}
            _ => return false,
        }
        if let Some(parent) = op_map.get("parent_id").filter(|v| !v.is_null()) {
            match parent.as_str() {
                Some(id) if entries.contains_key(id) => {}
                _ => return false,
            }
        }
        if unheard_entry_fields(op, entries) {
            return false;
        }
    }
    if let Some(detail) = fields.get("detail").filter(|v| !v.is_null()) {
        // Exempt only the exact two-key absent-event shape emitted by
        // `keeper_files_api::rules::commit::absent_event`, whose `entity_id`
        // echoes `target_event_id` rather than a file entry.
        let is_absent_event = status == "conflict"
            && fields.get("code").and_then(Value::as_str) == Some("conflict")
            && ops.is_empty()
            && detail.as_object().is_some_and(|map| {
                map.len() == 2
                    && map.get("precondition").and_then(Value::as_str) == Some("absent")
                    && map.get("entity_id").and_then(Value::as_str) == Some(target_event_id)
            });
        if !is_absent_event && unheard_entry_fields(detail, entries) {
            return false;
        }
    }
    true
}

/// Recursively check `files.preview_reversal` fields for unheard entry ULIDs.
fn unheard_entry_fields(
    value: &Value,
    entries: &HashMap<String, crate::hidden::EntryMeta>,
) -> bool {
    match value {
        Value::Array(items) => items.iter().any(|v| unheard_entry_fields(v, entries)),
        Value::Object(map) => {
            for key in ["id", "entity_id", "entry_id", "parent_id", "target_id"] {
                if let Some(id) = map.get(key).and_then(Value::as_str) {
                    if keeper_graph_protocol::is_ulid(id) && !entries.contains_key(id) {
                        return true;
                    }
                }
            }
            map.values().any(|v| unheard_entry_fields(v, entries))
        }
        _ => false,
    }
}

/// Validate a `graph.preview_reversal` row structurally and reject any unheard
/// node/entry/tag id (including `Expected`, conflict `detail.entity`, `$ref`,
/// edge endpoints, content owners, `resource_node_id`, tag images, and `files:`
/// locators).
fn validate_graph_preview(
    value: &Value,
    params: &Value,
    known: &HashSet<String>,
    known_tags: &HashSet<String>,
) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let Some(target_event_id) = fields
        .get("target_event_id")
        .and_then(Value::as_str)
        .filter(|id| keeper_graph_protocol::is_ulid(id))
    else {
        return false;
    };
    if let Some(req_id) = params.get("event_id").and_then(Value::as_str) {
        if target_event_id != req_id {
            return false;
        }
    }
    let Some(outcome) = fields.get("outcome").and_then(Value::as_str) else {
        return false;
    };
    if !matches!(
        outcome,
        "ready" | "approval_required" | "conflict" | "rejected"
    ) {
        return false;
    }
    let Some(expected) = fields.get("expected").and_then(Value::as_array) else {
        return false;
    };
    if !expected.iter().all(Value::is_object) {
        return false;
    }
    match (outcome, fields.get("plan")) {
        ("ready" | "approval_required" | "conflict", Some(Value::Object(plan))) => {
            let Some(ops) = plan.get("ops").and_then(Value::as_array) else {
                return false;
            };
            if !ops.iter().all(Value::is_object) {
                return false;
            }
            if matches!(outcome, "ready" | "approval_required") && ops.is_empty() {
                return false;
            }
        }
        ("rejected", None | Some(Value::Null)) => {}
        ("rejected", Some(Value::Object(plan))) => {
            let Some(ops) = plan.get("ops").and_then(Value::as_array) else {
                return false;
            };
            if !ops.iter().all(Value::is_object) {
                return false;
            }
        }
        _ => return false,
    }
    match (outcome, fields.get("detail")) {
        ("conflict", Some(Value::Object(_))) => {}
        ("conflict", _) => return false,
        (_, None | Some(Value::Null)) => {}
        _ => return false,
    }
    !unheard_graph_preview(value, known, known_tags)
}

/// Whether a `graph.preview_reversal` value names any node/entry/tag id
/// (including `entity_type: "node"|"entry"|"tag"` under either `entity_id` or
/// `id`, node/tag images, edge endpoints, content owners, `resource_node_id`,
/// `tag_id`, and `files:` locators) absent from `known`/`known_tags`.
fn unheard_graph_preview(
    value: &Value,
    known: &HashSet<String>,
    known_tags: &HashSet<String>,
) -> bool {
    match value {
        Value::String(text) => {
            text.starts_with("files:")
                && crate::told::ids(text)
                    .into_iter()
                    .any(|id| keeper_graph_protocol::is_ulid(id) && !known.contains(id))
        }
        Value::Array(items) => items
            .iter()
            .any(|v| unheard_graph_preview(v, known, known_tags)),
        Value::Object(map) => {
            for key in [
                "node_id",
                "entry_id",
                "from_id",
                "to_id",
                "owner_node_id",
                "merged_into_id",
                "resource_node_id",
            ] {
                if let Some(id) = map.get(key).and_then(Value::as_str) {
                    if keeper_graph_protocol::is_ulid(id) && !known.contains(id) {
                        return true;
                    }
                }
            }
            if let Some(raw_tag) = map.get("tag_id").filter(|v| !v.is_null()) {
                match raw_tag.as_str() {
                    Some(id) if keeper_graph_protocol::is_ulid(id) && known_tags.contains(id) => {}
                    _ => return true,
                }
            }
            match map.get("entity_type").and_then(Value::as_str) {
                Some("node" | "entry") => {
                    let mut saw_id = false;
                    for key in ["entity_id", "id"] {
                        if let Some(raw) = map.get(key).filter(|v| !v.is_null()) {
                            saw_id = true;
                            match raw.as_str() {
                                Some(id)
                                    if keeper_graph_protocol::is_ulid(id) && known.contains(id) => {
                                }
                                _ => return true,
                            }
                        }
                    }
                    if !saw_id {
                        return true;
                    }
                }
                Some("tag") => {
                    let mut saw_id = false;
                    for key in ["entity_id", "id"] {
                        if let Some(raw) = map.get(key).filter(|v| !v.is_null()) {
                            saw_id = true;
                            match raw.as_str() {
                                Some(id)
                                    if keeper_graph_protocol::is_ulid(id)
                                        && known_tags.contains(id) => {}
                                _ => return true,
                            }
                        }
                    }
                    if !saw_id {
                        return true;
                    }
                }
                _ => {}
            }
            if map.contains_key("title") && map.contains_key("lifecycle") {
                match map.get("id").and_then(Value::as_str) {
                    Some(id) if keeper_graph_protocol::is_ulid(id) && known.contains(id) => {}
                    _ => return true,
                }
            }
            if map.contains_key("text")
                && map.contains_key("id")
                && !map.contains_key("lifecycle")
                && !map.contains_key("owner_node_id")
            {
                match map.get("id").and_then(Value::as_str) {
                    Some(id) if keeper_graph_protocol::is_ulid(id) && known_tags.contains(id) => {}
                    _ => return true,
                }
            }
            map.values()
                .any(|v| unheard_graph_preview(v, known, known_tags))
        }
        _ => false,
    }
}
