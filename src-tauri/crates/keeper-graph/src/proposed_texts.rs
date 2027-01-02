//! The texts `okf.describe` proposed, read and decided by OKF directory: one
//! act of a person covers every open text of one folder (graph-modules E02 S3,
//! AD-5, D-85).
//!
//! **What waits** is the server's to say: `graph.proposals` lists the open
//! revisions this person reviews, `graph.proposal` the change of each, which
//! never moves and so is read once.
//!
//! **What is one of them**: a change that writes the texts of one node, their
//! provenance and nothing else ([`Describe::of`]). Whatever writes more than a
//! reviewer reads here is a proposal of another kind, and stays where it is.
//!
//! **Which folder** a text belongs to: the nearest above it, or itself, that
//! [`level::gathers_many`](crate::level) texts, an OKF directory or, for what lies in
//! a module directly, the module.
//!
//! **The order** is from the bottom up: a folder's text was made from its
//! members' sentences, so they land before it.
//!
//! **Approving is a person's**: [`decide`] sends one `graph.decide` for each
//! text, through the function its caller gives it, so each has an event of its
//! own and is undone by itself. No operation of the catalogue calls it.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use keeper_graph_api::{
    ProposedFolderVm, ProposedFoldersVm, ProposedLevel, ProposedMemberVm, ProposedTextVm,
    ProposedTextsVm, ProposedWordsVm, TextDecidedVm, TextFate, TextPickVm,
};
use keeper_ports::{Replica, Source};
use keeper_runtime_api::{DomainRef, ErrorCode, OpError, Reply, WireHost};
use serde_json::{json, Map, Value};

use crate::client::{GraphClient, GraphClientError};
use crate::level::gathers_many;
use crate::protocol::change::{self, ChangeOp};
use crate::protocol::generated::{
    read_node, revision_text, summary_ref, GENERATED_TITLE, GENERATOR, GENERATOR_NAME, SUMMARY,
};
use crate::protocol::okf::{admits_source_kind, SOURCE_KIND};
use crate::protocol::tag::normalise;
use crate::protocol::value::{typed_ref, RefType};
use crate::protocol::walk::GeneratedField;
use crate::protocol::wire::ProposalRow;
use crate::river::{self, Item, Reader};
use crate::ui::{generated_key, Graph, ReadError};
use crate::wire_host::GraphWireHost;
use crate::wire_list::{compute_digest, DECISION_PENDING, DECISION_UNREACHED};

/// The rows of one page: the most the server gives.
const PAGE: u32 = 100;
/// One content and one node: a describe proposal has no more operations.
const MOST_OPS: u32 = 2;
/// The name of the run that wrote a text, beside the profile's others.
const PLAN: &str = "okf:plan";
/// How far up a text's folder is looked for.
const MOST_LEVELS: usize = 64;

/// What waits could not be read.
pub const UNREACHED: &str = "keeper could not reach the agents server.";
/// Two open texts of one node: only the newer can land.
pub const HELD_OLDER: &str = "A newer text for it waits too.";
/// Its node or its overview was written since.
pub const HELD_MOVED: &str = "It was changed after this text was written.";
/// The server knows a newer state of it than this device.
pub const HELD_BEHIND: &str = "This device does not have its newest state yet.";
/// It would write into another content than the overview that stands there.
pub const HELD_ELSEWHERE: &str = "It would write over something else than its overview.";
/// It was decided, or it ran out, since the person read it.
pub const GONE: &str = "It does not wait any more.";
/// Another text stands in its place since the person read it.
pub const ANOTHER: &str = "Its text is another one now. Read it first.";
/// The server's `proposal_stale`: the proposal ended, or ends with this.
pub const STALE: &str =
    "It was changed or decided meanwhile, so the server does not take it any more.";
/// The proposal ran out before anybody decided it.
pub const RAN_OUT: &str = "It ran out before it was decided.";
/// The server's `invalid_change` at an approval: the contract admits no text
/// from that source. The proposal stays open.
pub const INADMISSIBLE: &str = "The server takes no text made from this any more.";
/// The server's `forbidden`.
pub const NOT_YOURS: &str = "The server does not let you decide this.";
/// A reversal that no longer fits.
pub const NOT_UNDONE: &str = "It was changed since, so it cannot be undone.";

type Row = Map<String, Value>;

/// One proposal of `okf.describe`, as its reviewer reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Describe {
    proposal_id: String,
    revision: String,
    digest: String,
    made_at_ms: u64,
    /// The run of the job that wrote it.
    run: String,
    node: String,
    node_revision: String,
    title: Option<String>,
    /// `Some(None)` takes the sentence away.
    sentence: Option<Option<String>>,
    /// The content the sentence is then marked by.
    source: Option<String>,
    overview: Option<Overview>,
    conversation: bool,
}

/// What a proposal writes into the content of a node's overview.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Overview {
    /// The content it changes and the revision it was read at; none, and it
    /// makes a new one.
    replaces: Option<(String, String)>,
    /// None: the node is left without an overview.
    text: Option<String>,
}

impl Overview {
    /// `op` as the write of node `node`'s overview, which the node then names as
    /// `named`: a content and its revision.
    fn of(node: &str, op: &ChangeOp, named: &(String, String)) -> Option<Self> {
        let (id, owner, before, body) = match op {
            ChangeOp::CreateContent {
                id,
                owner_node_id,
                body,
            } => (id, owner_node_id, None, body),
            ChangeOp::UpdateContent {
                id,
                owner_node_id,
                expected_revision,
                body,
            } => (id, owner_node_id, Some(expected_revision), body),
            _ => return None,
        };
        let next = match before {
            Some(before) => before.parse::<u128>().ok()?.checked_add(1)?,
            None => 1,
        };
        if owner != node || (id, &next.to_string()) != (&named.0, &named.1) {
            return None;
        }
        // A body that names a file instead has words nobody sees here.
        let text = body.get("inline_text")?.as_str()?;
        Some(Self {
            replaces: before.map(|before| (id.clone(), before.clone())),
            text: worded(text),
        })
    }
}

/// `text`, unless it is blank.
fn worded(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.to_owned())
}

impl Describe {
    /// `row` as a describe proposal: one `update_node` that sets a node's title,
    /// sentence and the names of a generated text, and before it at most one
    /// write of a content that is then the node's overview. `None` for a change
    /// that does anything else, that shows a reader no words, or that would let a
    /// model's words read as a person's.
    fn of(domain: &str, row: &ProposalRow) -> Option<Self> {
        let change = change::parse(&row.change, normalise).ok()?;
        if change.approval_id().is_some() || change.event_time_ms().is_some() {
            return None;
        }
        let (content, update) = match change.ops() {
            [update] => (None, update),
            [content, update] => (Some(content), update),
            _ => return None,
        };
        let ChangeOp::UpdateNode {
            id,
            expected_revision,
            set,
            set_properties,
            remove_properties,
        } = update
        else {
            return None;
        };
        let conversation = match set_properties.get(SOURCE_KIND) {
            Some(kind) if admits_source_kind(kind) => true,
            Some(_) => return None,
            None => false,
        };
        // The content the overview is in, and the revision this change gives it.
        let named = match set_properties.get(SUMMARY).map(typed_ref) {
            Some(Ok(Some(named))) if named.entity_type == RefType::Content => {
                Some((named.id, named.revision?))
            }
            Some(_) => return None,
            None => None,
        };
        let overview = match content {
            Some(content) => Some(Overview::of(id, content, named.as_ref()?)?),
            None if named.is_some() => return None,
            None => None,
        };
        // A sentence without its source reads as a person's, and a source goes
        // only with the sentence it was the source of.
        let source = set.description_source.as_ref();
        let marked = match &set.description {
            None => source.is_none(),
            Some(None) => source.and_then(Option::as_ref).is_none(),
            Some(Some(_)) => match (source.and_then(Option::as_ref), &named) {
                (Some(source), Some((content, _))) => source == content,
                (source, None) => source.is_some(),
                (None, Some(_)) => false,
            },
        };
        let titled =
            set.title.as_deref() == set_properties.get(GENERATED_TITLE).and_then(Value::as_str);
        // The mark of a conversation goes only with both texts it speaks for.
        let unmarked = remove_properties.is_empty()
            || (remove_properties[..] == [SOURCE_KIND]
                && set.description.is_some()
                && overview.is_some());
        let nothing = set.title.is_none() && set.description.is_none() && overview.is_none();
        if set_properties.get(GENERATOR_NAME) != Some(&json!(GENERATOR))
            || !set_properties.keys().all(|name| generated_key(name))
            || !(marked && titled && unmarked)
            || nothing
        {
            return None;
        }
        // `<job>/<ordinal>`: which run wrote it.
        let plan = set_properties.get(PLAN).and_then(Value::as_str);
        let run = plan.and_then(|plan| Some(plan.rsplit_once('/')?.0));
        Some(Self {
            proposal_id: row.proposal_id.clone(),
            revision: row.revision.clone(),
            digest: compute_digest(domain, row)?,
            made_at_ms: row.created_at_ms,
            run: run.unwrap_or(&row.proposal_id).to_owned(),
            node: id.clone(),
            node_revision: expected_revision.clone(),
            title: set.title.clone(),
            sentence: set
                .description
                .as_ref()
                .map(|text| text.as_deref().and_then(worded)),
            source: source.cloned().flatten(),
            overview,
            conversation,
        })
    }
}

/// The revisions of one domain read before, by `<proposal_id>/<revision>`;
/// `None` for a proposal of another kind.
type Known = HashMap<String, Option<Arc<Describe>>>;

/// Cached folder aggregation for one `(server, domain, actor)` while neither
/// the open describe proposals nor the domain's knowledge-graph / file tables
/// moved.
struct FoldersCache {
    replica: Weak<dyn Replica>,
    /// `Some((kg_gen, files_gen))` when tracked via `graph_table_generations()`,
    /// else `None` with `rows` holding `replica.state().rows`. Both `kg_*` and
    /// `files_*` are tracked because [`level::gathers_many`] checks drive roots
    /// in `files_entries`.
    gens: Option<(u64, u64)>,
    rows: u64,
    /// `(proposal_id, revision)` of every waiting describe proposal in order.
    waiting_key: Vec<(String, String)>,
    folders: Vec<ProposedFolderVm>,
    elsewhere: u32,
}

/// What waits, over the servers of the domains this device holds. It keeps the
/// changes it read: a revision never moves, and only what the server lists now is
/// ever answered.
#[derive(Default)]
pub struct ProposedTexts {
    known: Mutex<HashMap<(String, String, String), Known>>,
    cached_folders: Mutex<HashMap<(String, String, String), FoldersCache>>,
}

impl ProposedTexts {
    /// This process's.
    #[must_use]
    pub fn shared() -> &'static Self {
        static SHARED: LazyLock<ProposedTexts> = LazyLock::new(ProposedTexts::default);
        &SHARED
    }

    /// The folders of every domain `host` holds that have texts waiting for
    /// this person, by domain and title. Queries multiple domains concurrently
    /// so wall time scales with the slowest domain rather than the sum.
    #[must_use]
    pub fn folders(&self, host: &GraphWireHost) -> ProposedFoldersVm {
        let targets: Vec<(DomainRef, &Source)> = host
            .held()
            .into_iter()
            .filter_map(|domain| {
                let source = host.source(&domain)?;
                Some((domain, source))
            })
            .collect();
        let results: Vec<_> = if targets.len() <= 1 {
            targets
                .into_iter()
                .map(|(domain, source)| {
                    let res = self.folders_in(&domain, source);
                    (domain.domain, Some(res))
                })
                .collect()
        } else {
            std::thread::scope(|scope| {
                let handles: Vec<_> = targets
                    .into_iter()
                    .map(|(domain, source)| {
                        let name = domain.domain.clone();
                        let handle = scope.spawn(move || self.folders_in(&domain, source));
                        (name, handle)
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|(name, handle)| match handle.join() {
                        Ok(outcome) => (name, Some(outcome)),
                        Err(_) => {
                            tracing::warn!(domain = %name, "proposed texts worker panicked");
                            (name, None)
                        }
                    })
                    .collect()
            })
        };
        let mut all = ProposedFoldersVm::default();
        for (domain, outcome) in results {
            match outcome {
                Some(Ok((folders, elsewhere))) => {
                    all.folders.extend(folders);
                    all.elsewhere = all.elsewhere.saturating_add(elsewhere);
                }
                Some(Err(error)) => {
                    tracing::debug!(domain, %error, "proposed texts not read");
                    all.unread.push(domain);
                }
                None => {
                    all.unread.push(domain);
                }
            }
        }
        all
    }

    /// Every open text of the folder `folder` of `domain`.
    ///
    /// # Errors
    ///
    /// Why they could not be read, as a sentence.
    pub fn texts(
        &self,
        host: &GraphWireHost,
        domain: &DomainRef,
        folder: &str,
    ) -> Result<ProposedTextsVm, String> {
        let source = host
            .source(domain)
            .ok_or_else(|| "this device does not hold this drive".to_owned())?;
        self.texts_in(domain, source, folder)
    }

    fn folders_in(
        &self,
        domain: &DomainRef,
        source: &Source,
    ) -> Result<(Vec<ProposedFolderVm>, u32), GraphClientError> {
        let waiting = self.waiting(domain, source)?;
        if waiting.is_empty() {
            let cache_key = (
                domain.server.clone(),
                domain.domain.clone(),
                source.actor.clone(),
            );
            self.cached_folders
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&cache_key);
            return Ok((Vec::new(), 0));
        }
        let cache_key = (
            domain.server.clone(),
            domain.domain.clone(),
            source.actor.clone(),
        );
        let waiting_key: Vec<(String, String)> = waiting
            .iter()
            .map(|text| (text.proposal_id.clone(), text.revision.clone()))
            .collect();
        let rows_before = source.replica.state().rows;
        let gens_before = source.replica.graph_table_generations();
        let replica_weak = Arc::downgrade(&source.replica);
        {
            let mut cache = self
                .cached_folders
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.retain(|_, entry| entry.replica.strong_count() > 0);
            if let Some(entry) = cache.get(&cache_key) {
                let same_replica = entry.replica.ptr_eq(&replica_weak);
                let same_graph = match (entry.gens, gens_before) {
                    (Some(a), Some(b)) => a == b,
                    (None, None) => entry.rows == rows_before,
                    _ => false,
                };
                if same_replica && same_graph && entry.waiting_key == waiting_key {
                    return Ok((entry.folders.clone(), entry.elsewhere));
                }
            }
        }
        let graph = Graph::new(source.replica.as_ref(), &source.database);
        let reader = Reader {
            graph: &graph,
            domain: &source.database,
        };
        // A domain whose rows are not here has no map to stand on; never cache
        // transient read errors as an empty folder list.
        let (ways, ways_ok) = match Ways::of(&reader, &waiting) {
            Ok(ways) => (ways, true),
            Err(error) => {
                tracing::debug!(domain = %domain.domain, %error, "proposed texts ways unread");
                (Ways::default(), false)
            }
        };
        let mut folders: HashMap<String, ProposedFolderVm> = HashMap::new();
        let mut elsewhere = 0;
        for text in &waiting {
            let Some((folder, _)) = ways.to(&text.node) else {
                elsewhere += 1;
                continue;
            };
            let entry = folders
                .entry(folder.id().to_owned())
                .or_insert_with(|| ProposedFolderVm {
                    server: domain.server.clone(),
                    domain: domain.domain.clone(),
                    id: folder.id().to_owned(),
                    link: folder.node.link.clone(),
                    title: folder.node.title.clone(),
                    count: 0,
                    newest: String::new(),
                    newest_at_ms: 0,
                });
            entry.count += 1;
            if (text.made_at_ms, &text.run) > (entry.newest_at_ms, &entry.newest) {
                entry.newest_at_ms = text.made_at_ms;
                entry.newest.clone_from(&text.run);
            }
        }
        let mut folders: Vec<ProposedFolderVm> = folders.into_values().collect();
        folders.sort_by(|a, b| (&a.title, &a.id).cmp(&(&b.title, &b.id)));
        let rows_after = source.replica.state().rows;
        let gens_after = source.replica.graph_table_generations();
        let stable = match (gens_before, gens_after) {
            (Some(a), Some(b)) => a == b,
            (None, None) => rows_before == rows_after,
            _ => false,
        };
        if ways_ok && stable {
            self.cached_folders
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(
                    cache_key,
                    FoldersCache {
                        replica: replica_weak,
                        gens: gens_after,
                        rows: rows_after,
                        waiting_key,
                        folders: folders.clone(),
                        elsewhere,
                    },
                );
        }
        Ok((folders, elsewhere))
    }

    fn texts_in(
        &self,
        domain: &DomainRef,
        source: &Source,
        folder: &str,
    ) -> Result<ProposedTextsVm, String> {
        let waiting = self.waiting(domain, source).map_err(|error| {
            if error.is_unreached() {
                UNREACHED.to_owned()
            } else {
                error.to_string()
            }
        })?;
        let graph = Graph::new(source.replica.as_ref(), &source.database);
        let reader = Reader {
            graph: &graph,
            domain: &source.database,
        };
        let ways = Ways::of(&reader, &waiting).map_err(|error| error.to_string())?;
        // Its members that are read under another folder: they do not land with it.
        let sentences: HashMap<String, Vec<ProposedMemberVm>> = waiting
            .iter()
            .filter(|text| text.sentence.is_some())
            .filter_map(|text| {
                let title = ways.items.get(&text.node)?.node.title.clone();
                let proposal_id = text.proposal_id.clone();
                Some((text.node.clone(), ProposedMemberVm { proposal_id, title }))
            })
            .fold(HashMap::new(), |mut all, (node, member)| {
                let of: &mut Vec<ProposedMemberVm> = all.entry(node).or_default();
                of.push(member);
                all
            });
        let title = reader
            .node(folder)
            .map_err(|error| error.to_string())?
            .map(|item| item.node.title)
            .ok_or_else(|| "this folder is not on the map of this device".to_owned())?;
        let mut here: Vec<(Arc<Describe>, Way)> = waiting
            .into_iter()
            .filter_map(|text| {
                let (home, way) = ways.to(&text.node)?;
                (home.id() == folder).then_some((text, way))
            })
            .collect();
        here.sort_by(|(_, a), (_, b)| bottom_up(a, b));
        let texts = shown(&reader, here, &sentences).map_err(|error| error.to_string())?;
        Ok(ProposedTextsVm {
            server: domain.server.clone(),
            domain: domain.domain.clone(),
            id: folder.to_owned(),
            title,
            texts,
        })
    }

    /// The open describe proposals this person reviews in `source`'s domain,
    /// oldest first.
    fn waiting(
        &self,
        domain: &DomainRef,
        source: &Source,
    ) -> Result<Vec<Arc<Describe>>, GraphClientError> {
        let client = GraphClient::new(source.clone());
        let key = (
            domain.server.clone(),
            domain.domain.clone(),
            source.actor.clone(),
        );
        let mut listed = HashSet::new();
        let mut waiting = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let page = client.proposals(after.as_deref(), PAGE)?;
            for summary in page.proposals {
                if summary.op_count > MOST_OPS {
                    continue;
                }
                let read = self.kept(|all| all.get(&key)?.get(&summary.id).cloned());
                let text = match read {
                    Some(text) => text,
                    // What this person, or a program of theirs, proposed is no job's.
                    None if summary.proposer_actor == source.actor => None,
                    None => {
                        let text = client
                            .proposal(&summary.proposal_id)?
                            .iter()
                            .find(|row| row.revision == summary.revision)
                            .and_then(|row| Describe::of(&source.database, row))
                            .map(Arc::new);
                        // At once: a reading that is cut off goes on from here.
                        self.kept(|all| {
                            let known = all.entry(key.clone()).or_default();
                            known.insert(summary.id.clone(), text.clone());
                        });
                        text
                    }
                };
                waiting.extend(text);
                listed.insert(summary.id);
            }
            // Each page's ids are above the last one's, so the pages end.
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        self.kept(|all| {
            if let Some(known) = all.get_mut(&key) {
                known.retain(|id, _| listed.contains(id));
            }
        });
        Ok(waiting)
    }

    fn kept<T>(&self, with: impl FnOnce(&mut HashMap<(String, String, String), Known>) -> T) -> T {
        with(&mut self.known.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The way from the folder that gathers a text down to its node: each step with
/// its title and id, the folder left out. Empty for the folder's own text.
type Way = Vec<(String, String)>;

/// How two texts of one folder follow each other: what a folder holds, in the
/// order of the titles, before the folder itself.
fn bottom_up(a: &Way, b: &Way) -> Ordering {
    let named = |(title, id): &(String, String)| (title.to_lowercase(), id.clone());
    for (one, other) in a.iter().zip(b) {
        let order = named(one).cmp(&named(other));
        if order != Ordering::Equal {
            return order;
        }
    }
    b.len().cmp(&a.len())
}

/// Where each node with a text stands on this device's map.
#[derive(Default)]
struct Ways {
    items: HashMap<String, Item>,
    /// The first collection that holds each.
    holders: HashMap<String, String>,
    /// The collections a way up ends at.
    gathers: HashSet<String>,
}

impl Ways {
    fn of(reader: &Reader<'_>, texts: &[Arc<Describe>]) -> Result<Self, ReadError> {
        let mut ways = Self::default();
        if texts.is_empty() {
            return Ok(ways);
        }
        let mut unique_ids: Vec<String> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for text in texts {
            if seen.insert(text.node.as_str()) {
                unique_ids.push(text.node.clone());
            }
        }
        let mut hydrated = reader.hydrate_ids(&unique_ids)?;
        let mut next = Vec::with_capacity(hydrated.len());
        for id in unique_ids {
            if let Some(item) = hydrated.remove(&id) {
                next.push(id.clone());
                ways.items.insert(id, item);
            }
        }
        for _ in 0..MOST_LEVELS {
            let folder_ids: Vec<String> = next
                .iter()
                .filter(|id| ways.items.get(*id).is_some_and(Item::collection))
                .cloned()
                .collect();
            let gathered = gathers_many(reader, &folder_ids)?;
            let mut up = Vec::new();
            for id in next {
                if gathered.contains(&id) {
                    ways.gathers.insert(id);
                } else {
                    up.push(id);
                }
            }
            if up.is_empty() {
                break;
            }
            next = Vec::new();
            for (id, holder) in reader.holders(&up)? {
                ways.holders.insert(id, holder.id().to_owned());
                if !ways.items.contains_key(holder.id()) {
                    next.push(holder.id().to_owned());
                    ways.items.insert(holder.id().to_owned(), holder);
                }
            }
        }
        Ok(ways)
    }

    /// The folder whose texts `node`'s are decided with, and the way down from
    /// it. What nothing gathers stands under the topmost that holds it, or alone.
    fn to(&self, node: &str) -> Option<(&Item, Way)> {
        let mut at = self.items.get(node)?;
        let mut way = vec![];
        let mut seen = HashSet::from([at.id()]);
        while !self.gathers.contains(at.id()) {
            let holder = self.holders.get(at.id()).and_then(|id| self.items.get(id));
            let Some(holder) = holder.filter(|holder| seen.insert(holder.id())) else {
                break;
            };
            way.push((at.node.title.clone(), at.id().to_owned()));
            at = holder;
        }
        way.reverse();
        Some((at, way))
    }
}

/// `texts`, which are in the order of [`bottom_up`], as their reviewer reads
/// them: the words as they stand on this device beside the new ones. `sentences`
/// are those waiting anywhere in the domain, by node.
fn shown(
    reader: &Reader<'_>,
    texts: Vec<(Arc<Describe>, Way)>,
    sentences: &HashMap<String, Vec<ProposedMemberVm>>,
) -> Result<Vec<ProposedTextVm>, ReadError> {
    let ids: Vec<String> = texts.iter().map(|(text, _)| text.node.clone()).collect();
    let nodes = rows(
        reader,
        "SELECT n.id AS id, n.title AS title, n.description AS description, \
           n.description_source_id AS description_source_id, n.properties AS properties, \
           n.revision AS revision FROM kg_nodes n \
         WHERE n.graph = ?1 AND n.id IN (SELECT value FROM json_each(?2))",
        &ids,
        "properties",
    )?;
    let mut contents: Vec<String> = nodes
        .values()
        .filter_map(|node| Some(summary_ref(node)?.0))
        .collect();
    contents.extend(
        texts
            .iter()
            .filter_map(|(text, _)| Some(text.overview.as_ref()?.replaces.as_ref()?.0.clone())),
    );
    let contents = rows(
        reader,
        "SELECT c.id AS id, c.owner_node_id AS owner_node_id, c.revision AS revision, \
           c.body AS body FROM kg_contents c \
         WHERE c.graph = ?1 AND c.id IN (SELECT value FROM json_each(?2))",
        &contents,
        "body",
    )?;
    let of: HashMap<&str, Vec<&Describe>> =
        texts.iter().fold(HashMap::new(), |mut of, (text, _)| {
            let same: &mut Vec<&Describe> = of.entry(text.node.as_str()).or_default();
            same.push(text);
            of
        });
    // What each folder holds itself, whichever folder it is read under.
    let mut within: HashMap<String, Vec<String>> = HashMap::new();
    let mut everywhere: Vec<String> = sentences.keys().cloned().collect();
    everywhere.extend(
        ids.iter()
            .filter(|id| !sentences.contains_key(*id))
            .cloned(),
    );
    everywhere.sort();
    for (member, holder) in reader.parents(&everywhere)? {
        within
            .entry(holder.id().to_owned())
            .or_default()
            .push(member);
    }
    let items = reader.hydrate_ids(&ids)?;
    let ordered = members_first(&ids, &within);
    Ok(ordered
        .into_iter()
        .filter_map(|at| {
            let (text, way) = &texts[at];
            let item = items.get(&text.node)?;
            let node = nodes.get(&text.node)?;
            let newer = |other: &&Describe| {
                (other.made_at_ms, &other.proposal_id) > (text.made_at_ms, &text.proposal_id)
            };
            let older = of
                .get(text.node.as_str())
                .is_some_and(|same| same.iter().any(newer));
            let members = within.get(&text.node).into_iter().flatten();
            Some(ProposedTextVm {
                proposal_id: text.proposal_id.clone(),
                revision: text.revision.clone(),
                digest: text.digest.clone(),
                link: item.node.link.clone(),
                title: item.node.title.clone(),
                folder: item.collection(),
                path: way
                    .iter()
                    .take(way.len().saturating_sub(1))
                    .map(|(title, _)| title.clone())
                    .collect(),
                words: words(text, node, &contents),
                conversation: text.conversation,
                made_at_ms: text.made_at_ms,
                made_from: members
                    .filter_map(|member| sentences.get(member))
                    .flatten()
                    .cloned()
                    .collect(),
                held: if older {
                    Some(HELD_OLDER.to_owned())
                } else {
                    held(text, node, &contents).map(str::to_owned)
                },
            })
        })
        .collect())
}

/// The rows of `sql` for `ids`, by id, with the JSON column `json` read.
fn rows(
    reader: &Reader<'_>,
    sql: &str,
    ids: &[String],
    json: &str,
) -> Result<HashMap<String, Row>, ReadError> {
    let given = [json!(reader.domain), json!(json!(ids).to_string())];
    let mut out = HashMap::new();
    for mut row in reader.query(sql, &given)? {
        let read = match row.get(json) {
            Some(Value::String(raw)) => serde_json::from_str(raw).ok(),
            _ => None,
        };
        if let Some(read) = read {
            row.insert(json.to_owned(), read);
        }
        if let Some(id) = river::text(&row, "id") {
            out.insert(id, row);
        }
    }
    Ok(out)
}

/// The order `ids` are approved in: as they come, but each after every one of
/// them it holds, also one that is read under another folder.
fn members_first(ids: &[String], within: &HashMap<String, Vec<String>>) -> Vec<usize> {
    fn visit(
        at: usize,
        ids: &[String],
        within: &HashMap<String, Vec<String>>,
        seen: &mut HashSet<usize>,
        out: &mut Vec<usize>,
    ) {
        if !seen.insert(at) {
            return;
        }
        for member in within.get(&ids[at]).into_iter().flatten() {
            for (other, id) in ids.iter().enumerate() {
                if id == member {
                    visit(other, ids, within, seen, out);
                }
            }
        }
        out.push(at);
    }
    let (mut seen, mut out) = (HashSet::new(), Vec::with_capacity(ids.len()));
    for at in 0..ids.len() {
        visit(at, ids, within, &mut seen, &mut out);
    }
    out
}

/// The new words of `text`, each beside what stands on `node`.
fn words(text: &Describe, node: &Row, contents: &HashMap<String, Row>) -> Vec<ProposedWordsVm> {
    let summary = summary_ref(node).and_then(|(id, _)| contents.get(&id));
    let owned = summary
        .filter(|content| river::text(content, "owner_node_id").as_deref() == Some(&text.node));
    let reading = read_node(node, owned, None, None);
    let row = |level, field, new: Option<String>, old: Option<String>| ProposedWordsVm {
        level,
        old_by_person: old.is_some() && !reading.has(field),
        new,
        old,
    };
    let mut words = Vec::new();
    if let Some(title) = &text.title {
        words.push(row(
            ProposedLevel::Title,
            GeneratedField::Title,
            Some(title.clone()),
            river::text(node, "title"),
        ));
    }
    if let Some(sentence) = &text.sentence {
        words.push(row(
            ProposedLevel::Sentence,
            GeneratedField::Description,
            sentence.clone(),
            river::text(node, "description").and_then(|old| worded(&old)),
        ));
    }
    if let Some(overview) = &text.overview {
        let old = owned
            .and_then(|content| content.get("body")?.get("inline_text")?.as_str())
            .and_then(worded);
        // A node without an overview keeps an empty one: that is no word of it.
        if overview.text.is_some() || old.is_some() {
            words.push(row(
                ProposedLevel::Overview,
                GeneratedField::Summary,
                overview.text.clone(),
                old,
            ));
        }
    }
    words
}

/// Why `text` cannot land on `node` as it stands on this device.
fn held(text: &Describe, node: &Row, contents: &HashMap<String, Row>) -> Option<&'static str> {
    let of = |read: &str, now: Option<String>| {
        let number = |text: &str| text.parse::<u128>().ok();
        match (number(read), now.as_deref().and_then(number)) {
            (Some(read), Some(now)) if now == read => None,
            (Some(read), Some(now)) if now > read => Some(HELD_MOVED),
            _ => Some(HELD_BEHIND),
        }
    };
    let revision = |row: &Row| row.get("revision").and_then(revision_text);
    of(&text.node_revision, revision(node)).or_else(|| {
        // The words that go are those shown: the overview that stands there. A
        // content that is not it may be a note a person wrote.
        let stands = summary_ref(node).map(|(id, _)| id);
        let Some((content, read)) = text.overview.as_ref().and_then(|o| o.replaces.as_ref()) else {
            let marked = text.overview.is_some() || text.source.is_none() || text.source == stands;
            return (!marked).then_some(HELD_ELSEWHERE);
        };
        if stands.as_ref() != Some(content) {
            return Some(HELD_ELSEWHERE);
        }
        of(read, contents.get(content).and_then(revision))
    })
}

/// Decide the texts of `folder` that `picks` names, as the person read them:
/// one `graph.decide` after another, sent through `send` in the order they are
/// approved in, and `say` hears of each as it is known. A text that cannot land
/// stays open with its reason and the others go on; once the server is not
/// reached, nothing more is sent.
pub async fn decide<F>(
    folder: &ProposedTextsVm,
    picks: &[TextPickVm],
    approve: bool,
    mut send: impl FnMut(Value) -> F,
    mut say: impl FnMut(&TextDecidedVm),
) -> Vec<TextDecidedVm>
where
    F: Future<Output = Reply>,
{
    let mut decided: Vec<TextDecidedVm> = Vec::with_capacity(picks.len());
    let mut away = false;
    let mut done = |one: TextDecidedVm, all: &mut Vec<TextDecidedVm>| {
        say(&one);
        all.push(one);
    };
    for pick in picks {
        if !folder.texts.iter().any(|text| waits(text, pick)) {
            done(stays(&pick.proposal_id, GONE), &mut decided);
        }
    }
    for text in &folder.texts {
        let Some(pick) = picks.iter().find(|pick| waits(text, pick)) else {
            continue;
        };
        let read = pick.revision == text.revision && pick.digest == text.digest;
        let reason = match &text.held {
            _ if !read => Some(ANOTHER),
            Some(reason) if approve => Some(reason.as_str()),
            _ if away => Some(DECISION_UNREACHED),
            _ => None,
        };
        if let Some(reason) = reason {
            done(stays(&text.proposal_id, reason), &mut decided);
            continue;
        }
        let answer = send(json!({
            "target": {"server": folder.server, "domain": folder.domain},
            "proposal_id": text.proposal_id,
            "proposal_revision": text.revision,
            "proposal_digest": text.digest,
            "decision": if approve { "approve" } else { "reject" },
        }))
        .await;
        let one = settled(&text.proposal_id, &answer, approve);
        away = answer.is_err() || one.fate == TextFate::Sent;
        done(one, &mut decided);
    }
    decided
}

fn waits(text: &ProposedTextVm, pick: &TextPickVm) -> bool {
    text.proposal_id == pick.proposal_id
}

fn stays(proposal_id: &str, reason: &str) -> TextDecidedVm {
    fate(proposal_id, TextFate::Open, Some(reason))
}

fn fate(proposal_id: &str, fate: TextFate, sentence: Option<&str>) -> TextDecidedVm {
    TextDecidedVm {
        proposal_id: proposal_id.to_owned(),
        fate,
        event_id: None,
        sentence: sentence.map(str::to_owned),
    }
}

/// The stable code of an answer that is a refusal, and its event when it was
/// accepted.
enum Answered<'a> {
    Accepted(Option<&'a str>),
    Proposed,
    /// Sent, with no answer yet.
    Pending,
    Refused(&'a str),
}

fn answered(document: &Value) -> Answered<'_> {
    let outcome = &document["outcome"];
    let text = |key: &str| outcome.get(key).and_then(Value::as_str);
    match (text("outcome"), text("code")) {
        (Some("accepted"), _) => Answered::Accepted(text("event_id")),
        (Some("proposed"), _) => Answered::Proposed,
        (_, Some(code)) => Answered::Refused(code),
        (Some("pending" | "pending_visibility"), None) => Answered::Pending,
        (None, None) if text("error") == Some("pending") => Answered::Pending,
        _ => Answered::Refused("unknown"),
    }
}

/// Why a call did not get an answer of the server: it was not reached, or this
/// device did not ask, as for a drive whose access was taken away.
fn unsent(error: &OpError) -> String {
    if error.code == ErrorCode::Unavailable || error.detail.is_empty() {
        return DECISION_UNREACHED.to_owned();
    }
    let why = error.detail.trim_end_matches('.');
    format!("Nothing was applied: {why}.")
}

/// What became of revision `revision` of proposal `proposal_id`, by
/// `graph.proposal`'s answer: for a text whose decision had no answer, or that
/// was decided elsewhere. `None` while that is not known, or it is still open.
#[must_use]
pub fn fate_of(proposal_id: &str, revision: &str, answer: &Reply) -> Option<TextDecidedVm> {
    let rows = answer.as_ref().ok()?.get("revisions")?.as_array()?;
    let text = |row: &Value, key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
    let row = rows
        .iter()
        .find(|row| text(row, "revision").as_deref() == Some(revision))?;
    Some(match (text(row, "status")?.as_str(), text(row, "reason")) {
        ("approved", _) => TextDecidedVm {
            event_id: text(row, "decided_event_id"),
            ..fate(proposal_id, TextFate::Approved, None)
        },
        ("rejected", None) => fate(proposal_id, TextFate::Refused, None),
        ("rejected", Some(_)) => stays(proposal_id, STALE),
        ("expired", _) => stays(proposal_id, RAN_OUT),
        ("superseded", _) => stays(proposal_id, ANOTHER),
        _ => return None,
    })
}

/// What `answer`, of a `graph.decide`, says became of a text.
fn settled(proposal_id: &str, answer: &Reply, approve: bool) -> TextDecidedVm {
    let document = match answer {
        Ok(document) => document,
        Err(error) => return stays(proposal_id, &unsent(error)),
    };
    match answered(document) {
        Answered::Accepted(event) => TextDecidedVm {
            event_id: event.map(str::to_owned),
            ..fate(proposal_id, TextFate::Approved, None)
        },
        Answered::Proposed if !approve => fate(proposal_id, TextFate::Refused, None),
        Answered::Pending => fate(proposal_id, TextFate::Sent, Some(DECISION_PENDING)),
        Answered::Refused("proposal_stale" | "revision_conflict") => stays(proposal_id, STALE),
        Answered::Refused("invalid_change") => stays(proposal_id, INADMISSIBLE),
        Answered::Refused("forbidden") => stays(proposal_id, NOT_YOURS),
        Answered::Refused(code) => stays(proposal_id, &format!("The server refused it ({code}).")),
        Answered::Proposed => stays(proposal_id, "The server answered something else."),
    }
}

/// Take the text of proposal `proposal_id`, which landed with `event_id`, back:
/// `graph.reverse` through `send`.
pub async fn undo<F>(
    domain: &DomainRef,
    proposal_id: &str,
    event_id: &str,
    send: impl FnOnce(Value) -> F,
) -> TextDecidedVm
where
    F: Future<Output = Reply>,
{
    let answer = send(json!({
        "target": {"server": domain.server, "domain": domain.domain},
        "event_id": event_id,
    }))
    .await;
    // It stands until its reversal did land.
    let still = |sentence: &str| TextDecidedVm {
        event_id: Some(event_id.to_owned()),
        ..fate(proposal_id, TextFate::Approved, Some(sentence))
    };
    match &answer {
        Err(error) => still(&unsent(error)),
        Ok(document) => match answered(document) {
            Answered::Accepted(_) => fate(proposal_id, TextFate::Undone, None),
            Answered::Pending => still(DECISION_PENDING),
            Answered::Refused("forbidden") => still(NOT_YOURS),
            Answered::Refused(_) | Answered::Proposed => still(NOT_UNDONE),
        },
    }
}

#[cfg(test)]
#[path = "proposed_texts_tests.rs"]
mod tests;
