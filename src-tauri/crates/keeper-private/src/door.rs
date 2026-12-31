//! Where a call from the socket meets a domain's rows and texts.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use keeper_graph_protocol::inverse::{Preview, PreviewOutcome};
use keeper_graph_protocol::is_ulid;
use keeper_graph_protocol::vocabulary::EntityType;
use keeper_ports::{
    Arrears, BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica,
    ReplicaError, ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase,
    WindowState,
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
    is_positive_decimal, prev_decimal, sent_ids, validate_event_ops, validate_history_event,
    EntryHistory, HistoryQuery, HistoryReplay, Sight,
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
/// The node's property that carries what a note's own properties say besides.
const NOTES_OWN: &str = "okf:extra";
/// How many files one call has brought, how large they may be and how long it
/// goes on starting another one.
const FETCHES: usize = 4;
/// How many explicitly referenced unread files a single change-admission check
/// (`Door::names_a_change`) may fetch and judge (bounded by `MOST` and
/// `FETCH_LOOKS`).
const REMOTE_QUERY_FETCHES: usize = 32;
const FETCH_MOST: u64 = 1024 * 1024;
const FETCH_LOOKS: Duration = Duration::from_secs(2);
/// How long the earlier texts of a file are read for one preview, where the caller set no end.
const HISTORY_LOOKS: Duration = Duration::from_secs(20);
/// What the server answers of files one by one, so that one that is left out for being unread is missed.
/// The text a proposal would write is not among what is read: nothing here has a way to it.
pub(crate) const NAME_FILES: [&str; 4] = [
    "files.history",
    "files.unreviewed",
    "files.proposals",
    "files.proposal",
];
/// How long texts are read for one such answer, and half of what its caller still waits at most where
/// that is known. No text is asked for after it, but one that is on its way is waited for. An answer of
/// several pages is asked for page by page, each with this much: a caller on the socket, which gives up
/// after 30 s, may have to ask twice for a long one on a device that has read little.
const PAGE_LOOKS: Duration = Duration::from_secs(10);
/// A server that is there says sooner than this that it has a text no longer. What takes longer and
/// brings nothing is lost.
const SAYS_NO: Duration = Duration::from_secs(1);
/// How long no answer waits for texts again after one lost [`FETCH_LOOKS`] on such as did not come.
const LOST_RESTS: Duration = Duration::from_secs(10);
/// How many texts that did not come are remembered, to be asked for after all others.
const GONE_MOST: usize = 4096;

/// What the texts of one answer may still cost.
struct Budget {
    until: Instant,
    /// How long was waited for a server that did not answer.
    lost: Duration,
    /// The files' texts that did not come for this answer: none is asked for twice. By the file too, for
    /// the server may lend a text for one and not for another that has the same.
    missed: HashSet<(String, String)>,
}

impl Budget {
    /// One for a caller that waits until `ends`, where that is known.
    fn begin(ends: Option<Instant>) -> Self {
        let now = Instant::now();
        let half = ends.map(|at| at.saturating_duration_since(now) / 2);
        Self {
            until: now + half.map_or(PAGE_LOOKS, |half| half.min(PAGE_LOOKS)),
            lost: Duration::ZERO,
            missed: HashSet::new(),
        }
    }
}
/// How long a preview waits for the rows here to come as far as the server's.
const CATCH_UP: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 10_000 });
/// The rows a preview is judged by: which files there are and where they lie, the marks the graph
/// gives them, and for a preview of the graph those it once gave.
const JUDGED_BY: [(&str, &str); 3] = [
    ("files_head", "files_domain"),
    ("kg_nodes", keeper_graph_protocol::scope::GRAPH_VARIABLE),
    ("kg_events", keeper_graph_protocol::scope::HISTORY_VARIABLE),
];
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

/// What was left out of a domain at one moment.
#[derive(Clone)]
pub struct LeftOut {
    hidden: Arc<Hidden>,
    /// [`Inner::refused`] at that moment.
    refused: u64,
}

impl LeftOut {
    /// Whether all that is left out `now` was left out then, too.
    #[must_use]
    pub fn covers(&self, now: &LeftOut) -> bool {
        Arc::ptr_eq(&self.hidden, &now.hidden) || self.hidden.covers(&now.hidden)
    }

    /// Whether nothing was refused between the two for more being to come. A
    /// refusal may have become an empty list, or another error, on its way.
    #[must_use]
    pub fn is_unbroken(&self, now: &LeftOut) -> bool {
        self.refused == now.refused
    }

    /// A digest of all that is left out: the same one for the same, also in
    /// another process.
    #[must_use]
    pub fn digest(&self) -> String {
        self.hidden.digest()
    }
}

/// How long a reader waits for the rest of what the server told of, where nobody waited before it.
const SETTLES: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 5_000 });
/// How often it looks again.
const LOOK: Duration = Duration::from_millis(10);

/// Wait until `replica` holds all it was told of, `until` then at most, and say how it stands then;
/// `None` while it does not. When `allow_asking_fallback` is true (a non-zero patience expired),
/// a server that was not heard by then is one that cannot be reached: what was whole before counts.
fn settles(
    replica: &dyn Replica,
    until: Instant,
    allow_asking_fallback: bool,
) -> Result<Option<Arrears>, ReplicaError> {
    loop {
        cancel::check()?;
        let (now, is_late) = (replica.arrears(), Instant::now() >= until);
        if !now.behind && (!now.asking || (allow_asking_fallback && is_late)) {
            return Ok(Some(now));
        }
        if is_late {
            return Ok(None);
        }
        std::thread::sleep(LOOK);
    }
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
    /// When an answer's texts were given up, for too long was waited for some that did not come.
    lost: Mutex<Option<Instant>>,
    /// The texts that did not come when they were asked for last.
    gone: Mutex<HashSet<String>>,
    /// When whoever opened this door stops waiting ([`Door::ends_at`]).
    ends: OnceLock<Instant>,
    /// How often somebody was refused for more being to come, by server and domain.
    refused: Mutex<HashMap<(String, String), u64>>,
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
                refused: Mutex::default(),
                lost: Mutex::default(),
                gone: Mutex::default(),
                ends: OnceLock::new(),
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

    /// Nobody waits for this door after `at`: what takes long is given up then. For a program that
    /// asks once and ends; the first word stands.
    pub fn ends_at(&self, at: Instant) {
        let _ = self.inner.ends.set(at);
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
        self.read_sent(server, source, &answer)?;
        self.look(server, source, |sight| sight.without(answer))
    }

    /// What was just sent from here is mostly unread yet: read it for a moment, to tell of it.
    /// `answer` has the reports as [`Door::without`] gets them.
    ///
    /// # Errors
    /// The rows could not be read: then nobody knows.
    pub fn read_sent(
        &self,
        server: &str,
        source: &Source,
        answer: &Value,
    ) -> Result<(), ReplicaError> {
        let sent = sent_ids(answer);
        if sent.is_empty() {
            return Ok(());
        }
        let (domain, replica) = (source.database.as_str(), source.replica.as_ref());
        let hidden = self.inner.current(server, domain, replica)?;
        let unread = hidden.unread.iter();
        let waits: Vec<Unread> = unread
            .filter(|unread| sent.contains(&unread.entry))
            .cloned()
            .collect();
        if !waits.is_empty() {
            let inner = &self.inner;
            inner.bring_for(server, domain, &waits, MOST, waits.len(), FETCH_LOOKS);
        }
        Ok(())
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
        between_batches: impl FnMut() -> bool,
    ) -> Result<Warmed, ReplicaError> {
        let skip = HashSet::new();
        let mut absent = Vec::new();
        self.warm_here_skipping(
            server,
            source,
            texts,
            &skip,
            &mut absent,
            stop,
            between_batches,
        )
    }

    /// Like [`Self::warm_here_with`], skipping `(entry_id, content_id)` pairs
    /// already known to be absent on this device (`skip`) and recording newly
    /// discovered absent `(entry_id, content_id)` pairs in `absent`. Keying
    /// misses by both entry and content ensures an entry on a locally bound
    /// drive is still probed even when an earlier-ordered unbound entry shares
    /// the same `content_id`. Allows background warming to probe only newly
    /// arrived replica rows on row-change ticks while reserving full re-probes
    /// of uncached remote files for backoff intervals or local binding changes.
    ///
    /// # Errors
    /// The replica's `files_entries` rows could not be read.
    #[allow(clippy::too_many_arguments)]
    pub fn warm_here_skipping(
        &self,
        server: &str,
        source: &Source,
        texts: &dyn Texts,
        skip: &HashSet<(String, String)>,
        absent: &mut Vec<(String, String)>,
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
        let mut missed_seen: HashSet<(String, String)> = HashSet::new();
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
            let miss_key = (item.entry.clone(), item.content.clone());
            if skip.contains(&miss_key) || missed_seen.contains(&miss_key) {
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
            } else if missed_seen.insert(miss_key.clone()) {
                absent.push(miss_key);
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

    /// What is left out of `source` once it holds all that the server has told it of, which is waited
    /// for at most `patience`. `None` while it does not: a mark may be among what is missing.
    ///
    /// # Errors
    /// The replica's rows could not be read.
    pub fn left_out(
        &self,
        server: &str,
        source: &Source,
        patience: Duration,
    ) -> Result<Option<LeftOut>, ReplicaError> {
        let (until, replica, allow_fallback) = (
            Instant::now() + patience,
            source.replica.as_ref(),
            !patience.is_zero(),
        );
        let mut tries = 0;
        while let Some(before) = settles(replica, until, allow_fallback)? {
            let refused = {
                let key = (server.to_owned(), source.database.clone());
                lock(&self.inner.refused).get(&key).copied().unwrap_or(0)
            };
            let hidden = self.inner.current_raw(server, &source.database, replica)?;
            // Rows of two moments say nothing; a live change that came is the next look's.
            let after = replica.arrears();
            if !after.behind && after.turn == before.turn {
                return Ok(Some(LeftOut { hidden, refused }));
            }
            tries += 1;
            if tries >= AGAIN || Instant::now() >= until {
                break;
            }
        }
        Ok(None)
    }

    /// Wait until `source` holds all that the server has told it of, or refuse with
    /// [`crate::BEHIND`]. Used where a read reaches the server directly before going through
    /// [`Door::source`].
    ///
    /// # Errors
    /// More is known to come than is here, or reading was cancelled.
    pub fn ensure_settled(&self, server: &str, source: &Source) -> Result<(), ReplicaError> {
        settles(source.replica.as_ref(), Instant::now() + SETTLES, true)?
            .map(|_| ())
            .ok_or_else(|| self.inner.is_behind(server, &source.database))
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
    /// The refusal while more is known to come than is here.
    fn is_behind(&self, server: &str, domain: &str) -> ReplicaError {
        let key = (server.to_owned(), domain.to_owned());
        *lock(&self.refused).entry(key).or_default() += 1;
        ReplicaError::Remote {
            code: crate::BEHIND.to_owned(),
            message: crate::BEHIND_SENTENCE.to_owned(),
            retryable: true,
        }
    }

    /// What is left out of the rows once `replica` holds all the server has told it of; refuses
    /// with [`crate::BEHIND`] while more is known to come, or when a change lands under the read.
    /// Every read method on [`Door`] passes through this one check.
    fn current(
        &self,
        server: &str,
        domain: &str,
        replica: &dyn Replica,
    ) -> Result<Arc<Hidden>, ReplicaError> {
        let until = Instant::now() + SETTLES;
        let mut tries = 0;
        while let Some(before) = settles(replica, until, true)? {
            let hidden = self.current_raw(server, domain, replica)?;
            let after = replica.arrears();
            if !after.behind && after.turn == before.turn {
                return Ok(hidden);
            }
            tries += 1;
            if tries >= AGAIN || Instant::now() >= until {
                break;
            }
        }
        Err(self.is_behind(server, domain))
    }

    /// What is left out of the rows as they stand right now, once the caller has checked
    /// [`settles`] and will verify [`Arrears::turn`] afterwards.
    fn current_raw(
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

    /// Whether nobody waits any more for what is being worked out.
    fn is_over(&self) -> bool {
        cancel::is_over() || self.ends.get().is_some_and(|at| Instant::now() >= *at)
    }

    /// Judge every one of `texts`, each brought from the server where it is not here, for as long
    /// as the caller waits. Whether all of them are judged: one the server no longer has never is.
    fn bring_all(&self, server: &str, domain: &str, texts: &[Unread]) -> bool {
        let started = Instant::now();
        // Two in a row that do not come say that the server is away.
        let mut missed = 0;
        for unread in texts {
            if self.judged.has(&unread.content) {
                continue;
            }
            if missed > 1 || self.is_over() || started.elapsed() > HISTORY_LOOKS {
                return false;
            }
            let bound = MOST.min(unread.max_bytes);
            let at = At {
                server,
                domain,
                entry: &unread.entry,
            };
            let size = unread.size.unwrap_or(bound);
            let bytes = self
                .texts
                .here(at, &unread.content, bound)
                .filter(|bytes| crate::judged::content_id(bytes) == unread.content)
                .or_else(|| {
                    let fits = size <= bound;
                    fits.then(|| self.texts.fetch(at, &unread.content, size, bound))?
                });
            match bytes {
                Some(bytes) => {
                    missed = 0;
                    self.judged.judge(&unread.content, &bytes);
                }
                None => missed += 1,
            }
        }
        texts.iter().all(|unread| self.judged.has(&unread.content))
    }

    /// When whoever asks now stops waiting, where that is known.
    fn ends(&self) -> Option<Instant> {
        let ends = self.ends.get().copied();
        ends.into_iter().chain(cancel::ends()).min()
    }

    /// Whether the server let an answer wait in vain a moment ago.
    fn is_away(&self) -> bool {
        lock(&self.lost).is_some_and(|at| at.elapsed() < LOST_RESTS)
    }

    /// Judge those of `texts` nobody has judged, each brought from the server where it is not here, as
    /// long as `budget` lasts. One the server has no longer keeps no other back, and is asked for after
    /// them the next time; only the time that is lost on a server that does not answer does. Whether any
    /// was waited for.
    fn bring_page(
        &self,
        server: &str,
        domain: &str,
        texts: &[Unread],
        budget: &mut Budget,
    ) -> bool {
        let mut is_late = false;
        let (last, first): (Vec<&Unread>, Vec<&Unread>) = {
            let gone = lock(&self.gone);
            let is_gone = |unread: &&Unread| gone.contains(&unread.content);
            texts.iter().partition(is_gone)
        };
        for unread in first.into_iter().chain(last) {
            let bound = MOST.min(unread.max_bytes);
            // One that is too long, or nobody knows how long, is not read.
            let Some(size) = unread.size.filter(|size| *size <= bound) else {
                continue;
            };
            let asked_for = (unread.entry.clone(), unread.content.clone());
            if self.judged.has(&unread.content) || budget.missed.contains(&asked_for) {
                continue;
            }
            if self.is_over() || Instant::now() >= budget.until {
                break;
            }
            is_late = true;
            let at = At {
                server,
                domain,
                entry: &unread.entry,
            };
            let mut bytes = self
                .texts
                .here(at, &unread.content, bound)
                .filter(|bytes| crate::judged::content_id(bytes) == unread.content);
            if bytes.is_none() && !self.is_away() {
                let asked = Instant::now();
                bytes = self.texts.fetch(at, &unread.content, size, bound);
                let took = asked.elapsed();
                let mut gone = lock(&self.gone);
                if bytes.is_some() {
                    gone.remove(&unread.content);
                } else {
                    if gone.len() >= GONE_MOST {
                        gone.clear();
                    }
                    gone.insert(unread.content.clone());
                    budget.missed.insert(asked_for);
                    if took >= SAYS_NO {
                        budget.lost += took;
                    }
                    if budget.lost > FETCH_LOOKS {
                        *lock(&self.lost) = Some(Instant::now());
                    }
                }
            }
            if let Some(bytes) = bytes {
                self.judged.judge(&unread.content, &bytes);
            }
        }
        is_late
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
                if self.is_away() || lock(&self.rests).is_some_and(|at| at.elapsed() < RESTS) {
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
            // A tag is called by its path, too, and has a count; never let a private tag pass.
            if fields.contains_key("count")
                && path.is_some_and(keeper_graph_protocol::private::is_private)
            {
                return None;
            }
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

/// Every text an answer names of a file that is known here and can hold a tag: the one it has by an
/// operation, and the one it had before.
fn texts_in(value: &Value, hidden: &Hidden, found: &mut Vec<Unread>) {
    match value {
        Value::Array(all) => all.iter().for_each(|value| texts_in(value, hidden, found)),
        Value::Object(fields) => {
            let of = |key: &str| fields.get(key).and_then(Value::as_str);
            let entry = of("entity_id").filter(|_| of("entity_type") != Some("review"));
            let meta = entry.and_then(|entry| Some((entry, hidden.meta.entry_meta.get(entry)?)));
            for (key, side) in [
                ("after_content_id", "after_value"),
                ("before_content_id", "before_value"),
            ] {
                let (Some((entry, meta)), Some(content)) = (meta, of(key)) else {
                    continue;
                };
                // A move says no size: it is today's where the text is.
                let side = fields.get(side);
                let known = meta
                    .size
                    .filter(|_| meta.content.as_deref() == Some(content));
                let name = side.and_then(|side| side.get("name")?.as_str());
                let name = name.unwrap_or(&meta.name);
                if meta.file && crate::hidden::can_hold_a_tag(name) {
                    found.push(Unread {
                        entry: entry.to_owned(),
                        drive: None,
                        parent: None,
                        content: content.to_owned(),
                        size: side.and_then(|side| side.get("size")?.as_u64()).or(known),
                        max_bytes: crate::hidden::max_bytes_for(name),
                    });
                }
            }
            fields
                .values()
                .for_each(|value| texts_in(value, hidden, found));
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

    /// Wait until this replica holds all the server has told it of, or refuse with [`crate::BEHIND`].
    fn settled(&self) -> Result<Arrears, ReplicaError> {
        settles(self.inner.as_ref(), Instant::now() + SETTLES, true)?
            .ok_or_else(|| self.door.is_behind(&self.server, &self.domain))
    }

    /// Run a non-SQL replica read once settled, retrying if the replica moved or fell behind
    /// underneath it.
    fn settled_read<T>(
        &self,
        mut read: impl FnMut() -> Result<T, ReplicaError>,
    ) -> Result<T, ReplicaError> {
        let until = Instant::now() + SETTLES;
        let mut tries = 0;
        while let Some(before) = settles(self.inner.as_ref(), until, true)? {
            let value = read()?;
            cancel::check()?;
            let after = self.inner.arrears();
            if !after.behind && after.turn == before.turn {
                return Ok(value);
            }
            tries += 1;
            if tries >= AGAIN || Instant::now() >= until {
                break;
            }
        }
        Err(self.door.is_behind(&self.server, &self.domain))
    }

    /// Read `sql` through `read`, which answers with the revision its rows are
    /// of, until that is the one what is left out was worked out for. Every
    /// SQL read through [`Lesser`] waits for the replica to settle first.
    fn steady<T>(
        &self,
        sql: &str,
        read: impl Fn(&str) -> Result<(T, Option<String>), ReplicaError>,
    ) -> Result<T, ReplicaError> {
        cancel::check()?;
        let concerns = sql::concerns(sql);
        let (mut moved, until) = (false, Instant::now() + SETTLES);
        for _ in 0..AGAIN {
            let Some(before) = settles(self.inner.as_ref(), until, true)? else {
                return Err(self.door.is_behind(&self.server, &self.domain));
            };
            if !concerns {
                let (rows, _) = read(sql)?;
                cancel::check()?;
                let after = self.inner.arrears();
                if !after.behind && after.turn == before.turn {
                    return Ok(rows);
                }
                if Instant::now() >= until {
                    break;
                }
                continue;
            }
            let (hidden, expected) =
                self.door
                    .hidden(&self.server, &self.domain, self.inner.as_ref(), moved)?;
            cancel::check()?;
            let rewritten = self.over(sql, &hidden)?;
            cancel::check()?;
            let (rows, revision) = read(&rewritten)?;
            cancel::check()?;
            // Rows of one change can be there before those of the next.
            let after = self.inner.arrears();
            let is_whole = !after.behind && after.turn == before.turn;
            if is_whole && (revision.is_none() || revision == expected) {
                return Ok(rows);
            }
            moved = revision != expected;
            if Instant::now() >= until {
                break;
            }
        }
        cancel::check()?;
        if self.inner.arrears().behind {
            return Err(self.door.is_behind(&self.server, &self.domain));
        }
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
        failed: &mut Option<ReplicaError>,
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
                let pages = match self.inner.remote_query("files.history", params) {
                    Ok(pages) => pages,
                    Err(error) => {
                        *failed = Some(error);
                        replay.mark_incomplete();
                        return (replay, None);
                    }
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
        mut also: HashSet<String>,
        named: &HashSet<String>,
        budget: &mut Budget,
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
                // Whatever the reason, a history that is not there is left out of the answer.
                let (replay, last_event) = self.fetch_entry_history(eid, cached, &mut None);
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
            // None of a file with another domain's label is asked for. First every text the page itself
            // names, for its event is left out without it.
            let labelled = labelled_entries(self.inner.as_ref(), &hidden)?;
            let (asked, still_unread): (Vec<Unread>, Vec<Unread>) = to_warm
                .into_iter()
                .filter(|(u, roles)| {
                    let judged = &self.door.judged;
                    !labelled.contains(&u.entry)
                        && judged.open_for_roles(*roles, &u.content, u.size).is_none()
                })
                .map(|(u, _)| u)
                .partition(|u| named.contains(&u.content));
            self.door
                .bring_page(&self.server, &self.domain, &asked, budget);
            if !still_unread.is_empty() {
                cancel::check()?;
                self.door.bring_for(
                    &self.server,
                    &self.domain,
                    &still_unread,
                    FETCH_MOST,
                    FETCHES,
                    budget.until.saturating_duration_since(Instant::now()),
                );
            }
            cancel::check()?;
            // The rows may have moved in that time, whether a text came or not. What was left out before
            // stays out: nobody looked at what it was called earlier.
            hidden = self
                .door
                .current(&self.server, &self.domain, self.inner.as_ref())?;
            also.extend(hidden_among(self.inner.as_ref(), &hidden, named)?);
        }

        Ok(rows
            .into_iter()
            .filter_map(|row| {
                filter_files_history(row, params, &hidden, &self.door.judged, &also, &histories)
            })
            .collect())
    }

    /// `hidden` once the files among `ids` that nobody has read yet are read, wherever their texts
    /// are: what the server tells of such a file is left out for that alone, and nothing says so.
    fn read_named(
        &self,
        hidden: Arc<Hidden>,
        ids: &HashSet<String>,
        budget: &mut Budget,
    ) -> Result<Arc<Hidden>, ReplicaError> {
        let unread = hidden.unread.iter();
        let named: Vec<Unread> = unread
            .filter(|unread| ids.contains(&unread.entry))
            .cloned()
            .collect();
        self.read_texts(hidden, named, budget)
    }

    /// `hidden` once `texts` are read, for as long as `budget` and the caller allow. The rows may have
    /// moved while that was waited for, so whoever waited looks at them again, also where nothing came.
    fn read_texts(
        &self,
        hidden: Arc<Hidden>,
        mut texts: Vec<Unread>,
        budget: &mut Budget,
    ) -> Result<Arc<Hidden>, ReplicaError> {
        texts.retain(|unread| !self.door.judged.has(&unread.content));
        if texts.is_empty() {
            return Ok(hidden);
        }
        // One of another domain's label is not brought here at all.
        let labelled = labelled_entries(self.inner.as_ref(), &hidden)?;
        texts.retain(|unread| !labelled.contains(&unread.entry));
        if !self
            .door
            .bring_page(&self.server, &self.domain, &texts, budget)
        {
            return Ok(hidden);
        }
        cancel::check()?;
        self.door
            .current(&self.server, &self.domain, self.inner.as_ref())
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

    /// The history of a file as the server has it now, or nothing where it cannot be had whole.
    fn whole_history(&self, entry_id: &str) -> Result<Option<Arc<EntryHistory>>, ReplicaError> {
        cancel::check()?;
        let key = (
            self.server.clone(),
            self.domain.clone(),
            entry_id.to_owned(),
        );
        let cached = lock(&self.door.history_roles).get(&key).cloned();
        let mut failed = None;
        let (replay, last_event) = self.fetch_entry_history(entry_id, cached, &mut failed);
        cancel::check()?;
        let Some(last_event) = last_event.filter(|_| !replay.is_incomplete()) else {
            self.evict_history(entry_id);
            // A server that did not answer said nothing of the file.
            return failed.map_or(Ok(None), Err);
        };
        let history = Arc::new(replay.snapshot(None));
        self.cache_history(entry_id, CachedHistory { replay, last_event });
        Ok((!history.incomplete).then_some(history))
    }

    /// Whether the rows here are as new as the server's were when this was asked, once they had time.
    fn is_caught_up(&self) -> Result<bool, ReplicaError> {
        let started = Instant::now();
        let is_late = || self.door.is_over() || started.elapsed() > CATCH_UP;
        let is_caught_up = self.inner.caught_up(&is_late)?;
        cancel::check()?;
        Ok(is_caught_up)
    }

    /// Wait until the rows here are as new as the server's were when this was asked: a place or a
    /// mark that has not come yet would let through what is private by now.
    fn catch_up(&self, operation_id: &str) -> Result<(), ReplicaError> {
        if !self.is_caught_up()? {
            if self.inner.arrears().behind {
                return Err(self.door.is_behind(&self.server, &self.domain));
            }
            return Err(unread("this device is not as far as the server yet"));
        }
        // A one-shot command about files holds no ledger of the graph, and asks nothing of it.
        let judged_by = match operation_id {
            "graph.preview_reversal" => &JUDGED_BY[..],
            _ => &JUDGED_BY[..2],
        };
        for (table, variable) in judged_by {
            if !self.inner.granted(table, variable)?.contains(&self.domain) {
                return Err(unread(
                    "this device does not hold what tells private files apart",
                ));
            }
        }
        Ok(())
    }

    /// What a file's text `content`, held under names of `roles`, is: open, private, or not read.
    fn is_open_text(
        &self,
        hidden: &Hidden,
        content: &str,
        roles: Roles,
        size: Option<u64>,
    ) -> Option<bool> {
        // A text nobody read is left out like a private one, and may turn out to be open.
        let is_known = roles.is_none() || self.door.judged.has(content);
        if is_known && hidden.contents.contains(content) {
            Some(false)
        } else if roles.is_none() {
            Some(!self.door.judged.is_all_private(content))
        } else {
            self.door.judged.open_for_roles(roles, content, size)
        }
    }

    /// What a reversal would do, whole or not at all: a preview with a part left out
    /// would say that there is one. Whatever cannot be read or proved open is refused.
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
        self.catch_up(operation_id)?;
        let mut hidden = self
            .door
            .current(&self.server, &self.domain, self.inner.as_ref())?;
        cancel::check()?;
        let value = Value::Object(row);
        if operation_id == "files.preview_reversal" {
            let Some(ops) = files_plan(&value, params, &hidden.meta.entry_meta) else {
                return Err(private());
            };
            let mut named = HashSet::new();
            all_ids(&value, &mut named);
            // Read what is unread of the files it names, or has a content of it.
            let live_unread: Vec<Unread> = hidden
                .unread
                .iter()
                .filter(|u| named.contains(&u.entry) || named.contains(&u.content))
                .cloned()
                .collect();
            if self.warm_unread_batch(&hidden, &live_unread)? {
                hidden = self
                    .door
                    .current(&self.server, &self.domain, self.inner.as_ref())?;
                cancel::check()?;
            }

            // A plan gives a file a name, a place or a text it had before, and the rows here may be
            // older than the server's. So the file is asked for whole: every text it ever held, under
            // each name it held it by, has to be open.
            let mut checked_contents: Vec<(String, String, Roles, Option<u64>)> = Vec::new();
            // The row here may still have it where it lay before.
            let mut folders: Vec<String> = Vec::new();
            for op in ops {
                let of = |key: &str| op.get(key).and_then(Value::as_str);
                let entry_id = of("id").ok_or_else(private)?;
                let meta = hidden.meta.entry_meta.get(entry_id);
                if !meta.is_some_and(|m| m.file) && of("content_id").is_none() {
                    continue;
                }
                let hist = self.whole_history(entry_id)?.ok_or_else(private)?;
                // One that ends before the revision the plan is about is not whole.
                let is_whole = of("expected_revision")
                    .is_some_and(|revision| hist.rev_content.contains_key(revision));
                let is_its_own = [of("content_id"), meta.and_then(|m| m.content.as_deref())]
                    .into_iter()
                    .flatten()
                    .all(|content| hist.content_roles.contains_key(content));
                if !is_whole || !is_its_own {
                    return Err(private());
                }
                folders.push(hist.parent.clone().ok_or_else(private)?);
                let mut now = Roles::NONE;
                for name in [of("name"), meta.map(|m| m.name.as_str())]
                    .into_iter()
                    .flatten()
                {
                    now.union(Roles::of_name(name));
                }
                for (content, (roles, size)) in &hist.content_roles {
                    let mut roles = *roles;
                    roles.union(now);
                    checked_contents.push((entry_id.to_owned(), content.clone(), roles, *size));
                }
            }

            // What was not read yet is left out, too, the file and its text, and may turn out to be
            // open.
            let mut to_warm: Vec<Unread> = Vec::new();
            let mut seen_warm: HashSet<String> = HashSet::new();
            for (eid, cid, roles, size) in &checked_contents {
                let is_known = roles.is_none() || self.door.judged.has(cid);
                // What is known needs no further look.
                let is_shut = hidden.private.contains(eid);
                let is_open = self.is_open_text(&hidden, cid, *roles, *size);
                if is_shut || (is_known && is_open == Some(false)) {
                    return Err(private());
                }
                if !is_known && seen_warm.insert(cid.clone()) {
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
            let mut is_whole = true;
            if !to_warm.is_empty() {
                let labelled = labelled_entries(self.inner.as_ref(), &hidden)?;
                to_warm.retain(|unread| !labelled.contains(&unread.entry));
                is_whole = self.door.bring_all(&self.server, &self.domain, &to_warm);
                hidden = self
                    .door
                    .current(&self.server, &self.domain, self.inner.as_ref())?;
                cancel::check()?;
            }
            // Reading them takes its time: a mark may have come meanwhile.
            let is_in_open = |folder: &String| {
                hidden.meta.entry_meta.contains_key(folder) && !hidden.entries.contains(folder)
            };
            if !folders.iter().all(is_in_open) {
                return Err(private());
            }
            let mut is_read = true;
            for (_, cid, roles, size) in &checked_contents {
                match self.is_open_text(&hidden, cid, *roles, *size) {
                    Some(true) => {}
                    // Nobody said that it is private: it could not be read, or not in time.
                    None if !is_whole => is_read = false,
                    _ => return Err(private()),
                }
            }
            if !is_read {
                return Err(unread(
                    "not every earlier text of the file could be read yet",
                ));
            }
        } else {
            // Read what is unread of the files it names, itself or by their nodes.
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

        if operation_id == "graph.preview_reversal"
            && !graph_preview_is_open(&value, params, &hidden, self.inner.as_ref())?
        {
            return Err(private());
        }
        let mut ids = HashSet::new();
        all_ids(&value, &mut ids);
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
        self.settled_read(|| self.inner.presence(scope_key))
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
        self.settled_read(|| self.inner.fetch_blob(blob))
    }

    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.settled_read(|| self.inner.cached_blob(blob))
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
        self.settled_read(|| self.inner.row_writes(table, row_id, field))
    }

    fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
        self.settled_read(|| self.inner.row_unheard(table, row_id))
    }

    /// The values of a refused commit are rows, too: none of a table that may be
    /// the lesser one is told.
    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        self.settled_read(|| {
            if TABLES.contains(&table) {
                return Ok(Vec::new());
            }
            self.inner.refused_commits(table)
        })
    }

    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        self.inner.granted(table, variable)
    }

    fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
        self.inner.awaited(unit)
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
        self.settled()?;
        let rows = self.inner.remote_query(operation_id, params.clone())?;
        cancel::check()?;
        if matches!(
            operation_id,
            "graph.preview_reversal" | "files.preview_reversal"
        ) {
            return self.filter_preview_reversal(operation_id, &params, rows);
        }
        if rows.is_empty() {
            self.settled()?;
            return Ok(rows);
        }
        // The server may know of a mark that has not come here: the answer is looked through with
        // rows that are as new as it.
        if !self.is_caught_up()? {
            return Err(self.door.is_behind(&self.server, &self.domain));
        }
        let hidden = self
            .door
            .current(&self.server, &self.domain, self.inner.as_ref())?;
        cancel::check()?;
        let mut ids = HashSet::new();
        for value in rows.iter().flat_map(Map::values) {
            all_ids(value, &mut ids);
        }
        let mut budget = Budget::begin(self.door.ends());
        let mut hidden = hidden;
        // What is private now stays out of this answer, also where its row goes while texts are read.
        let private: Vec<String> = ids.intersection(&hidden.private).cloned().collect();
        let first = Arc::clone(&hidden);
        if NAME_FILES.contains(&operation_id) {
            // The history has a second step, for the older texts of the files it tells: half is left for it.
            let until = budget.until;
            if operation_id == "files.history" {
                budget.until -= until.saturating_duration_since(Instant::now()) / 2;
            }
            hidden = self.read_named(hidden, &ids, &mut budget)?;
            budget.until = until;
        }
        if operation_id == "files.unreviewed" {
            let mut older = Vec::new();
            for value in rows.iter().flat_map(Map::values) {
                texts_in(value, &hidden, &mut older);
            }
            hidden = self.read_texts(hidden, older, &mut budget)?;
        }
        let mut also = hidden_among(self.inner.as_ref(), &hidden, &ids)?;
        also.extend(private);
        // Nor is one told that was left out for its text, unless that is known to be open by now and its
        // row is still here to say what it is.
        also.extend(
            ids.intersection(&first.entries)
                .filter(|id| {
                    let was = first.meta.entry_meta.get(*id).filter(|was| was.file);
                    let is_shut = was.is_some_and(|was| {
                        let open = |content: &String| {
                            self.door.judged.open_for(&was.name, content, was.size) == Some(true)
                        };
                        crate::hidden::can_hold_a_tag(&was.name)
                            && !was.content.as_ref().is_some_and(open)
                    });
                    is_shut || !hidden.meta.known.contains(*id)
                })
                .cloned(),
        );
        cancel::check()?;
        if operation_id == "context.evidence_snapshot" {
            return Ok(rows
                .into_iter()
                .filter_map(|row| filter_evidence_snapshot(row, &hidden, &self.door.judged, &also))
                .collect());
        }
        if operation_id == "files.history" {
            return self.filter_history_rows(rows, &params, hidden, also, &ids, &mut budget);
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

    fn is_behind(&self) -> bool {
        self.inner.is_behind()
    }

    fn sync_now(&self) {
        self.inner.sync_now();
    }

    fn caught_up(&self, gives_up: &dyn Fn() -> bool) -> Result<bool, ReplicaError> {
        self.inner.caught_up(gives_up)
    }

    fn source_write_gen(&self) -> u64 {
        let inner = self.inner.source_write_gen();
        let judged = self.door.judged.moved().wrapping_mul(2);
        inner.wrapping_add(judged)
    }

    fn arrears(&self) -> Arrears {
        self.inner.arrears()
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

    fn lets_out(&self, change: &Value) -> Result<bool, ReplicaError> {
        let hidden = self
            .door
            .current(&self.server, &self.domain, self.inner.as_ref())?;
        let sight = Sight {
            hidden: &hidden,
            judged: &self.door.judged,
            also: HashSet::new(),
            from_elsewhere: false,
        };
        Ok(!(sight.tells(change) || marks(change)))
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

/// The steps of a file reversal's preview, when it has the shape of one, is of the event
/// that was asked for and names no entry that is not in the rows here.
fn files_plan<'a>(
    value: &'a Value,
    params: &Value,
    entries: &HashMap<String, crate::hidden::EntryMeta>,
) -> Option<&'a Vec<Value>> {
    let of = |key: &str| value.get(key).and_then(Value::as_str);
    let event = of("target_event_id")?;
    let asked = params.get("event_id").and_then(Value::as_str);
    let plan = value.get("plan")?.as_array()?;
    let is_one = match of("status")? {
        "ready" => !plan.is_empty(),
        "conflict" | "rejected" => true,
        _ => false,
    };
    let is_known = |id: &str| entries.contains_key(id);
    let has_entry = |op: &Value| op.get("id").and_then(Value::as_str).is_some_and(is_known);
    let mut ids = HashSet::new();
    all_ids(value, &mut ids);
    // An event that is not there is named as the entity of the conflict, too.
    let mut ids = ids.iter().filter(|id| is_ulid(id) && *id != event);
    let is_open = asked.is_none_or(|asked| asked == event)
        && plan.iter().all(has_entry)
        && ids.all(|id| is_known(id));
    (is_one && is_open).then_some(plan)
}

/// Whether nothing a graph reversal's preview names or quotes is left out, ever was, or is
/// unknown here.
///
/// It asks the same of every id, wherever it stands: a field somebody adds names an id
/// like any other.
fn graph_preview_is_open(
    value: &Value,
    params: &Value,
    hidden: &Hidden,
    replica: &dyn Replica,
) -> Result<bool, ReplicaError> {
    let Ok(preview) = serde_json::from_value::<Preview>(value.clone()) else {
        return Ok(false);
    };
    let event = preview.target_event_id.as_str();
    let asked = params.get("event_id").and_then(Value::as_str);
    if asked.is_some_and(|asked| asked != event) || marks(value) {
        return Ok(false);
    }
    let (ops, retained) = match &preview.plan {
        Some(plan) if plan.target_event_id == event => (&plan.ops[..], &plan.retained[..]),
        None if preview.outcome == PreviewOutcome::Rejected => (&[][..], &[][..]),
        _ => return Ok(false),
    };
    // A relation or a text the event made or ended may be in no row here. It is known by the
    // nodes it belongs to, which stand beside it.
    let mut placed: HashSet<&str> = HashSet::new();
    // The nodes some words of which are in it.
    let mut quoted: HashSet<String> = HashSet::new();
    let images = ops.iter().flat_map(|op| {
        let sides = [&op.before_value, &op.after_value].into_iter().flatten();
        sides.map(|image| (op.entity_id.as_deref(), image))
    });
    for (id, image) in images.chain(retained.iter().map(|image| (None, image))) {
        let of = |key: &str| image.get(key).and_then(Value::as_str);
        if ["from_id", "to_id", "node_id", "owner_node_id"]
            .into_iter()
            .any(|key| of(key).is_some())
        {
            placed.extend(id.into_iter().chain(of("id")));
        }
        quoted.extend(of("owner_node_id").map(str::to_owned));
    }
    let nodes = ops.iter().filter(|op| op.entity_type == EntityType::Node);
    quoted.extend(nodes.filter_map(|op| op.entity_id.clone()));

    let (mut named, mut own) = (HashSet::new(), HashSet::new());
    ids_apart(value, &mut named, &mut own);
    named.retain(|id| is_ulid(id) && id != event && !placed.contains(id.as_str()));
    // What a person wrote into a note's properties may hold ids of anything, a recording's session
    // among them. They need not be known here, but none of what is left out may be told by them.
    own.retain(|id| hidden.meta.known.contains(id) || hidden.meta.known_tags.contains(id));
    named.extend(own);
    let meta = &hidden.meta;
    let mut elsewhere: HashSet<String> = named
        .iter()
        .filter(|id| !meta.known.contains(*id) && !meta.known_tags.contains(*id))
        .cloned()
        .collect();
    for (table, sides) in [
        ("kg_edges", &["from_id", "to_id"][..]),
        ("kg_contents", &["owner_node_id"][..]),
    ] {
        if elsewhere.is_empty() || !meta.columns.contains_key(table) {
            continue;
        }
        cancel::check()?;
        let rows = replica.query(
            &format!(
                "SELECT id, {} FROM {table} WHERE id IN (SELECT value FROM json_each(?1))",
                sides.join(", ")
            ),
            &[json!(json!(elsewhere).to_string())],
        )?;
        for row in rows {
            let of = |key: &str| row.get(key).and_then(Value::as_str);
            let ends: Vec<String> = sides
                .iter()
                .filter_map(|side| of(side))
                .map(str::to_owned)
                .collect();
            if let (true, Some(id)) = (ends.iter().all(|end| meta.known.contains(end)), of("id")) {
                elsewhere.remove(id);
            }
            if table == "kg_contents" {
                quoted.extend(ends.iter().cloned());
            }
            named.extend(ends);
        }
    }
    let is_out = |id: &String| {
        hidden.nodes.contains(id)
            || hidden.entries.contains(id)
            || hidden.tags.contains(id)
            || hidden.marks.contains(id)
    };
    // The words of a folder with something left out in it may tell of that, whoever wrote them.
    if !elsewhere.is_empty()
        || named.iter().any(is_out)
        || quoted.iter().any(|id| hidden.holding.contains(id))
    {
        return Ok(false);
    }
    named.extend(quoted);
    Ok(!once_marked(hidden, &named, replica)?)
}

/// The refusal of what could not be looked at to its end: nobody said that it is private.
fn unread(message: &str) -> ReplicaError {
    ReplicaError::Remote {
        code: crate::UNREAD.to_owned(),
        message: message.to_owned(),
        retryable: true,
    }
}

/// Every id in `value`: `own` are those in the properties a note's own text gave its node.
fn ids_apart(value: &Value, named: &mut HashSet<String>, own: &mut HashSet<String>) {
    match value {
        Value::Object(fields) => fields.iter().for_each(|(key, value)| match value {
            Value::Object(properties) if key == "properties" => {
                for (key, value) in properties {
                    if key == NOTES_OWN {
                        all_ids(value, own);
                    } else {
                        all_ids(value, named);
                    }
                }
            }
            _ => ids_apart(value, named, own),
        }),
        Value::Array(all) => all.iter().for_each(|value| ids_apart(value, named, own)),
        _ => all_ids(value, named),
    }
}

/// Whether one of `nodes` ever had the mark, as the events here tell.
fn once_marked(
    hidden: &Hidden,
    nodes: &HashSet<String>,
    replica: &dyn Replica,
) -> Result<bool, ReplicaError> {
    if hidden.marks.is_empty()
        || nodes.is_empty()
        || !hidden.meta.columns.contains_key("kg_event_ops")
    {
        return Ok(false);
    }
    cancel::check()?;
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
            json!(json!(hidden.marks).to_string()),
            json!(json!(nodes).to_string()),
        ],
    )?;
    Ok(!rows.is_empty())
}
