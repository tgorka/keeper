//! The mark `keeper:written` on a node (D-59, D-64): `true` says that the
//! file's text was written in keeper's own editor at its person's hand, and an
//! agent believes it. The worst that can happen is a marked node over bytes
//! from elsewhere, so nothing here trusts an order of events:
//!
//! - **Nobody but keeper's window sets it.** [`would_mark`] finds a change that
//!   would, whether it names the mark or not; the module refuses it to every
//!   other caller.
//! - **It goes before the bytes do.** [`NodeMarks`] is the files side's port
//!   ([`WrittenMarks`]): it takes the mark from every node that names a file,
//!   as the server holds them, and from one an edit of this device still waits
//!   to make.
//! - **It is sent only over what was written.** Between the making of a marked
//!   node and its arrival another device may put other bytes into the file. What
//!   the editor wrote is kept beside the queued edit ([`Written`]); the mark is
//!   struck from an edit whose file holds something else ([`before`]), and the
//!   file is looked at once more when the node is there ([`after`]), also by the
//!   next run of keeper when this one ended in between.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_ports::written::{MarkStays, WrittenMarks};
use keeper_ports::{ErrorClass, LinkState, Source};
use serde_json::{json, Map, Value};

use crate::client::{GraphClient, GraphClientError};
use crate::lifecycle::Lifecycle;
use crate::outcome::GraphOutcome;
use crate::protocol::change::{self, Change, ChangeOp, NodeFields};
use crate::protocol::file_ref;
use crate::protocol::inverse::PlannedOp;
use crate::protocol::locator;
use crate::protocol::okf::{sets_mark, takes_name, Sender, VERSIONS, WRITTEN};
use crate::protocol::scope::GRAPH_VARIABLE;
use crate::protocol::tag::normalise;
use crate::protocol::vocabulary::EntityType;
use crate::queue::{Binding, GraphQueue, State, Written};
use crate::ui::version_edits::{NAMES_STAY, NAMES_UNSEEN};
use crate::ui::{queue_file, Graph};

/// Answers a domain's kind (`personal`, `group`, `general`) from the accounts
/// view this device keeps: `(server, domain)`.
pub type DomainKinds = Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;

/// How often a removal is planned again when the node moved meanwhile.
const ATTEMPTS: usize = 4;
/// How long a removal waits for this process to finish keeping or sending
/// another edit.
const TURN_WITHIN: Duration = Duration::from_secs(30);

const REFUSED: &str = "The graph did not let keeper take the mark of your own writing off this \
     note, so its text is not replaced.";

/// The person at `source`'s device as an event would record their own direct
/// change, in a domain of `kind`. In a personal domain its person is known
/// only where its directory names this device's person and nobody else.
pub(crate) fn person(source: &Source, kind: Option<String>) -> Option<Sender> {
    let domain_kind = kind?;
    let own = domain_kind == "personal" && crate::wire_host::eligibility(source).is_ok();
    Some(Sender {
        origin_class: "human".to_owned(),
        basis: "direct".to_owned(),
        actor_id: source.actor.clone(),
        domain_person: own.then(|| source.actor.clone()),
        domain_kind,
    })
}

fn is_marked(properties: &Map<String, Value>) -> bool {
    properties
        .get(WRITTEN)
        .is_some_and(|value| value != &json!(false))
}

type Image = Map<String, Value>;

/// Whether the server said no to this person, and will say it again. Any other
/// failure, a server that stumbles among them, is asked again.
fn is_refusal(error: &GraphClientError) -> bool {
    matches!(error, GraphClientError::Replica(error)
        if matches!(error.class(), ErrorClass::Forbidden | ErrorClass::Revoked))
}

fn stays(error: &GraphClientError) -> MarkStays {
    if is_refusal(error) {
        MarkStays::Refused(REFUSED.to_owned())
    } else {
        tracing::info!(%error, "graph: a mark is not seen to yet");
        MarkStays::Waiting
    }
}

/// The image of node `id` as this device's replica holds it, as far as the
/// mark's rule reads one.
fn here(source: &Source, id: &str) -> Option<Image> {
    let rows = source
        .replica
        .query(
            "SELECT kind, lifecycle, properties FROM kg_nodes WHERE graph = ?1 AND id = ?2",
            &[json!(source.database), json!(id)],
        )
        .ok()?;
    let row = rows.into_iter().next()?;
    let properties = match row.get("properties") {
        Some(Value::String(raw)) => serde_json::from_str(raw).ok()?,
        Some(held) => held.clone(),
        None => json!({}),
    };
    json!({"kind": row.get("kind"), "lifecycle": row.get("lifecycle"), "properties": properties})
        .as_object()
        .cloned()
}

/// A node as it was, none where it is made only now, and as a change leaves it.
type Changed = (Option<Image>, Image);

/// Every node `ops` make or change, as it was (none for one they make) and as they
/// leave it, as far as the contract's rules on `keeper:written` and
/// `keeper:versions` read one; and the changes of nodes this device does not have,
/// of which nobody here can say what they were.
fn images<'o>(
    source: &Source,
    ops: &'o [ChangeOp],
) -> (BTreeMap<&'o str, Changed>, Vec<&'o ChangeOp>) {
    let mut nodes: BTreeMap<&str, Changed> = BTreeMap::new();
    let mut unknown = Vec::new();
    for op in ops {
        let id = match op {
            ChangeOp::CreateNode {
                id,
                kind,
                properties,
                ..
            } => {
                let made = json!({"kind": kind, "lifecycle": "active", "properties": properties});
                if let Some(made) = made.as_object() {
                    nodes.insert(id, (None, made.clone()));
                }
                continue;
            }
            ChangeOp::UpdateNode { id, .. }
            | ChangeOp::ArchiveNode { id, .. }
            | ChangeOp::UnarchiveNode { id, .. } => id.as_str(),
            _ => continue,
        };
        if !nodes.contains_key(id) {
            let Some(image) = here(source, id) else {
                unknown.push(op);
                continue;
            };
            nodes.insert(id, (Some(image.clone()), image));
        }
        let Some((_, after)) = nodes.get_mut(id) else {
            continue;
        };
        match op {
            ChangeOp::UpdateNode {
                set_properties,
                remove_properties,
                ..
            } => {
                if let Some(Value::Object(held)) = after.get_mut("properties") {
                    held.extend(set_properties.clone());
                    held.retain(|key, _| !remove_properties.contains(key));
                }
            }
            ChangeOp::ArchiveNode { .. } => {
                after.insert("lifecycle".to_owned(), json!("archived"));
            }
            _ => {
                after.insert("lifecycle".to_owned(), json!("active"));
            }
        }
    }
    (nodes, unknown)
}

/// The nodes `ops` leave with a mark that was not theirs, or did not count,
/// before: what a caller other than keeper's own window may not do
/// ([`sets_mark`]). A node neither made here nor on this device is the
/// server's to judge.
pub(crate) fn would_mark(source: &Source, ops: &[ChangeOp]) -> BTreeSet<String> {
    let (nodes, unknown) = images(source, ops);
    let marked = nodes
        .into_iter()
        .filter(|(_, (before, after))| sets_mark(before.as_ref(), after))
        .map(|(id, _)| id.to_owned());
    // Not here: a mark it is given is one all the same.
    let given = unknown.into_iter().filter_map(|op| match op {
        ChangeOp::UpdateNode {
            id, set_properties, ..
        } if set_properties.contains_key(WRITTEN) => Some(id.clone()),
        _ => None,
    });
    marked.chain(given).collect()
}

/// Why nobody but the person at keeper's own window may do `ops`, as far as the
/// names of versions go (D-90): they take one away or put another in its place
/// ([`takes_name`]). The server takes this device for its person, so it is told
/// apart here.
///
/// It is judged by the node as this device has it. A change of the names, or of
/// the file they are of, that is written over another revision, or over a node that
/// is not here, may end a name nobody here has heard of: that is refused as well.
pub(crate) fn would_take_a_name(source: &Source, ops: &[ChangeOp]) -> Option<&'static str> {
    let (nodes, _) = images(source, ops);
    let taken = |(before, after): &Changed| takes_name(before.as_ref(), after);
    if nodes.values().any(taken) {
        return Some(NAMES_STAY);
    }
    let unseen = ops.iter().any(|op| match op {
        ChangeOp::UpdateNode {
            id,
            expected_revision,
            set_properties,
            remove_properties,
            ..
        } => {
            let touches = [VERSIONS, locator::MEMBER].iter().any(|key| {
                set_properties.contains_key(*key) || remove_properties.iter().any(|k| k == key)
            });
            let made = nodes.get(id.as_str()).is_some_and(|(was, _)| was.is_none());
            touches && !made && revision_here(source, id).as_ref() != Some(expected_revision)
        }
        _ => false,
    });
    unseen.then_some(NAMES_UNSEEN)
}

/// The revision of node `id` as this device's replica holds it.
fn revision_here(source: &Source, id: &str) -> Option<String> {
    let rows = source
        .replica
        .query(
            "SELECT revision FROM kg_nodes WHERE graph = ?1 AND id = ?2",
            &[json!(source.database), json!(id)],
        )
        .ok()?;
    rows.first()?
        .get("revision")
        .and_then(crate::protocol::generated::revision_text)
}

/// [`would_take_a_name`], of one operation of a reversal: what the server planned
/// holds the node before it and after it.
pub(crate) fn plans_to_take_a_name(op: &PlannedOp) -> bool {
    let image = |value: &Option<Value>| value.as_ref().and_then(Value::as_object).cloned();
    match (image(&op.before_value), image(&op.after_value)) {
        (before, Some(after)) if op.entity_type == EntityType::Node => {
            takes_name(before.as_ref(), &after)
        }
        _ => false,
    }
}

/// The marked nodes `ops` make, each with the entry its file is.
fn makes_marked(ops: &[ChangeOp]) -> BTreeMap<&str, Option<String>> {
    ops.iter()
        .filter_map(|op| match op {
            ChangeOp::CreateNode {
                id,
                kind,
                properties,
                ..
            } if is_marked(properties) => {
                let image = json!({"kind": kind, "properties": properties});
                let named = image.as_object().and_then(file_ref::named);
                Some((id.as_str(), named.map(|target| target.entry_id)))
            }
            _ => None,
        })
        .collect()
}

/// `ops` without the mark on the nodes `strike` it makes.
fn struck(ops: &[ChangeOp], strike: &BTreeSet<String>) -> Vec<ChangeOp> {
    let mut ops = ops.to_vec();
    for op in &mut ops {
        if let ChangeOp::CreateNode { id, properties, .. } = op {
            if strike.contains(id) {
                properties.remove(WRITTEN);
            }
        }
    }
    ops
}

/// An edit of this device's person still on its way.
struct Waiting {
    request_id: String,
    state: State,
    change: Change,
}

fn on_their_way(lifecycle: &Lifecycle) -> Result<Vec<Waiting>, String> {
    let intents = lifecycle
        .with_queue(|q| q.intents())
        .map_err(|error| error.to_string())?;
    Ok(intents
        .into_iter()
        .filter(|intent| crate::ui::waiting(intent.state))
        .filter_map(|intent| {
            Some(Waiting {
                change: change::parse(intent.payload.as_ref()?, normalise).ok()?,
                request_id: intent.request_id,
                state: intent.state,
            })
        })
        .collect())
}

/// Put `waiting` back into the queue without the mark on the nodes `strike`,
/// in one step with the withdrawal of what it was.
fn strike(
    lifecycle: &Lifecycle,
    client: &GraphClient,
    waiting: &Waiting,
    nodes: &BTreeSet<String>,
) -> Result<(), String> {
    let change = Change::new(struck(waiting.change.ops(), nodes), None, None, normalise)
        .map_err(|refusal| refusal.to_string())?;
    let prepared = client
        .mint(&change)
        .map_err(|refusal| refusal.to_string())?;
    lifecycle
        .with_queue(|q| {
            q.enqueue_replacing(&prepared, &[waiting.request_id.as_str()], now_ms())?;
            nodes.iter().try_for_each(|node| q.forget_written(node))
        })
        .map_err(|error| error.to_string())
}

/// Whether the drive holds `written` in its file now, by the server: `None`
/// while that cannot be said (the server not asked, or this device's rows
/// behind it).
fn still_holds(source: &Source, client: &GraphClient, written: &Written) -> Option<bool> {
    let Some(document) = client.document(&written.entry_id).ok()? else {
        return Some(false);
    };
    let rows = source
        .replica
        .query(
            "SELECT content_id, revision, lifecycle FROM files_entries \
             WHERE domain = ?1 AND id = ?2",
            &[json!(source.database), json!(written.entry_id)],
        )
        .ok()?;
    let row = rows.first()?;
    let of = |key: &str| row.get(key);
    let revision = of("revision").and_then(crate::protocol::generated::revision_text)?;
    if revision != document.revision {
        source.replica.sync_now();
        return None;
    }
    Some(
        of("lifecycle") == Some(&json!("live"))
            && of("content_id") == Some(&json!(written.content_id)),
    )
}

/// Look at every queued edit that would make a marked node, before any is
/// sent: one whose file holds something else than the editor wrote, or of
/// which nobody knows what it wrote, loses its mark. The requests to hold
/// back: nobody can say yet.
pub(crate) fn before(
    lifecycle: &Lifecycle,
    client: &GraphClient,
    source: &Source,
) -> BTreeSet<String> {
    let mut hold = BTreeSet::new();
    let Ok(waiting) = on_their_way(lifecycle) else {
        return hold;
    };
    for edit in waiting.iter().filter(|edit| edit.state == State::Queued) {
        let made = makes_marked(edit.change.ops());
        if made.is_empty() {
            continue;
        }
        let Ok(kept) = lifecycle.with_queue(|q| q.written()) else {
            hold.insert(edit.request_id.clone());
            continue;
        };
        let mut wrong = BTreeSet::new();
        for (node, entry) in made {
            let written = kept.iter().find(|written| {
                written.node_id == node && Some(&written.entry_id) == entry.as_ref()
            });
            match written.map(|written| still_holds(source, client, written)) {
                Some(Some(true)) => {}
                Some(None) => {
                    hold.insert(edit.request_id.clone());
                }
                Some(Some(false)) | None => {
                    wrong.insert(node.to_owned());
                }
            }
        }
        if !wrong.is_empty() {
            if let Err(error) = strike(lifecycle, client, edit, &wrong) {
                tracing::warn!(request_id = %edit.request_id, %error,
                    "graph: a mark over other bytes was not struck; its edit waits");
                hold.insert(edit.request_id.clone());
            }
        }
    }
    hold
}

/// Look at every marked node that has arrived: its file still holds what the
/// editor wrote, or the mark goes. What cannot be said yet is asked again by
/// the next pass, in this run of keeper or another.
pub(crate) fn after(lifecycle: &Lifecycle, client: &GraphClient, source: &Source) {
    let kept = lifecycle.with_queue(|q| q.written()).unwrap_or_default();
    if kept.is_empty() {
        return;
    }
    let Ok(waiting) = on_their_way(lifecycle) else {
        return;
    };
    let coming: BTreeSet<&str> = waiting
        .iter()
        .flat_map(|edit| edit.change.ops())
        .filter_map(|op| match op {
            ChangeOp::CreateNode { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    for written in kept
        .iter()
        .filter(|written| !coming.contains(written.node_id.as_str()))
    {
        let marked = match client.get_node(&written.node_id, true) {
            Ok(node) => node.is_some_and(|node| marked_image(&node.image)),
            Err(_) => continue,
        };
        // A node that was refused, or whose mark is gone, needs no more looks.
        let done = !marked
            || match still_holds(source, client, written) {
                Some(true) => true,
                Some(false) => unmark(client, &written.node_id).is_ok(),
                None => false,
            };
        if done {
            let _ = lifecycle.with_queue(|q| q.forget_written(&written.node_id));
        }
    }
}

fn marked_image(image: &Image) -> bool {
    matches!(image.get("properties"), Some(Value::Object(held)) if is_marked(held))
}

/// Take the mark off node `id` on the server, whatever its lifecycle.
fn unmark(client: &GraphClient, id: &str) -> Result<(), MarkStays> {
    for _ in 0..ATTEMPTS {
        let node = client.get_node(id, true).map_err(|error| stays(&error))?;
        let Some(image) = node.map(|node| node.image).filter(marked_image) else {
            return Ok(());
        };
        let revision = image
            .get("revision")
            .and_then(crate::protocol::generated::revision_text)
            .ok_or(MarkStays::Waiting)?;
        let change = client
            .change(
                vec![ChangeOp::UpdateNode {
                    id: id.to_owned(),
                    expected_revision: revision,
                    set: NodeFields::default(),
                    set_properties: Map::new(),
                    remove_properties: vec![WRITTEN.to_owned()],
                }],
                None,
            )
            .map_err(|refusal| MarkStays::Refused(refusal.to_string()))?;
        let applied = client.apply(&change).map_err(|error| stays(&error))?;
        match applied.outcome {
            Ok(GraphOutcome::Accepted { .. }) => return Ok(()),
            // It moved meanwhile: read it again.
            Ok(GraphOutcome::Conflict { .. }) => {}
            Ok(GraphOutcome::Rejected { .. } | GraphOutcome::Proposed { .. }) => {
                return Err(MarkStays::Refused(REFUSED.to_owned()))
            }
            Ok(_) | Err(_) => return Err(MarkStays::Waiting),
        }
    }
    Err(MarkStays::Waiting)
}

/// One domain's marks, for whoever puts bytes into its files.
pub struct NodeMarks {
    state: PathBuf,
    server: String,
    source: Source,
}

impl NodeMarks {
    /// `source`'s domain on `server`; `state` is where the graph module keeps
    /// its queues ([`GraphConfig::state`](crate::module::GraphConfig::state)).
    #[must_use]
    pub fn new(state: PathBuf, server: &str, source: Source) -> Self {
        Self {
            state,
            server: server.to_owned(),
            source,
        }
    }

    /// The domain's queue, where an edit was ever kept.
    fn queue(&self) -> Result<Option<Lifecycle>, MarkStays> {
        let path = queue_file(&self.state, &self.source.database);
        if !path.exists() {
            return Ok(None);
        }
        let server = keeper_ports::server::ServerUrl::parse(&self.server)
            .ok()
            .flatten()
            .ok_or(MarkStays::Waiting)?;
        GraphQueue::open(&path, Binding::of(&server, &self.source))
            .ok()
            .and_then(|queue| Lifecycle::open(queue).ok())
            .map(Some)
            .ok_or(MarkStays::Waiting)
    }

    /// Strike the mark for `entry` from every edit of this device not sent
    /// yet; whether one is being sent, which nobody can take back.
    fn strike_waiting(&self, queue: &Lifecycle, entry: &str) -> Result<bool, MarkStays> {
        let client = GraphClient::new(self.source.clone());
        let mut sending = false;
        for edit in on_their_way(queue).map_err(|_| MarkStays::Waiting)? {
            let nodes: BTreeSet<String> = makes_marked(edit.change.ops())
                .into_iter()
                .filter(|(_, named)| named.as_deref().is_none_or(|named| named == entry))
                .map(|(node, _)| node.to_owned())
                .collect();
            if nodes.is_empty() {
                continue;
            }
            if edit.state != State::Queued || strike(queue, &client, &edit, &nodes).is_err() {
                sending = true;
            }
        }
        Ok(sending)
    }

    /// The marked nodes this device knows to name `entry`, archived and merged
    /// ones too: the server names one of an entry's nodes at most.
    fn naming(&self, entry: &str) -> BTreeSet<String> {
        let names = file_ref::text(&self.source.database, entry);
        self.source
            .replica
            .query(
                "SELECT id FROM kg_nodes WHERE graph = ?1 AND kind = 'Resource' \
                 AND instr(properties, ?3) > 0 AND json_valid(properties) \
                 AND json_extract(properties, '$.\"$locator\".locator') = ?2",
                &[json!(self.source.database), json!(names), json!(WRITTEN)],
            )
            .unwrap_or_default()
            .iter()
            .filter_map(|row| row.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect()
    }
}

/// Wait for `lock` on a thread that may block: a removal is never made while
/// this process keeps or sends another edit.
fn turn(
    lock: &'static tokio::sync::Mutex<()>,
) -> Result<tokio::sync::MutexGuard<'static, ()>, MarkStays> {
    let started = Instant::now();
    loop {
        if let Ok(held) = lock.try_lock() {
            return Ok(held);
        }
        if started.elapsed() > TURN_WITHIN {
            return Err(MarkStays::Waiting);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl WrittenMarks for NodeMarks {
    fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
        // Only a graph the server granted whole can say that it declares no
        // such name; then none of its nodes carries the mark, sent or not. Its
        // rows come in the same round as a put's receipt, so what changed
        // before the bytes landed is here at the second look.
        let graph = Graph::new(self.source.replica.as_ref(), &self.source.database);
        let whole = self
            .source
            .replica
            .granted("kg_nodes", GRAPH_VARIABLE)
            .is_ok_and(|granted| granted.contains(&self.source.database));
        if whole && !graph.declares(WRITTEN) {
            return Ok(());
        }
        let linked = self.source.replica.state().link == LinkState::Connected;
        if let Some(queue) = &self.queue()? {
            let mut sending = {
                let _keeping = turn(&crate::module::KEEPING)?;
                self.strike_waiting(queue, entry_id)?
            };
            if sending && linked && queue.gate().is_ok() {
                // Whatever is on its way arrives first, then loses its mark.
                let _sending = turn(&crate::module::SENDING)?;
                crate::module::pass(queue, &self.source);
                sending = self.strike_waiting(queue, entry_id)?;
            }
            if sending {
                return Err(MarkStays::Waiting);
            }
        }
        if !linked {
            return Err(MarkStays::Waiting);
        }
        let client = GraphClient::new(self.source.clone());
        let mut nodes = self.naming(entry_id);
        match client.resource_of(entry_id) {
            Ok(rows) => nodes.extend(
                rows.iter()
                    .filter_map(|row| row.get("node_id").and_then(Value::as_str))
                    .map(str::to_owned),
            ),
            // Somebody this domain's graph is not shown to: nobody takes
            // their save for the words of the domain's own person.
            Err(error) if is_refusal(&error) && !whole && nodes.is_empty() => return Ok(()),
            Err(error) => return Err(stays(&error)),
        }
        nodes.iter().try_for_each(|node| unmark(&client, node))
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

#[cfg(test)]
#[path = "written_tests.rs"]
pub(crate) mod tests;
