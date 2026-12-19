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
//! changes no fingerprint and emits nothing. Decision (journey story 1.2):
//! a full read per tick, not the graph's event rows, since a device may
//! prune `kg_events`.
//!
//! The stream ends when the replica's state stops (the replica closed); a
//! read that fails ends it with `UNAVAILABLE` `storage_unavailable`.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use keeper_graph_api::GraphWatchEventVm;
use keeper_ports::{ReplicaState, Source};
use keeper_runtime_api::{BoxStream, ErrorCode, OpError, Reply};
use serde_json::{json, Map, Value};
use tokio::sync::watch;

use crate::protocol::generated::revision_text;

/// The most node ids one tick names.
pub const MAX_CHANGED: usize = 1000;

/// One row's fingerprint and the nodes it is on.
type Print = (String, Vec<String>);
/// Every graph row of the domain, by `(table, id)`.
type Prints = HashMap<(&'static str, String), Print>;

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
fn fingerprints(source: &Source) -> Result<Prints, String> {
    let mut prints = Prints::new();
    for (table, sql) in READS {
        let rows = match source.replica.query(sql, &[json!(source.database)]) {
            Ok(rows) => rows,
            Err(error) if error.to_string().contains("no such table") => continue,
            Err(error) => return Err(error.to_string()),
        };
        for row in rows {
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
    prints: Prints,
}

/// The next tick, with what follows it (`None`: the stream ends after it).
type Next = Pin<Box<dyn Future<Output = (Option<Following>, Option<Reply>)> + Send>>;

fn next(mut following: Following) -> Next {
    Box::pin(async move {
        loop {
            if following.state.changed().await.is_err() {
                return (None, None);
            }
            let rows = following.state.borrow_and_update().rows;
            if rows == following.rows {
                continue;
            }
            following.rows = rows;
            let source = following.source.clone();
            // The revision after the read: a commit landing during it is in
            // the prints, and the revision names it.
            let read = tokio::task::spawn_blocking(move || {
                fingerprints(&source).map(|prints| (source.replica.state().rows, prints))
            })
            .await;
            let (revision, now) = match read {
                Ok(Ok(read)) => read,
                Ok(Err(detail)) => return (None, Some(Err(storage(detail)))),
                Err(error) => return (None, Some(Err(storage(error.to_string())))),
            };
            let ids = changed(&following.prints, &now);
            following.prints = now;
            if ids.is_empty() {
                continue;
            }
            let more = ids.len() > MAX_CHANGED;
            let event = GraphWatchEventVm {
                domain: following.source.database.clone(),
                revision: revision.to_string(),
                changed: ids.into_iter().take(MAX_CHANGED).collect(),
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
    let mut state = source.replica.watch();
    let rows = state.borrow_and_update().rows;
    // Read at open, so a commit after open is a tick; off the worker's
    // async duty on a multi-thread runtime, directly elsewhere.
    let multi = tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    let read = if multi {
        tokio::task::block_in_place(|| fingerprints(&source))
    } else {
        fingerprints(&source)
    };
    let prints = match read {
        Ok(prints) => prints,
        Err(detail) => return keeper_runtime_api::stream_error(storage(detail)),
    };
    Box::pin(Ticks(Some(next(Following {
        source,
        state,
        rows,
        prints,
    }))))
}
