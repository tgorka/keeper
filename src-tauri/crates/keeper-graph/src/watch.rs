//! `graph.watch` (RJ/AD-3, KD/AD-9; feature `module`): the river view's
//! freshness. A tick names the nodes a replica commit changed; the view
//! reads its frame again.
//!
//! **The replica only** (INV-18): the stream follows the replica's own
//! state ([`keeper_ports::Replica::watch`]) and reads its file; nothing asks
//! the server.
//!
//! **A fingerprint per row.** At open the stream reads a fingerprint of
//! every graph row of the domain: a node's revision, lifecycle revision and
//! merge; an edge's revision with its ends; a content's revision with its
//! owner; a tag membership with its node. After each commit that moves the
//! replica's rows it reads them again and names every node whose
//! fingerprint, or an edge's, content's or tag's on it, changed — sorted,
//! at most [`MAX_CHANGED`], `more` past that. A commit touching no graph row
//! changes no fingerprint and emits nothing, but for one: a new revision of the
//! file a generated text was made from names that text's node, which is out of
//! date from then on (D-72). A folder described from its members is named in
//! the same way when what they say changes, or becomes known because the
//! graph's first pull is over (D-84). Decision (journey story 1.2):
//! fingerprints, not the graph's event rows, since a device may prune
//! `kg_events`.
//!
//! **A signature first.** Before any full read a tick computes each graph
//! table's signature in SQL (its row count and the totals of its revisions,
//! which only grow: an update moves a total, a removal a count) and reads
//! the fingerprints again only when it moved. A domain holding more than
//! [`MAX_PRINTED`] graph rows keeps the signature alone, and a tick that
//! moves it names no node and says `more` (read the frame again whole).
//!
//! The stream ends when the replica's state stops (the replica closed); a
//! read that fails ends it with `UNAVAILABLE` `storage_unavailable`. While more
//! of the domain is known to come than is here, a caller that is not the person
//! hears nothing, and the change once it has come.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use keeper_graph_api::GraphWatchEventVm;
use keeper_ports::{ReplicaError, ReplicaState, Source};
use keeper_runtime_api::{BoxStream, ErrorCode, OpError, Reply};
use serde_json::{json, Map, Value};
use tokio::sync::watch;

use crate::folder;
use crate::protocol::generated::{revision_text, SOURCE_NAME};
use crate::ui::Graph;

/// The most node ids one tick names.
pub const MAX_CHANGED: usize = 1000;
/// The most graph rows a watch fingerprints; past it, the signature alone.
pub const MAX_PRINTED: u64 = 100_000;

/// The modulus every summed term is taken under: integer sums, no float
/// rounding, no `i64` overflow (a million rows of terms below it).
const MODULUS: i64 = 1_000_000_007;

/// An integer checksum of `column`'s last eight characters, each weighted
/// by its place from `weight` on, under [`MODULUS`].
fn checksum(column: &str, weight: u32) -> String {
    let terms: Vec<String> = (1..=8u32)
        .map(|k| {
            format!(
                "coalesce(unicode(substr({column}, -{k}, 1)), 0) * {}",
                weight + k
            )
        })
        .collect();
    format!("(({}) % {MODULUS})", terms.join(" + "))
}

/// Per graph table, the statement of its signature: integers that move
/// with every insert, update and removal of its rows (revisions only grow;
/// a tag membership has none, so its ids and nodes are summed instead).
fn signatures() -> [String; 4] {
    let revision = |column: &str| format!("SUM(CAST({column} AS INTEGER) % {MODULUS})");
    [
        format!(
            "SELECT count(*) AS n, {} AS r, {} AS l, count(merged_into_id) AS m \
             FROM kg_nodes WHERE graph = ?1",
            revision("revision"),
            revision("lifecycle_revision")
        ),
        format!(
            "SELECT count(*) AS n, {} AS r FROM kg_edges WHERE graph = ?1",
            revision("revision")
        ),
        format!(
            "SELECT count(*) AS n, {} AS r FROM kg_contents WHERE graph = ?1",
            revision("revision")
        ),
        format!(
            "SELECT count(*) AS n, SUM(({} + {}) % {MODULUS}) AS c \
             FROM kg_node_tags WHERE graph = ?1",
            checksum("id", 0),
            checksum("node_id", 8)
        ),
    ]
}

/// `columns` of every node `n` whose text was made from the file `f`. The
/// properties are parsed only where they name that at all, and `CROSS` keeps
/// SQLite from starting at every file.
fn made_from(columns: &str) -> String {
    format!(
        "SELECT {columns} FROM kg_nodes n CROSS JOIN files_entries f ON f.domain = n.graph \
           AND f.id = json_extract(n.properties, '$.\"{SOURCE_NAME}\".entry_id') \
         WHERE n.graph = ?1 AND instr(n.properties, '{SOURCE_NAME}') > 0"
    )
}

/// The rows of `sql` for `source`'s domain; none of a table the replica does
/// not have yet.
fn read_rows(source: &Source, sql: &str) -> Result<Vec<Map<String, Value>>, Unread> {
    match source.replica.query(sql, &[json!(source.database)]) {
        Ok(rows) => Ok(rows),
        Err(error) if error.to_string().contains("no such table") => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// Whether every graph row of `source`'s domain is on this device.
fn whole(source: &Source) -> bool {
    Graph::new(source.replica.as_ref(), &source.database).whole()
}

/// The domain's graph signature, and how many graph rows it holds.
pub(crate) fn signature(source: &Source) -> Result<(String, u64), Unread> {
    let mut out = String::new();
    let mut rows = 0u64;
    for sql in signatures() {
        if let Some(row) = read_rows(source, &sql)?.first() {
            rows = rows.saturating_add(row.get("n").and_then(Value::as_u64).unwrap_or(0));
            out.push_str(&Value::Object(row.clone()).to_string());
        }
        out.push('|');
    }
    let columns = format!("count(*) AS n, SUM(CAST(f.revision AS INTEGER) % {MODULUS}) AS r");
    if let Some(row) = read_rows(source, &made_from(&columns))?.first() {
        out.push_str(&Value::Object(row.clone()).to_string());
    }
    // The last rows of a first pull may be of no table counted here.
    out.push_str(if whole(source) { "|whole" } else { "|partial" });
    Ok((out, rows))
}

/// One row's fingerprint and the nodes it is on.
type Print = (String, Vec<String>);
/// Every graph row of the domain, by `(table, id)`.
pub(crate) type Prints = HashMap<(&'static str, String), Print>;

/// The statements that read the fingerprints: per table, the row id, its
/// fingerprint and the node ids it is on.
const READS: [(&str, &str); 4] = [
    (
        "kg_nodes",
        "SELECT id, revision, lifecycle_revision, merged_into_id FROM kg_nodes WHERE graph = ?1",
    ),
    (
        "kg_edges",
        "SELECT id, revision, from_id, to_id FROM kg_edges WHERE graph = ?1",
    ),
    (
        "kg_contents",
        "SELECT id, revision, owner_node_id FROM kg_contents WHERE graph = ?1",
    ),
    (
        "kg_node_tags",
        "SELECT id, node_id FROM kg_node_tags WHERE graph = ?1",
    ),
];

fn field(row: &Map<String, Value>, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => revision_text(other).unwrap_or_else(|| other.to_string()),
    }
}

/// Every graph row of `source`'s domain, fingerprinted. A table the
/// replica does not have yet holds no row.
pub(crate) fn fingerprints(source: &Source) -> Result<Prints, Unread> {
    let mut prints = Prints::new();
    for (table, sql) in READS {
        for row in read_rows(source, sql)? {
            let id = field(&row, "id");
            let print = match table {
                "kg_nodes" => (
                    format!(
                        "{}|{}|{}",
                        field(&row, "revision"),
                        field(&row, "lifecycle_revision"),
                        field(&row, "merged_into_id")
                    ),
                    vec![id.clone()],
                ),
                "kg_edges" => {
                    let (from, to) = (field(&row, "from_id"), field(&row, "to_id"));
                    (
                        format!("{}|{from}|{to}", field(&row, "revision")),
                        vec![from, to],
                    )
                }
                "kg_contents" => {
                    let owner = field(&row, "owner_node_id");
                    (format!("{}|{owner}", field(&row, "revision")), vec![owner])
                }
                _ => {
                    let node = field(&row, "node_id");
                    (node.clone(), vec![node])
                }
            };
            prints.insert((table, id), print);
        }
    }
    for row in read_rows(source, &made_from("n.id AS id, f.revision AS revision"))? {
        let node = field(&row, "id");
        let print = (field(&row, "revision"), vec![node.clone()]);
        prints.insert(("files_entries", node), print);
    }
    let folders = read_rows(source, &folder::described())?;
    let folders: Vec<String> = folders.iter().map(|row| field(row, "id")).collect();
    let members = read_rows(source, &folder::members(&folder::described()))?;
    let known = whole(source);
    for (id, digest) in folder::digests(&folders, &members) {
        // Without them all a reader says that it does not know.
        let digest = digest.filter(|_| known).unwrap_or_default();
        prints.insert(("members", id.clone()), (digest, vec![id]));
    }
    Ok(prints)
}

/// The nodes on every row that is new, gone or changed between `was` and
/// `now`, sorted.
fn changed(was: &Prints, now: &Prints) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (key, print) in now {
        if was.get(key) != Some(print) {
            out.extend(print.1.iter().cloned());
            if let Some(old) = was.get(key) {
                out.extend(old.1.iter().cloned());
            }
        }
    }
    for (key, print) in was {
        if !now.contains_key(key) {
            out.extend(print.1.iter().cloned());
        }
    }
    out.retain(|id| !id.is_empty());
    out
}

fn storage(detail: impl Into<String>) -> OpError {
    OpError::new(ErrorCode::Unavailable, "storage_unavailable", detail)
}

/// What the stream follows between ticks.
struct Following {
    source: Source,
    state: watch::Receiver<ReplicaState>,
    rows: u64,
    /// The most graph rows fingerprinted ([`MAX_PRINTED`] but in tests).
    max_printed: u64,
    signature: String,
    /// `None` past [`MAX_PRINTED`] graph rows: the signature alone.
    prints: Option<Prints>,
    /// The last read was put off ([`Unread::Behind`]).
    is_owed: bool,
}

/// How soon a graph is read again of which more is still to come.
const SOON: Duration = Duration::from_millis(500);

/// Why a tick read nothing.
#[derive(Debug)]
pub(crate) enum Unread {
    /// More of the domain is known to come than is here, and this caller is told
    /// nothing until then (`keeper_private`): it says nothing meanwhile.
    Behind,
    Failed(String),
}

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Behind => "more of this drive is still to come",
            Self::Failed(detail) => detail,
        })
    }
}

impl From<ReplicaError> for Unread {
    fn from(error: ReplicaError) -> Self {
        match error {
            ReplicaError::Remote { code, .. } if code == keeper_private::BEHIND => Self::Behind,
            error => Self::Failed(error.to_string()),
        }
    }
}

/// What one tick read: the signature, and the fingerprints when the
/// domain is small enough to hold them (`None` past [`MAX_PRINTED`]).
type Read = (String, Option<Prints>);

/// The signature, and the fingerprints only when it moved from `was` and
/// the domain holds at most [`MAX_PRINTED`] graph rows (the signature is
/// read first, so a commit landing between is in the fingerprints and
/// moves the next signature). `None`: the signature did not move.
fn read(source: &Source, was: Option<&str>, max_printed: u64) -> Result<Option<Read>, Unread> {
    let (signature, rows) = signature(source)?;
    if was == Some(signature.as_str()) {
        return Ok(None);
    }
    let prints = if rows > max_printed {
        None
    } else {
        Some(fingerprints(source)?)
    };
    Ok(Some((signature, prints)))
}

/// The next tick, with what follows it (`None`: the stream ends after it).
type Next = Pin<Box<dyn Future<Output = (Option<Following>, Option<Reply>)> + Send>>;

fn next(mut following: Following) -> Next {
    Box::pin(async move {
        loop {
            if std::mem::take(&mut following.is_owed) {
                following.rows = u64::MAX;
                tokio::time::sleep(SOON).await;
            } else if following.state.changed().await.is_err() {
                return (None, None);
            }
            let rows = following.state.borrow_and_update().rows;
            if rows == following.rows {
                continue;
            }
            following.rows = rows;
            let source = following.source.clone();
            let was = following.signature.clone();
            let max_printed = following.max_printed;
            // The revision after the reads: a commit landing during them is
            // in what they read, and the revision names it.
            let read = tokio::task::spawn_blocking(move || {
                read(&source, Some(&was), max_printed)
                    .map(|read| (source.replica.state().rows, read))
            })
            .await;
            let (revision, now) = match read {
                Ok(Ok((_, None))) => continue,
                Ok(Ok((revision, Some(now)))) => (revision, now),
                Ok(Err(Unread::Behind)) => {
                    following.is_owed = true;
                    continue;
                }
                Ok(Err(Unread::Failed(detail))) => {
                    return (None, Some(Err(storage(detail))));
                }
                Err(error) => return (None, Some(Err(storage(error.to_string())))),
            };
            let (signature, prints) = now;
            following.signature = signature;
            let (changed, more) = match (&following.prints, &prints) {
                (Some(was), Some(now)) => {
                    let ids = changed(was, now);
                    let more = ids.len() > MAX_CHANGED;
                    (ids.into_iter().take(MAX_CHANGED).collect(), more)
                }
                // Past the bound, or just back under it: nothing to diff.
                _ => (Vec::new(), true),
            };
            following.prints = prints;
            if changed.is_empty() && !more {
                continue;
            }
            let event = GraphWatchEventVm {
                domain: following.source.database.clone(),
                revision: revision.to_string(),
                changed,
                more,
            };
            let reply = serde_json::to_value(event)
                .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()));
            return (Some(following), Some(reply));
        }
    })
}

/// The ticks of one watch.
struct Ticks(Option<Next>);

impl futures_core::Stream for Ticks {
    type Item = Reply;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Reply>> {
        let Some(pending) = self.0.as_mut() else {
            return Poll::Ready(None);
        };
        let (following, reply) = match pending.as_mut().poll(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(done) => done,
        };
        self.0 = following.map(next);
        Poll::Ready(reply)
    }
}

/// `graph.watch` over `source`'s replica: no opening event; a tick after
/// each commit that changes the domain's graph rows, until the replica
/// closes. The fingerprints are read now, at open, so a commit made after
/// this returns is a tick.
pub fn watch(source: Source) -> BoxStream<'static, Reply> {
    watch_with(source, MAX_PRINTED)
}

/// [`watch`] fingerprinting at most `max_printed` graph rows.
pub(crate) fn watch_with(source: Source, max_printed: u64) -> BoxStream<'static, Reply> {
    let mut state = source.replica.watch();
    let rows = state.borrow_and_update().rows;
    // Read at open, so a commit after open is a tick; off the worker's
    // async duty on a multi-thread runtime, directly elsewhere.
    let multi = tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    let opened = if multi {
        tokio::task::block_in_place(|| read(&source, None, max_printed))
    } else {
        read(&source, None, max_printed)
    };
    let is_owed = matches!(opened, Err(Unread::Behind));
    let (signature, prints) = match opened {
        Ok(Some(read)) => read,
        Ok(None) => (String::new(), Some(Prints::new())),
        // What it held when it was opened is not known: the first tick says `more`.
        Err(Unread::Behind) => (String::new(), None),
        Err(Unread::Failed(detail)) => {
            return keeper_runtime_api::stream_error(storage(detail));
        }
    };
    Box::pin(Ticks(Some(next(Following {
        source,
        state,
        rows,
        max_printed,
        signature,
        prints,
        is_owed,
    }))))
}
