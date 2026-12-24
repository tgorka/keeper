//! The graph as a module of keeper's runtime (story 123.2; feature
//! `module`): the verbs of `keeper-cli graph` (113.5's seventeen, 116.5's
//! `annotate`, 117.5's `outline` and `neighbours`), moved here from the
//! command line, and the river journey's `river`, `view_node`, `find` and
//! `watch` reads and its `edit` (RJ/AD-3, [`crate::river`],
//! [`crate::find`], [`crate::watch`]), bound by id to `keeper-graph-api`'s
//! operations.
//!
//! **`graph.edit`** plans a person's edit over the domain's replica and
//! this device's waiting edits ([`crate::ui::plan`]) and keeps it in the
//! queue in one step ([`GraphQueue::enqueue_replacing`]): the new entry,
//! and the withdrawal of the never-sent edits it joins, whose operations it
//! holds. Only the person (a `Local` caller) joins waiting edits: a wire
//! caller's edit of a node with one is refused, so no door ever withdraws
//! a person's edit (`graph.discard` is `decide`). A door that writes only
//! proposals reaches `graph.propose` with the edit instead (its
//! `to_proposal`), which plans it over the replica alone into the change it
//! proposes: a proposal never joins this device's queue.
//!
//! **A module opens nothing it is not given** (SR-5): the composition root
//! opens one replica per domain and hands it in as a [`DomainBinding`]
//! (or why it could not); this module opens the queue and the projection
//! beside it, under [`GraphConfig::state`], as the verbs always have.
//!
//! **The class witness** (DR-9 b): [`GraphFacade`]'s methods each take the
//! witness of their operation's class — `&Read`, `&Write` or `&Decide` —
//! so a handler bound to a `read` operation holds nothing with which to call
//! a mutating method.
//!
//! **Answers.** A verb's document is its answer, byte for byte as the
//! command line printed it: `Ok` for an `ok` document (or a refusal that
//! carries more than a code and a detail), `Err` for every `fail(code,
//! detail)`, whose code becomes the [`OpError`]'s reason; [`render`] gives
//! the old line back.
//!
//! **Without the worker** (A-20): `graph.inspect` reads through the typed
//! reads (`GraphClient::get_node`, `get_edge`, `get_content`) where no
//! worker is admitted; `graph.query` answers `UNAVAILABLE`
//! (`projection_unavailable`).

mod context;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use keeper_graph_api as api;
use keeper_graph_api::GraphEditAnswerVm as EditAnswer;
use keeper_ports::server::ServerUrl;
use keeper_ports::{LinkState, ReplicaError, Source};
use keeper_runtime_api::{
    Bindings, Decide, ErrorCode, Manifest, Module, OpError, Read, Reply, Write,
};
use serde_json::{json, Map, Value};

#[cfg(feature = "human-reads")]
use crate::admission::{Admission, Process};
use crate::annotation::{annotate, AnnotateError};
use crate::client::{subscribed_tables, Applied, GraphClient, GraphClientError, Prepared};
use crate::lifecycle::{Lifecycle, LifecycleError};
use crate::outcome::{GraphOutcome, PendingCause};
use crate::protocol::change::{Change, ChangeOp};
use crate::protocol::generated::{GENERATOR, GENERATOR_NAME, SOURCE_NAME};
use crate::protocol::inverse::{Plan, PreviewOutcome, Reverse};
use crate::protocol::proposal::{Decision, Verdict};
use crate::protocol::review::Target;
use crate::protocol::tag::normalise;
use crate::protocol::wire::{HistoryFilter, ProposalRow};
use crate::protocol::worker::InspectEntity;
use crate::protocol::{change, proposal, walk};
#[cfg(feature = "human-reads")]
use crate::query::{Completeness, Freshness, GraphRemote, HumanReader, Inspected, QueryResult};
use crate::query::{GraphReads, QueryError};
use crate::queue::{resume_sends, Binding, FenceCause, GraphQueue, QueueError, Restored, State};
use crate::runtime::{Runtime, VerifiedWorker};
use crate::source::{revocation_with, GraphSource, Revocation, ScopeState};
#[cfg(feature = "human-reads")]
use crate::supervisor::Cancellation;
use crate::ui::source_edits::STANDS;
use crate::ui::ties::Tie;
use crate::written::{self, DomainKinds};

/// What every domain of this module shares: where its state persists and
/// which worker may run its queries.
#[derive(Clone, Debug)]
pub struct GraphConfig {
    /// Where the replicas, queues and projections persist.
    pub state: PathBuf,
    /// The graph worker executable (absolute path).
    pub worker: Option<PathBuf>,
    /// macOS only: run the worker under the evidence-only sandbox.
    pub macos_evidence: bool,
    /// The worker's digest, embedded at the composition root's build.
    pub worker_sha256: Option<&'static str>,
    /// The runtime ledger, embedded at the composition root's build (Linux).
    pub ledger: Option<&'static str>,
}

/// One domain the composition root opened for this module.
pub struct DomainBinding {
    /// keeper-hq's base URL, as given.
    pub server: String,
    pub database: String,
    pub actor: String,
    pub client: String,
    /// The replica the composition root opened, or why it could not.
    pub source: Result<Source, OpError>,
}

/// The arguments the verb bodies read: the shared config and one domain.
struct Args {
    state: PathBuf,
    url: String,
    database: String,
    actor: String,
    client: String,
    worker: Option<PathBuf>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    macos_evidence: bool,
    worker_sha256: Option<&'static str>,
    ledger: Option<&'static str>,
}

/// The stable codes' classes (an answer's `error` → its [`ErrorCode`]).
fn classify(code: &str) -> ErrorCode {
    match code {
        "projection_unavailable"
        | "projection_moved"
        | "storage_unavailable"
        | "sync_pending"
        | "offline"
        | "graph_unavailable"
        | "purge_pending" => ErrorCode::Unavailable,
        "unauthorised" | "forbidden" | "refused" | "not_fenced" | "approval_required" => {
            ErrorCode::Refused
        }
        "unknown_request" | "unknown_domain" | "not_found" => ErrorCode::NotFound,
        "conflict" | "not_ready" => ErrorCode::Conflict,
        "change_limit" => ErrorCode::ResourceExhausted,
        code if code.starts_with("invalid_")
            || code.starts_with("unsupported_")
            || code == "query_unsupported" =>
        {
            ErrorCode::InvalidArgument
        }
        _ => ErrorCode::Internal,
    }
}

/// A verb's document as a [`Reply`]: exactly a `fail(code, detail)` is an
/// error, anything else the answer.
fn reply(answer: Value) -> Reply {
    if let Some(fields) = answer.as_object() {
        let shaped = fields.len() == 3 && fields.get("ok") == Some(&Value::Bool(false));
        if let (true, Some(Value::String(code)), Some(Value::String(detail))) =
            (shaped, fields.get("error"), fields.get("detail"))
        {
            return Err(OpError::new(classify(code), code.clone(), detail.clone()));
        }
    }
    Ok(answer)
}

/// The line the command line prints for an answer: the document, or for an
/// error `{"ok": false, "error": <reason>, "detail": <detail>}` built as the
/// verbs always built it.
#[must_use]
pub fn render(answer: &Reply) -> Value {
    match answer {
        Ok(document) => document.clone(),
        Err(error) => fail(&error.reason, &error.detail),
    }
}

/// One domain, ready for a verb: its arguments, replica and lifecycle.
struct Opened {
    args: Args,
    source: Source,
    lifecycle: Arc<Lifecycle>,
}

struct Inner {
    config: GraphConfig,
    domains: Vec<DomainBinding>,
    /// What reads a document's own words ([`crate::ui::DocumentFacts`]).
    documents: Option<crate::ui::DocumentReader>,
    /// This composition's search index, where it keeps one.
    search: Option<Arc<dyn api::SearchIndex>>,
    /// What reads a file's text for `graph.level`.
    texts: Option<Arc<dyn api::EntryTexts>>,
    /// What says how things are now, for `graph.level`
    /// ([`GraphModule::telling`]).
    live: std::sync::OnceLock<api::live::Live>,
    /// Set where this composition serves keeper's own window
    /// ([`GraphModule::editing`]).
    editor: std::sync::OnceLock<DomainKinds>,
    /// Which domains take the address of a place in a program
    /// ([`GraphModule::taking_programs`]); without it none does.
    programs: std::sync::OnceLock<TakesPrograms>,
    /// OKF, where this composition exports ([`GraphModule::exporting`]).
    okf: std::sync::OnceLock<Arc<dyn crate::ui::bundle::Okf>>,
    /// Where the socket's proposals are recorded, when this composition ties
    /// what was handed in ([`GraphModule::tying`]).
    hand_ins: std::sync::OnceLock<PathBuf>,
}

/// The facade the graph's handlers are given: one method per verb, each
/// taking the witness of its operation's class.
pub struct GraphFacade {
    inner: Arc<Inner>,
}

/// Sends the edits kept in the queues of a live composition's domains
/// ([`Sender::run`]). It holds the composition weakly: once a rebinding let
/// go of it, the sender ends and the new composition's takes over.
#[derive(Clone)]
pub struct Sender {
    inner: Weak<Inner>,
}

impl Sender {
    /// Look at every held domain's queue now and every [`SEND_EVERY`], and
    /// send what waits while the domain's link is connected: an edit made
    /// offline, or kept by an earlier run of keeper, goes once it can.
    pub async fn run(self) {
        while self.round().await {
            tokio::time::sleep(SEND_EVERY).await;
        }
    }

    /// One look at the queues; `false` once the composition is gone.
    pub(crate) async fn round(&self) -> bool {
        match self.inner.upgrade() {
            Some(inner) => {
                let facade = GraphFacade { inner };
                facade.send_waiting().await;
                facade.tie_hand_ins().await;
            }
            None => return false,
        }
        true
    }
}

/// How often [`Sender::run`] looks at the queues. An edit made while the
/// link is up is sent by `graph.edit` itself.
const SEND_EVERY: Duration = Duration::from_secs(5);
/// How long `graph.edit` waits for the server's word on the edit it kept,
/// then for the accepted rows to reach this device.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
const ROWS_WITHIN: Duration = Duration::from_secs(5);

/// Held while a queue's entries are resolved and sent: `graph.edit`'s own
/// send, [`Sender::run`] and `graph.resume` never send one entry twice at
/// once.
pub(crate) static SENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Held while `graph.edit` plans and keeps an edit: two edits of this
/// process never plan over the same waiting edits.
pub(crate) static KEEPING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Why a wire caller's edit of a node with an edit of this device waiting
/// is refused: joining it would withdraw the person's edit, a decision no
/// door makes.
pub const WAITING_HERE: &str = "This node has an edit waiting to sync on this device: it can \
     be changed from keeper itself until that edit is sent.";

/// Answers whether a domain's graph takes the address of a place in a program,
/// from what its server last told this device: `(server, domain)`.
pub type TakesPrograms = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// The graph module: the facade bound to `keeper-graph-api`'s operations.
pub struct GraphModule {
    facade: Arc<GraphFacade>,
}

impl GraphModule {
    #[must_use]
    pub fn new(config: GraphConfig, domains: Vec<DomainBinding>) -> Self {
        Self::reading(config, domains, None)
    }

    /// [`GraphModule::new`] with what reads a document's own words, so
    /// `graph.edit` keeps a file's metadata on its node.
    #[must_use]
    pub fn reading(
        config: GraphConfig,
        domains: Vec<DomainBinding>,
        documents: Option<crate::ui::DocumentReader>,
    ) -> Self {
        Self::searching(config, domains, documents, None)
    }

    /// [`GraphModule::reading`] with this composition's search index, which
    /// `graph.search` and `graph.cypher`'s `search.*` procedures rank with.
    #[must_use]
    pub fn searching(
        config: GraphConfig,
        domains: Vec<DomainBinding>,
        documents: Option<crate::ui::DocumentReader>,
        search: Option<Arc<dyn api::SearchIndex>>,
    ) -> Self {
        Self::composed(config, domains, documents, search, None)
    }

    /// [`GraphModule::searching`] with what reads a file's text, which
    /// `graph.level` answers a file's levels from; without it such a level is
    /// `unreadable`.
    #[must_use]
    pub fn composed(
        config: GraphConfig,
        domains: Vec<DomainBinding>,
        documents: Option<crate::ui::DocumentReader>,
        search: Option<Arc<dyn api::SearchIndex>>,
        texts: Option<Arc<dyn api::EntryTexts>>,
    ) -> Self {
        Self {
            facade: Arc::new(GraphFacade {
                inner: Arc::new(Inner {
                    config,
                    domains,
                    documents,
                    search,
                    texts,
                    live: std::sync::OnceLock::new(),
                    editor: std::sync::OnceLock::new(),
                    programs: std::sync::OnceLock::new(),
                    okf: std::sync::OnceLock::new(),
                    hand_ins: std::sync::OnceLock::new(),
                }),
            }),
        }
    }

    /// This composition with keeper's own editor in front of it: its local
    /// caller is the person at keeper's window, whose new notes may carry the
    /// mark `keeper:written` (D-59). `kinds` answers each domain's kind. Any
    /// other composition, the command line's too, marks nothing.
    #[must_use]
    pub fn editing(self, kinds: DomainKinds) -> Self {
        let _ = self.facade.inner.editor.set(kinds);
        self
    }

    /// This composition with what tells which domains take the address of a
    /// place in a program (D-93), asked at each edit. Without it such an
    /// address is refused everywhere, with the reason.
    #[must_use]
    pub fn taking_programs(self, takes: TakesPrograms) -> Self {
        let _ = self.facade.inner.programs.set(takes);
        self
    }

    /// This composition with `graph.export` (D-96), which reads and writes the
    /// format through `okf`. In any other, to anybody, there is no such operation.
    #[must_use]
    pub fn exporting(self, okf: Arc<dyn crate::ui::bundle::Okf>) -> Self {
        let _ = self.facade.inner.okf.set(okf);
        self
    }

    /// This composition with what its live modules say (D-78): `graph.level`
    /// answers `activity`, `settings` and their parts from `live` at each
    /// reading. Without it nothing here reads them, and it says so.
    #[must_use]
    pub fn telling(self, live: api::live::Live) -> Self {
        let _ = self.facade.inner.live.set(live);
        self
    }

    /// This composition with the socket's record of proposals under `data_dir`:
    /// its [`Sender`] also ties each result an agent handed in, once its person
    /// approved it here and its file is on the drive (D-80).
    #[must_use]
    pub fn tying(self, data_dir: PathBuf) -> Self {
        let _ = self.facade.inner.hand_ins.set(data_dir);
        self
    }

    /// What sends this composition's waiting edits.
    #[must_use]
    pub fn sender(&self) -> Sender {
        Sender {
            inner: Arc::downgrade(&self.facade.inner),
        }
    }

    #[must_use]
    pub fn facade(&self) -> Arc<GraphFacade> {
        Arc::clone(&self.facade)
    }
}

/// What the graph adds to the interface: the River view (E02-REQ-48,
/// RJ/AD-2, RJ/AD-14), its own view beside the app's Graph view, which runs
/// in the Web UI too and reads only through the Core API. The app module
/// places it in its `view_order`. It hosts the journey's two agent slots
/// (RJ/AD-7, E03-REQ-07): an a2ui surface may ask for one of them, and the
/// journey draws at most one surface in each, in the native window only.
static CONTRIBUTIONS: keeper_runtime_api::Contributions = keeper_runtime_api::Contributions {
    views: &[keeper_runtime_api::ViewContribution {
        id: api::JOURNEY_VIEW,
        title: "River",
        icon: "waves-horizontal",
        component: Some(api::JOURNEY_VIEW),
        document_area: keeper_runtime_api::DocumentArea::None,
        condition: keeper_runtime_api::Condition::ALWAYS,
        web: true,
    }],
    slots: api::AGENT_SLOTS,
    ..keeper_runtime_api::Contributions::NONE
};

macro_rules! bind {
    ($bindings:expr, $facade:expr, $class:ident, $id:literal, $verb:ident) => {{
        let facade = Arc::clone($facade);
        $bindings.$class($id, move |context, input| {
            let facade = Arc::clone(&facade);
            async move { facade.$verb(context.witness(), input).await }
        });
    }};
}

impl Module for GraphModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: api::MODULE,
            requires: &[],
            operations: api::OPERATIONS,
            contributions: &CONTRIBUTIONS,
        }
    }

    fn bind(&self, b: &mut Bindings) {
        let f = &self.facade;
        bind!(b, f, write, "graph.apply", apply);
        // `graph.enqueue` reads who calls: only keeper's window keeps again
        // an edit that makes a marked note.
        let facade = Arc::clone(f);
        b.write("graph.enqueue", move |context, input| {
            let facade = Arc::clone(&facade);
            let local = context.caller().is_local();
            async move { facade.enqueue(context.witness(), local, input).await }
        });
        bind!(b, f, write, "graph.annotate", annotate);
        bind!(b, f, read, "graph.pending", pending);
        bind!(b, f, write, "graph.resume", resume);
        bind!(b, f, decide, "graph.discard", discard);
        bind!(b, f, write, "graph.sync", sync);
        bind!(b, f, read, "graph.query", query);
        bind!(b, f, read, "graph.inspect", inspect);
        bind!(b, f, read, "graph.history", history);
        bind!(b, f, read, "graph.unreviewed", unreviewed);
        bind!(b, f, write, "graph.propose", propose);
        // `graph.decide` and `graph.reverse` read who calls: a program on this
        // device takes no version's name away by either.
        let facade = Arc::clone(f);
        b.decide("graph.decide", move |context, input| {
            let facade = Arc::clone(&facade);
            let local = context.caller().is_local();
            async move { facade.decide(context.witness(), local, input).await }
        });
        bind!(b, f, read, "graph.proposal", proposal);
        bind!(b, f, read, "graph.proposals", proposals);
        bind!(b, f, read, "graph.outline", outline);
        bind!(b, f, read, "graph.neighbours", neighbours);
        bind!(b, f, decide, "graph.acknowledge", acknowledge);
        bind!(b, f, read, "graph.preview_reversal", preview_reversal);
        let facade = Arc::clone(f);
        b.decide("graph.reverse", move |context, input| {
            let facade = Arc::clone(&facade);
            let local = context.caller().is_local();
            async move { facade.reverse(context.witness(), local, input).await }
        });
        bind!(b, f, read, "graph.status", status);
        bind!(b, f, read, "graph.context_map", context_map);
        bind!(b, f, read, "graph.context_query", context_query);
        bind!(b, f, read, "graph.context_check", context_check);
        bind!(b, f, read, "graph.river", river);
        bind!(b, f, read, "graph.view_node", view_node);
        bind!(b, f, read, "graph.find", find);
        bind!(b, f, read, "graph.vocabulary", vocabulary);
        bind!(b, f, read, "graph.level", level);
        bind!(b, f, read, "graph.notes", notes);
        bind!(b, f, read, "graph.rules", rules);
        // `graph.search` and `graph.cypher` read who calls: one place among
        // those that run is the person's.
        let facade = Arc::clone(f);
        b.read("graph.search", move |context, input| {
            let facade = Arc::clone(&facade);
            let local = context.caller().is_local();
            async move { facade.search(context.witness(), local, input).await }
        });
        let facade = Arc::clone(f);
        b.read("graph.cypher", move |context, input| {
            let facade = Arc::clone(&facade);
            let local = context.caller().is_local();
            async move { facade.cypher(context.witness(), local, input).await }
        });
        // `graph.edit` reads who calls: only the person joins waiting edits.
        let facade = Arc::clone(f);
        b.write("graph.edit", move |context, input| {
            let facade = Arc::clone(&facade);
            let local = context.caller().is_local();
            async move { facade.edit(context.witness(), local, input).await }
        });
        // An edit like those, by a name of its own.
        let facade = Arc::clone(f);
        b.write("graph.set_rules", move |context, input: api::SetRules| {
            let facade = Arc::clone(&facade);
            let local = context.caller().is_local();
            let (target, edit) = input.edit();
            async move {
                let input = api::Edit { target, edit };
                facade.edit(context.witness(), local, input).await
            }
        });
        let facade = Arc::clone(f);
        b.write("graph.edit_version", move |context, input| {
            let facade = Arc::clone(&facade);
            let local = context.caller().is_local();
            async move { facade.edit_version(context.witness(), local, input).await }
        });
        // `graph.export` reads who calls: nobody but the person at the window.
        let facade = Arc::clone(f);
        b.decide("graph.export", move |context, input| {
            let facade = Arc::clone(&facade);
            let local = context.caller().is_local();
            async move { facade.export(context.witness(), local, input).await }
        });
        let facade = Arc::clone(f);
        b.stream("graph.watch", move |context, input| {
            facade.watch(context.witness(), input)
        });
    }

    fn unavailable(&self, id: &str) -> Option<String> {
        if !matches!(id, "graph.query" | "graph.sync") {
            return None;
        }
        if !cfg!(feature = "human-reads") {
            return Some("projection_unavailable: human_reads".into());
        }
        let config = &self.facade.inner.config;
        let args = Args {
            state: config.state.clone(),
            url: String::new(),
            database: String::new(),
            actor: String::new(),
            client: String::new(),
            worker: config.worker.clone(),
            macos_evidence: config.macos_evidence,
            worker_sha256: config.worker_sha256,
            ledger: config.ledger,
        };
        runtime(&args).err().map(|e| e.to_string())
    }
}

/// `read`, blocking on the replica, as an operation's answer.
async fn reading<T: serde::Serialize + Send + 'static>(
    read: impl FnOnce() -> Result<T, OpError> + Send + 'static,
) -> Reply {
    let answer = tokio::task::spawn_blocking(read).await.map_err(|e| {
        OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string())
    })??;
    serde_json::to_value(answer)
        .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
}

/// A domain not bound here, or a node not here: the wire's `NOT_FOUND`
/// bytes for a domain out of reach (E01-REQ-13).
fn unknown_domain() -> OpError {
    OpError::new(ErrorCode::NotFound, "unknown_domain", "unknown_domain")
}

/// The bytes of an operation nobody has: what a caller is told of one that is not
/// theirs to know of.
fn unknown_operation() -> OpError {
    OpError::new(
        ErrorCode::NotFound,
        "unknown_operation",
        "no such operation, domain or entity",
    )
}

/// How long `graph.export` works before it says how far it is.
const EXPORT_TELLS: Duration = Duration::from_secs(1);
const EXPORT_GONE: &str = "This export is over, or keeper was closed meanwhile. Look at the \
     folder: with an index.md at its top it holds the whole bundle.";

fn answered(export: api::GraphExportVm) -> Reply {
    serde_json::to_value(export)
        .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
}

/// Why `graph.edit` and `graph.propose`'s edit form refuse
/// `create_entry_node`: neither knows what the entry is (a folder's node is
/// a `Collection`, any other file's a `Resource`), which only the file's
/// own side does.
const ENTRY_NODE_ELSEWHERE: &str =
    "A file's or folder's node is made from the file itself, not here.";

/// Why a change that would mark a node as its person's own writing is refused
/// to everyone but keeper's own window (D-59).
pub const MARK_ELSEWHERE: &str = "Only keeper's own editor says that a note was written in it.";

/// Why a change that takes a version's name away is refused to everyone but the
/// person at keeper's own window (D-90).
pub const NAMES_STAY: &str = crate::ui::version_edits::NAMES_STAY;

/// Whether `edit` names an entry this module cannot place ([`ENTRY_NODE_ELSEWHERE`]).
fn entry_node(edit: &api::GraphEditVm) -> bool {
    matches!(edit, api::GraphEditVm::CreateEntryNode { .. })
}

/// Whether `edit` says what a drive's file did: only the person who made that
/// change here asks for it, never a door.
fn of_a_file(edit: &api::GraphEditVm) -> bool {
    matches!(
        edit,
        api::GraphEditVm::AddEntry { .. }
            | api::GraphEditVm::HoldEntry { .. }
            | api::GraphEditVm::FileEntry { .. }
            | api::GraphEditVm::UnfileEntry { .. }
            | api::GraphEditVm::SyncDocument { .. }
            | api::GraphEditVm::ArchiveTree { .. }
    )
}

/// What is planned and kept as one edit is.
#[derive(Clone)]
pub(crate) enum Asked {
    Edit(api::GraphEditVm),
    /// The calendar's (D-69).
    Tie(Tie),
    /// What an agent handed in and its person approved (D-80).
    HandIn(keeper_files_api::hand_in::HandIn),
    /// A version's name, or a variant's tie (D-90).
    Version(api::GraphVersionEditVm),
}

/// What one look at a hand-in the person approved came to (D-80).
enum HandedIn {
    /// Nothing is left to do of it.
    Ended,
    /// Its change is kept in the queue, by this id, and not answered yet.
    Sent(String),
    /// Something it needs is not here yet.
    Waits,
}

/// How long after its week is over a hand-in that is still undecided is looked
/// at: the decision may have been made while this device was away.
const UNDECIDED_FOR_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// The entry an edit files or takes back; a tie does neither.
fn filing(asked: &Asked) -> Option<&str> {
    let Asked::Edit(edit) = asked else {
        return None;
    };
    match edit {
        api::GraphEditVm::FileEntry { entry_id, .. }
        | api::GraphEditVm::UnfileEntry { entry_id, .. } => Some(entry_id),
        _ => None,
    }
}

/// The node that has the address `edit` would give a new one, held by the
/// same place.
fn standing(
    graph: &crate::ui::Graph<'_>,
    overlay: &crate::ui::Overlay,
    edit: &api::GraphEditVm,
) -> Option<String> {
    let api::GraphEditVm::Connect {
        node_id,
        target:
            api::GraphTargetVm::New {
                address: Some(address),
                ..
            },
        ..
    } = edit
    else {
        return None;
    };
    crate::ui::source_edits::standing(graph, overlay, node_id, address).ok()?
}

/// Said of a filing kept while the server is not reached: its file lies there
/// already.
const MAP_FOLLOWS: &str = "The map follows as soon as keeper reaches the server.";
/// Said where a filing is refused with an edit it had joined.
const WENT_WITH_IT: &str =
    "An earlier change of this item that had not been sent yet was refused with it.";
/// The largest text read for what it says of itself.
const MOST_WORDS: u64 = 2 * 1024 * 1024;
/// How often a filing is planned again over an edit that came before it: its
/// file has been moved, so it is not left for the person to press again.
const FILING_ATTEMPTS: usize = 4;

/// How long the edit that was first is given to arrive.
const OVERTAKEN_FOR: Duration = Duration::from_millis(500);

/// What one planned change of an edit came to.
enum Edited {
    Refused {
        sentence: String,
        /// The server said so, not this device.
        by_server: bool,
        /// Another edit was first: planned over that one, it may be taken.
        overtaken: bool,
    },
    Kept {
        answer: Box<EditAnswer>,
        /// Nothing of the edit is left to plan.
        last: bool,
        /// The server took it (it waits in the queue otherwise).
        settled: bool,
    },
}

fn edit_answer(answer: EditAnswer) -> Reply {
    serde_json::to_value(answer)
        .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
}

/// An edit refused before anything was kept, for the reason `sentence` says.
fn refused_edit(sentence: String) -> EditAnswer {
    EditAnswer {
        ok: false,
        kept: false,
        request_id: None,
        sentence,
        created_node: None,
        note: None,
        unread: None,
        filed: None,
    }
}

/// A journey read's refusal as the catalogue answers it.
pub(crate) fn river_error(error: crate::river::RiverError) -> OpError {
    match error {
        crate::river::RiverError::Unknown => unknown_domain(),
        crate::river::RiverError::NotHere => OpError::new(
            ErrorCode::Unavailable,
            "graph_unavailable",
            crate::ui::NOT_HERE,
        ),
        crate::river::RiverError::Replica(detail) => {
            OpError::new(ErrorCode::Unavailable, "storage_unavailable", detail)
        }
    }
}

/// `graph.query` and `graph.sync` need a person's reader; a build without
/// `human-reads` has none.
#[cfg(not(feature = "human-reads"))]
fn no_human_reads() -> Value {
    fail(
        "projection_unavailable",
        "projection_unavailable: human_reads",
    )
}

fn context_unavailable() -> OpError {
    OpError::new(ErrorCode::Unavailable, "unavailable", "Context unavailable")
}

fn context_row(source: &Source, operation: &str, params: Value) -> Option<Map<String, Value>> {
    let rows = source.replica.remote_query(operation, params).ok()?;
    let [row]: [_; 1] = rows.try_into().ok()?;
    Some(row)
}

fn check_context(source: &Source, execution_id: &str, revision: &str) -> Option<Value> {
    let row = context_row(
        source,
        "graph.context_check",
        json!({"version": 1, "execution_id": execution_id, "revision": revision}),
    )?;
    let answer: api::ContextCheckAnswer = serde_json::from_value(Value::Object(row)).ok()?;
    answer.allowed.then(|| json!(answer))
}

/// Only the execution goes to the snapshot endpoint. Recheck the exact
/// revision after building the page, before handing any data to the caller.
fn context_page(
    source: &Source,
    execution_id: &str,
    build: impl FnOnce(Map<String, Value>) -> Option<Value>,
) -> Option<Value> {
    let row = context_row(
        source,
        "graph.context_snapshot",
        json!({"version": 1, "execution_id": execution_id}),
    )?;
    let page = build(row)?;
    check_context(source, execution_id, page["revision"].as_str()?)?;
    Some(page)
}

impl GraphFacade {
    /// The domain `target` addresses, its replica (or why it is not open)
    /// first, then its queue and fence: the order the verbs always had.
    fn open(&self, target: &api::Target) -> Result<Opened, Value> {
        let config = &self.inner.config;
        let Some(binding) = self
            .inner
            .domains
            .iter()
            .find(|d| d.database == target.domain && d.server == target.server)
        else {
            return Err(fail(
                "unknown_domain",
                &format!("{} is not open here", target.domain),
            ));
        };
        let source = match &binding.source {
            Ok(source) => source.clone(),
            Err(error) => return Err(render(&Err(error.clone()))),
        };
        let args = Args {
            state: config.state.clone(),
            url: binding.server.clone(),
            database: binding.database.clone(),
            actor: binding.actor.clone(),
            client: binding.client.clone(),
            worker: config.worker.clone(),
            macos_evidence: config.macos_evidence,
            worker_sha256: config.worker_sha256,
            ledger: config.ledger,
        };
        let lifecycle = lifecycle(&args)?;
        Ok(Opened {
            args,
            source,
            lifecycle,
        })
    }

    pub async fn apply(&self, _: &Write, input: api::Targeted) -> Reply {
        reply(self.apply_or_enqueue(input, false, false).await)
    }

    pub async fn enqueue(&self, _: &Write, local: bool, input: api::Targeted) -> Reply {
        reply(self.apply_or_enqueue(input, true, local).await)
    }

    /// Whether `change` would lay the mark of a person's own writing on a node
    /// (D-59), other than a marked note keeper's window has on its way already
    /// (`again`), which one of its later edits joins.
    async fn marks(source: &Source, lifecycle: &Lifecycle, change: &Change, again: bool) -> bool {
        let (looking, ops) = (source.clone(), change.ops().to_vec());
        let Ok(marked) =
            tokio::task::spawn_blocking(move || written::would_mark(&looking, &ops)).await
        else {
            return true;
        };
        if marked.is_empty() {
            return false;
        }
        let kept = if again {
            lifecycle.with_queue(|q| q.written()).unwrap_or_default()
        } else {
            Vec::new()
        };
        !marked
            .iter()
            .all(|node| kept.iter().any(|written| written.node_id == *node))
    }

    /// Whether the caller is the person at keeper's own window: `local` in a
    /// composition it stands in front of. The command line is local as well, and an
    /// agent may run it.
    fn at_the_window(&self, local: bool) -> bool {
        local && self.inner.editor.get().is_some()
    }

    /// Why another program may not do `ops`, where they take the name of a version
    /// away or may ([`written::would_take_a_name`]).
    async fn takes_a_name(source: &Source, ops: &[ChangeOp]) -> Option<&'static str> {
        let (looking, ops) = (source.clone(), ops.to_vec());
        tokio::task::spawn_blocking(move || written::would_take_a_name(&looking, &ops))
            .await
            .unwrap_or(Some(NAMES_STAY))
    }

    async fn apply_or_enqueue(&self, input: api::Targeted, queue: bool, local: bool) -> Value {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return error,
        };
        let change = match parse_change(input.payload) {
            Ok(change) => change,
            Err(error) => return error,
        };
        let window = self.at_the_window(local);
        if Self::marks(&source, &lifecycle, &change, window).await {
            return fail("forbidden", MARK_ELSEWHERE);
        }
        if !window {
            if let Some(why) = Self::takes_a_name(&source, change.ops()).await {
                return fail("forbidden", why);
            }
        }
        if !queue {
            return blocking(&source, &lifecycle, move |client, lifecycle| {
                applied(lifecycle, client.apply(&change))
            })
            .await;
        }
        if let Some(error) = signals(&lifecycle, &source, None).await {
            return error;
        }
        let client = GraphClient::new(source.clone());
        let prepared = match client.mint(&change) {
            Ok(prepared) => prepared,
            Err(refusal) => return fail(refusal.code(), "payload"),
        };
        match lifecycle.with_queue(|q| q.enqueue(&prepared, now_ms())) {
            Ok(()) => json!({"ok": true, "request_id": prepared.request().request_id,
                                 "state": State::Queued.as_str()}),
            Err(e) => lifecycle_error(&e),
        }
    }

    pub async fn annotate(&self, _: &Write, input: api::Annotate) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let api::Annotate {
            entry_id,
            note,
            tags,
            ..
        } = input;
        reply(
            blocking(
                &source,
                &lifecycle,
                move |client, lifecycle| match annotate(&client, &entry_id, note, tags) {
                    Ok(a) => {
                        let mut v = applied(lifecycle, Ok(a.applied));
                        v["node_id"] = json!(a.node_id);
                        v["created"] = json!(a.created);
                        v["retried"] = json!(a.retried);
                        v
                    }
                    Err(AnnotateError::Refused(r)) => fail(r.code(), "annotation"),
                    Err(AnnotateError::Missing(id)) => fail("not_found", &format!("entry {id}")),
                    Err(AnnotateError::Written(_)) => fail("forbidden", MARK_ELSEWHERE),
                    Err(AnnotateError::Client(e)) => applied(lifecycle, Err(e)),
                },
            )
            .await,
        )
    }

    pub async fn pending(&self, _: &Read, input: api::TargetOnly) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        if let Some(error) = signals(&lifecycle, &source, None).await {
            return reply(error);
        }
        let now = now_ms();
        reply(match lifecycle.with_queue(|q| q.entries()) {
            Ok(entries) => json!({
                "ok": true,
                "entries": entries.iter().map(|e| json!({
                    "request_id": e.request_id, "state": e.state.as_str(),
                    "attempts": e.attempts, "cause": e.last_cause,
                    "age_ms": now.saturating_sub(e.enqueued_at_ms),
                })).collect::<Vec<_>>(),
            }),
            Err(e) => lifecycle_error(&e),
        })
    }

    pub async fn resume(&self, _: &Write, input: api::TargetOnly) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        wait(&source, Duration::from_secs(30), |_| true).await;
        send_all(&lifecycle, &source).await
    }

    /// One look at every domain's queue: let go of the settled edits, send
    /// the waiting ones of each connected domain. A domain that never kept
    /// an edit has no queue file and is skipped without making one.
    async fn send_waiting(&self) {
        for binding in &self.inner.domains {
            let Ok(source) = binding.source.clone() else {
                continue;
            };
            let state = self.inner.config.state.clone();
            if !crate::ui::queue_file(&state, &source.database).exists() {
                continue;
            }
            let target = api::Target {
                server: binding.server.clone(),
                domain: binding.database.clone(),
            };
            let Ok(Opened { lifecycle, .. }) = self.open(&target) else {
                continue;
            };
            let keeping = KEEPING.lock().await;
            let (server, looking, held) = (
                binding.server.clone(),
                source.clone(),
                Arc::clone(&lifecycle),
            );
            let due = tokio::task::spawn_blocking(move || {
                let graph = crate::ui::Graph::new(looking.replica.as_ref(), &looking.database);
                let overlay = crate::river::overlay(&graph, &looking, &state, &server);
                if overlay.unreadable.is_some() {
                    return false;
                }
                for request_id in overlay.settled(&graph) {
                    let _ = held.with_queue(|q| q.acknowledge(&request_id));
                }
                let link = looking.replica.state().link;
                // A marked note that arrived is looked at once more.
                let watched = || {
                    held.with_queue(|q| q.written())
                        .is_ok_and(|kept| !kept.is_empty())
                };
                crate::ui::should_send(link, &overlay)
                    || (link == LinkState::Connected && watched())
            })
            .await
            .unwrap_or(false);
            drop(keeping);
            if !due {
                continue;
            }
            match send_all(&lifecycle, &source).await {
                Ok(_) => source.replica.sync_now(),
                Err(error) => tracing::info!(domain = %binding.database, reason = %error.reason,
                    "graph: waiting edits not sent this round"),
            }
        }
    }

    /// Tie what programs handed in and the person approved here (D-80), as the
    /// person's own edit: they saw place and sources when they approved. It waits
    /// for the link, so that it is planned over what the server has, for the
    /// decision and for the file, and is looked at again until one of them ends it.
    async fn tie_hand_ins(&self) {
        let Some(data_dir) = self.inner.hand_ins.get() else {
            return;
        };
        for approved in crate::hand_in::approved(data_dir) {
            let record = &approved.record;
            let target = api::Target {
                server: record.server.clone(),
                domain: record.domain.clone(),
            };
            let Ok((_, source)) = self.bound(&target) else {
                continue;
            };
            if source.replica.state().link != LinkState::Connected {
                continue;
            }
            let noted = match self.look_at_hand_in(&target, &source, &approved).await {
                HandedIn::Ended => crate::hand_in::note_done(data_dir, record),
                HandedIn::Sent(request_id) => {
                    crate::hand_in::note_sent(data_dir, record, &request_id)
                }
                HandedIn::Waits => Ok(()),
            };
            if let Err(error) = noted {
                tracing::warn!(%error, "what became of a result handed in was not noted");
            }
        }
    }

    /// One look at the hand-in `approved`, and its tie where it can be made now.
    async fn look_at_hand_in(
        &self,
        target: &api::Target,
        source: &Source,
        approved: &crate::hand_in::Approved,
    ) -> HandedIn {
        let record = approved.record.clone();
        let Some(asked) = record.hand_in.clone() else {
            return HandedIn::Ended;
        };
        if let Some(request_id) = &approved.sent {
            match self.sent_hand_in(target, request_id) {
                None => {}
                Some(ended) => return ended,
            }
        }
        let (looking, entry) = (source.clone(), asked.entry_id.clone());
        let given_up = record
            .expires_at_ms
            .and_then(|at| i64::try_from(at.saturating_add(UNDECIDED_FOR_MS)).ok())
            .is_some_and(|at| now_ms() > at);
        let looked = tokio::task::spawn_blocking(move || {
            let status = crate::wire_host::record_status(&looking, &record);
            let graph = crate::ui::Graph::new(looking.replica.as_ref(), &looking.database);
            (status, graph.is_live(&entry))
        });
        match looked.await {
            Ok((Some(status), live)) if status == "approved" => match live {
                Some(true) => {}
                // Deleted since.
                Some(false) => return HandedIn::Ended,
                None => return HandedIn::Waits,
            },
            // The approval never reached the server, and does so no more.
            Ok((Some(status), _)) if status != "open" || given_up => return HandedIn::Ended,
            _ => return HandedIn::Waits,
        }
        let asked = Asked::HandIn(asked);
        let once = self.edit_once(true, target, &asked, false, None);
        match once.await {
            Ok(Edited::Kept {
                answer, settled, ..
            }) => match answer.request_id {
                // Nobody has answered yet, and it may be refused still.
                Some(request_id) if answer.kept && !settled => HandedIn::Sent(request_id),
                _ => HandedIn::Ended,
            },
            Ok(Edited::Refused {
                sentence,
                by_server: true,
                overtaken: false,
            }) => {
                // What the server refuses for good it refuses again: the file
                // stays in review as one without a place.
                tracing::info!(domain = %target.domain, %sentence, "a result handed in was not tied");
                HandedIn::Ended
            }
            Ok(Edited::Refused { .. }) => HandedIn::Waits,
            Err(error) => {
                tracing::debug!(domain = %target.domain, reason = %error.reason,
                    "a result handed in is not tied yet");
                HandedIn::Waits
            }
        }
    }

    /// What became of the change `request_id` kept for a hand-in before; `None` when
    /// it is planned again. One that was overtaken is let go of: nobody but keeper made
    /// it, so nobody is asked to make it again.
    fn sent_hand_in(&self, target: &api::Target, request_id: &str) -> Option<HandedIn> {
        let Ok(Opened { lifecycle, .. }) = self.open(target) else {
            return Some(HandedIn::Waits);
        };
        let Ok(intents) = lifecycle.with_queue(|q| q.intents()) else {
            return Some(HandedIn::Waits);
        };
        let state = intents
            .into_iter()
            .find(|intent| intent.request_id == request_id)?
            .state;
        match state {
            // Its rows are on their way; it is let go of once they are here.
            State::Accepted => Some(HandedIn::Waits),
            State::Withdrawn => None,
            state if !state.is_terminal() => Some(HandedIn::Waits),
            state => {
                let _ = lifecycle.with_queue(|q| q.acknowledge(request_id));
                (state != State::Conflict).then_some(HandedIn::Ended)
            }
        }
    }

    /// The edit `request_id` just kept, sent while the domain's link is up:
    /// what became of it, once `moves`' rows reached this device when it was
    /// accepted; `None` while it still waits (offline, or no word in
    /// [`ANSWER_WITHIN`]) — the [`Sender`] goes on with it.
    async fn settle(
        &self,
        target: &api::Target,
        source: &Source,
        request_id: &str,
        moves: &crate::ui::Moves,
    ) -> Option<(State, String)> {
        if source.replica.state().link != LinkState::Connected {
            return None;
        }
        let Opened { lifecycle, .. } = self.open(target).ok()?;
        // Its own task: a caller that stops waiting ends no send.
        let sending = {
            let (lifecycle, source) = (Arc::clone(&lifecycle), source.clone());
            tokio::spawn(async move { send_all(&lifecycle, &source).await })
        };
        let _ = tokio::time::timeout(ANSWER_WITHIN, sending).await.ok()?;
        let intent = lifecycle
            .with_queue(|q| q.intents())
            .ok()?
            .into_iter()
            .find(|intent| intent.request_id == request_id);
        match intent {
            Some(intent) if !intent.state.is_terminal() => None,
            // Another edit of this node took it along: that one says what
            // became of both.
            Some(intent) if intent.state == State::Withdrawn => None,
            Some(intent) if intent.state != State::Accepted => {
                // Its caller is told here and now: nothing is left to show.
                let _ = lifecycle.with_queue(|q| q.acknowledge(request_id));
                let (_, sentence) =
                    crate::ui::intent_sentence(intent.state, intent.outcome_code.as_deref());
                Some((intent.state, sentence))
            }
            // Accepted; or let go of already, which only an accepted edit is
            // (or one taken along) before its caller reads it.
            _ => {
                source.replica.sync_now();
                let started = Instant::now();
                let here = || {
                    crate::ui::Graph::new(source.replica.as_ref(), &source.database).holds(moves)
                };
                while !here() && started.elapsed() < ROWS_WITHIN {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                (intent.is_some() || here()).then(|| {
                    let (_, sentence) = crate::ui::intent_sentence(State::Accepted, None);
                    (State::Accepted, sentence)
                })
            }
        }
    }

    pub async fn discard(&self, _: &Decide, input: api::Discard) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        if let Some(error) = signals(&lifecycle, &source, None).await {
            return reply(error);
        }
        let request_id = input.request_id;
        reply(
            match lifecycle.with_queue(|q| q.discard(&request_id, now_ms())) {
                // `was`: the state it was withdrawn from (a never-sent entry
                // may be kept again; a suspended or locked one never is).
                Ok(was) => json!({"ok": true, "request_id": request_id,
                                      "state": State::Withdrawn.as_str(), "was": was.as_str()}),
                Err(e) => lifecycle_error(&e),
            },
        )
    }

    pub async fn sync(&self, _: &Write, input: api::Sync) -> Reply {
        let Opened {
            args,
            source,
            lifecycle,
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        reply(sync(&args, &source, &lifecycle, input.wait_secs).await)
    }

    pub async fn query(&self, _: &Read, input: api::Query) -> Reply {
        let Opened {
            args,
            source,
            lifecycle,
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        reply(query(&args, &source, &lifecycle, &input).await)
    }

    pub async fn inspect(&self, _: &Read, input: api::Inspect) -> Reply {
        let Opened {
            args,
            source,
            lifecycle,
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let entity = match input.entity.as_str() {
            "node" => InspectEntity::Node,
            "edge" => InspectEntity::Edge,
            "content" => InspectEntity::Content,
            _ => return reply(fail("query_unsupported", "entity is node, edge or content")),
        };
        // Where no worker is admitted (or no person's reader is built), the
        // typed reads answer, online only (A-20).
        let admitted = cfg!(feature = "human-reads") && runtime(&args).is_ok();
        if !admitted {
            if let Some(error) = signals(&lifecycle, &source, None).await {
                return reply(error);
            }
            if let Err(e) = lifecycle.gate() {
                return reply(query_error(&e));
            }
            let client = GraphClient::new(source);
            return inspect_typed(
                client,
                entity,
                input.id,
                input.include_archived,
                input.allow_stale,
                args.database,
            )
            .await;
        }
        reply(inspect_projection(&args, &source, &lifecycle, entity, &input).await)
    }

    pub async fn history(&self, _: &Read, input: api::Page) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let client = GraphClient::new(source.clone());
        wait(&source, Duration::from_secs(30), |_| true).await;
        if let Some(error) = signals(&lifecycle, &source, None).await {
            return reply(error);
        }
        if let Err(e) = lifecycle.gate() {
            return reply(query_error(&e));
        }
        let (after, limit) = (input.after, input.limit);
        reply(
            match tokio::task::spawn_blocking(move || {
                client.history(&after, limit, &HistoryFilter::default())
            })
            .await
            {
                Ok(Ok(page)) => json!({"ok": true, "page": page}),
                Ok(Err(e)) => fail("refused", &e.to_string()),
                Err(e) => fail("storage_unavailable", &e.to_string()),
            },
        )
    }

    pub async fn unreviewed(&self, _: &Read, input: api::Page) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let (after, limit) = (input.after, input.limit);
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                match client.unreviewed(&after, limit) {
                    Ok(page) => json!({"ok": true, "page": page}),
                    Err(e) => fail("refused", &e.to_string()),
                }
            })
            .await,
        )
    }

    pub async fn propose(&self, _: &Write, input: api::Targeted) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let mut payload = input.payload;
        // `graph.edit`'s proposal form: the edit, planned over the replica
        // alone (a proposal never joins this device's queue) into the
        // change proposed under the fixed fields the dispatcher set.
        if let Some(edit) = payload.remove("edit") {
            if payload.contains_key("change") {
                return Err(OpError::invalid_argument(
                    "/change",
                    "a proposal carries a change or an edit, not both",
                ));
            }
            let edit = api::GraphEditVm::strict(&edit)
                .map_err(|detail| OpError::invalid_argument("/edit", detail))?;
            if entry_node(&edit) || of_a_file(&edit) {
                return reply(fail("invalid_change", ENTRY_NODE_ELSEWHERE));
            }
            let planning = source.clone();
            let programs = self.programs(&input.target.server);
            let (planned, stands) = tokio::task::spawn_blocking(move || {
                let graph = crate::ui::Graph::new(planning.replica.as_ref(), &planning.database)
                    .taking_programs(programs(&planning.database));
                let mut mint = || ulid::Ulid::new().to_string();
                let nothing = crate::ui::Overlay::empty();
                let planned = crate::ui::plan(&graph, &nothing, &edit, &|_| None, &mut mint);
                let stands = match &planned {
                    Err(sentence) if sentence == STANDS => standing(&graph, &nothing, &edit),
                    _ => None,
                };
                (planned, stands)
            })
            .await
            .map_err(|e| {
                OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string())
            })?;
            match planned {
                Ok(planned) => {
                    payload.insert("change".to_owned(), planned.change.payload());
                }
                // Nothing to propose, and no refusal: as `graph.edit` answers it.
                Err(sentence) if stands.is_some() => {
                    return Ok(json!({"ok": true, "kept": false, "sentence": sentence,
                        "created_node": stands}));
                }
                Err(sentence) => return reply(fail("invalid_change", &sentence)),
            }
        }
        let proposal = match proposal::parse(&Value::Object(payload), normalise) {
            Ok(p) => p,
            Err(r) => return reply(fail(r.code(), "payload")),
        };
        if Self::marks(&source, &lifecycle, &proposal.change, false).await {
            return reply(fail("forbidden", MARK_ELSEWHERE));
        }
        if let Some(why) = Self::takes_a_name(&source, proposal.change.ops()).await {
            return reply(fail("forbidden", why));
        }
        reply(
            blocking(&source, &lifecycle, move |client, lifecycle| {
                applied(lifecycle, client.propose(&proposal))
            })
            .await,
        )
    }

    pub async fn decide(&self, _: &Decide, local: bool, input: api::Targeted) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let decision = match proposal::parse_decide(&Value::Object(input.payload)) {
            Ok(d) => d,
            Err(r) => return reply(fail(r.code(), "payload")),
        };
        // An approval is the person's act, and the server cannot tell a program
        // that gives it on this device from them.
        let looked_at = !self.at_the_window(local) && decision.verdict == Verdict::Approve;
        let looking = source.clone();
        reply(
            blocking(&source, &lifecycle, move |client, lifecycle| {
                if looked_at {
                    match proposed_ops(&client, &decision) {
                        Ok(ops) => {
                            if let Some(why) = written::would_take_a_name(&looking, &ops) {
                                return fail("forbidden", why);
                            }
                        }
                        Err(refusal) => return refusal,
                    }
                }
                applied(lifecycle, client.decide(&decision))
            })
            .await,
        )
    }

    pub async fn proposal(&self, _: &Read, input: api::ProposalRead) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let id = input.proposal_id;
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                proposal_answer(&client, &id)
            })
            .await,
        )
    }

    pub async fn proposals(&self, _: &Read, input: api::Proposals) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let after = input.after;
        let limit = input.limit;
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                match client.proposals(after.as_deref(), limit) {
                    Ok(page) => json!({"ok": true, "page": page}),
                    Err(GraphClientError::Refused(r)) => fail(r.code(), "params"),
                    Err(e) => fail("refused", &e.to_string()),
                }
            })
            .await,
        )
    }

    /// `graph.outline` (117.5): one page from the server, online only.
    pub async fn outline(&self, _: &Read, input: api::Outline) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let api::Outline {
            collection,
            depth,
            after,
            limit,
            ..
        } = input;
        // Outside the read's bounds: refused at once, before any wait.
        if let Err(refusal) =
            walk::outline_params(None, collection.as_deref(), depth, after.as_deref(), limit)
        {
            return reply(fail(refusal.code(), "params"));
        }
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                walked(client.outline(collection.as_deref(), depth, after.as_deref(), limit))
            })
            .await,
        )
    }

    /// `graph.neighbours` (117.5): one page from the server, online only;
    /// exactly one of `node` and `tag` names the subject.
    pub async fn neighbours(&self, _: &Read, input: api::Neighbours) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let api::Neighbours {
            node,
            tag,
            direction,
            types,
            after,
            limit,
            ..
        } = input;
        if node.is_some() == tag.is_some() {
            return reply(fail("invalid_change", "one of node and tag"));
        }
        let direction = match direction {
            api::Direction::In => walk::Direction::In,
            api::Direction::Out => walk::Direction::Out,
            api::Direction::Both => walk::Direction::Both,
        };
        let subject = match (&node, &tag) {
            (Some(node), _) => walk::Subject::Node(node),
            (None, Some(tag)) => walk::Subject::Tag(tag),
            (None, None) => return reply(fail("invalid_change", "one of node and tag")),
        };
        if let Err(refusal) =
            walk::neighbours_params(None, subject, direction, &types, after.as_deref(), limit)
        {
            return reply(fail(refusal.code(), "params"));
        }
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                let subject = match (&node, &tag) {
                    (Some(node), _) => walk::Subject::Node(node),
                    (None, Some(tag)) => walk::Subject::Tag(tag),
                    (None, None) => return fail("invalid_change", "one of node and tag"),
                };
                walked(client.neighbours(subject, direction, &types, after.as_deref(), limit))
            })
            .await,
        )
    }

    pub async fn acknowledge(&self, _: &Decide, input: api::Acknowledge) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let target = match Target::new(&input.event_id, &input.delta_digest) {
            Ok(t) => t,
            Err(r) => return reply(fail(r.code(), "target")),
        };
        reply(
            blocking(&source, &lifecycle, move |client, lifecycle| {
                applied(lifecycle, client.acknowledge(&target))
            })
            .await,
        )
    }

    pub async fn preview_reversal(&self, _: &Read, input: api::EventId) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let id = input.event_id;
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                match client.preview_reversal(&id) {
                    Ok(preview) => json!({"ok": true, "preview": preview}),
                    Err(e) => fail("refused", &e.to_string()),
                }
            })
            .await,
        )
    }

    pub async fn reverse(&self, _: &Decide, local: bool, input: api::Reverse) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let id = input.event_id;
        let approval_id = input.approval_id;
        let window = self.at_the_window(local);
        reply(
            blocking(&source, &lifecycle, move |client, lifecycle| {
                let preview = match client.preview_reversal(&id) {
                    Ok(p) => p,
                    Err(e) => return fail("refused", &e.to_string()),
                };
                let ready = match preview.outcome {
                    PreviewOutcome::Ready => true,
                    PreviewOutcome::ApprovalRequired => approval_id.is_some(),
                    PreviewOutcome::Conflict | PreviewOutcome::Rejected => false,
                };
                // Taking back the change that gave a name takes the name away.
                let takes =
                    |plan: &Plan| !window && plan.ops.iter().any(written::plans_to_take_a_name);
                match preview.plan.as_ref().filter(|_| ready) {
                    Some(plan) if takes(plan) => fail("forbidden", NAMES_STAY),
                    Some(plan) => match Reverse::of(plan, approval_id, None) {
                        Ok(reverse) => applied(lifecycle, client.reverse(&reverse)),
                        Err(r) => fail(r.code(), "reverse"),
                    },
                    None if preview.outcome == PreviewOutcome::ApprovalRequired => {
                        json!({"ok": false, "error": "approval_required", "preview": preview})
                    }
                    None => json!({"ok": false, "error": "not_ready", "preview": preview}),
                }
            })
            .await,
        )
    }

    /// The binding of `target`'s domain and its replica, nothing beside
    /// them: the journey's reads open no fence and wait for no link
    /// (INV-18); only `graph.view_node` reads this device's queue, and only
    /// when its file exists. A domain not bound here is not found, in the
    /// wire's own words.
    fn bound(&self, target: &api::Target) -> Result<(&DomainBinding, Source), OpError> {
        let binding = self
            .inner
            .domains
            .iter()
            .find(|d| d.database == target.domain && d.server == target.server)
            .ok_or_else(unknown_domain)?;
        let source = binding.source.clone()?;
        Ok((binding, source))
    }

    /// Whether a domain of `server` takes the address of a place in a program:
    /// a file is read for it, so it is asked where the edit is planned.
    fn programs(&self, server: &str) -> impl Fn(&str) -> bool + Send + 'static {
        let (takes, server) = (self.inner.programs.get().cloned(), server.to_owned());
        move |domain| takes.as_ref().is_some_and(|takes| takes(&server, domain))
    }

    /// Use only the bound remote port. No queue, projection, flush or
    /// local fallback. Keep all failures indistinguishable at this boundary.
    async fn context_call(
        &self,
        target: api::Target,
        call: impl FnOnce(&Source) -> Option<Value> + Send + 'static,
    ) -> Reply {
        let (_, source) = self.bound(&target).map_err(|_| context_unavailable())?;
        if source.database != target.domain {
            return Err(context_unavailable());
        }
        tokio::task::spawn_blocking(move || call(&source))
            .await
            .map_err(|_| context_unavailable())?
            .ok_or_else(context_unavailable)
    }

    pub async fn context_map(&self, _: &Read, input: api::ContextMapInput) -> Reply {
        self.context_call(input.target.clone(), move |source| {
            context_page(source, &input.execution_id, |row| {
                serde_json::to_value(context::map(&input, row)?).ok()
            })
        })
        .await
    }

    pub async fn context_query(&self, _: &Read, input: api::ContextQueryInput) -> Reply {
        self.context_call(input.target.clone(), move |source| {
            context_page(source, &input.execution_id, |row| {
                serde_json::to_value(context::query(&input, row)?).ok()
            })
        })
        .await
    }

    pub async fn context_check(&self, _: &Read, input: api::ContextCheckInput) -> Reply {
        self.context_call(input.target, move |source| {
            check_context(source, &input.execution_id, &input.revision)
        })
        .await
    }

    /// `graph.river` (RJ/AD-3): one frame of the river map from the
    /// domain's replica, offline too.
    pub async fn river(&self, _: &Read, input: api::River) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        let limits = api::RIVER_LIMITS;
        if input
            .sort
            .as_deref()
            .is_some_and(|s| !crate::river::sort_ok(s))
        {
            return Err(OpError::invalid_argument(
                "/sort",
                "order, title, date or a property key",
            ));
        }
        if !(1..=limits.max_stones).contains(&input.budget) {
            return Err(OpError::invalid_argument(
                "/budget",
                format!("1 to {}", limits.max_stones),
            ));
        }
        if input
            .rows_per_stone
            .is_some_and(|rows| !(1..=limits.max_rows).contains(&rows))
        {
            return Err(OpError::invalid_argument(
                "/rows_per_stone",
                format!("1 to {}", limits.max_rows),
            ));
        }
        if input
            .page_size
            .is_some_and(|size| !(1..=crate::river::JOURNEY_MAX_PAGE).contains(&size))
        {
            return Err(OpError::invalid_argument(
                "/page_size",
                format!("1 to {}", crate::river::JOURNEY_MAX_PAGE),
            ));
        }
        let frame = tokio::task::spawn_blocking(move || crate::river::frame(&source, &input))
            .await
            .map_err(|e| {
                OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string())
            })?
            .map_err(river_error)?;
        serde_json::to_value(frame)
            .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
    }

    /// `graph.find` (RJ/AD-3): one page of a search, or of a collection's
    /// members, from the domain's replica, offline too.
    pub async fn find(&self, _: &Read, input: api::Find) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        let parsed = crate::find::parse(&input)?;
        let page = tokio::task::spawn_blocking(move || crate::find::find(&source, &parsed))
            .await
            .map_err(|e| {
                OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string())
            })?
            .map_err(river_error)?;
        serde_json::to_value(page)
            .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
    }

    /// `graph.search` (JS/AD-1): what says or means some words in one
    /// domain, ranked by this device's index, or by names and properties
    /// alone where it keeps none. A person (`local`) has a place of their own
    /// among the searches that run; a call let go of ends its search.
    pub async fn search(&self, _: &Read, local: bool, input: api::Search) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        crate::search::asked(source, input, self.inner.search.clone(), local).await
    }

    /// `graph.cypher` (JS/AD-4): one query that only reads, over the
    /// domain's replica, offline too. A person (`local`) has a place of their
    /// own among the queries that run; a call let go of ends its query.
    pub async fn cypher(&self, _: &Read, local: bool, input: api::Cypher) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        crate::cypher::asked(source, input, self.inner.search.clone(), local).await
    }

    /// `graph.vocabulary` (JS/AD-6): the names a query can use here.
    pub async fn vocabulary(&self, _: &Read, input: api::Vocabulary) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        reading(move || crate::vocabulary::vocabulary(&source)).await
    }

    /// `graph.level`: one node at the level named, with its members, from
    /// the domain's replica; a file's text through the files module's rules,
    /// and a live module as it is now.
    pub async fn level(&self, _: &Read, input: api::Level) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        let inner = Arc::clone(&self.inner);
        reading(move || {
            let live = inner.live.get_or_init(api::live::Live::default);
            crate::level::level(&source, &input, inner.texts.as_deref(), Some(live))
        })
        .await
    }

    /// `graph.notes`: what the map says of a folder's Markdown files, from the
    /// domain's replica and with this device's edits waiting to sync.
    pub async fn notes(&self, _: &Read, input: api::Notes) -> Reply {
        let (binding, source) = self.bound(&input.target)?;
        if input.limit == 0 || input.limit > crate::ui::notes::MOST {
            return Err(OpError::invalid_argument("/limit", "1 to 2000"));
        }
        let (state, server) = (self.inner.config.state.clone(), binding.server.clone());
        reading(move || {
            crate::ui::notes::notes(&source, &state, &server, &input).map_err(river_error)
        })
        .await
    }

    /// `graph.rules`: what the rules of one place say, from the domain's replica
    /// with this device's waiting edits.
    pub async fn rules(&self, _: &Read, input: api::Rules) -> Reply {
        let (binding, source) = self.bound(&input.target)?;
        let (state, server) = (self.inner.config.state.clone(), binding.server.clone());
        let texts = self.inner.texts.clone();
        reading(move || {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            let overlay = crate::river::overlay(&graph, &source, &state, &server);
            let read = crate::ui::rules::read(&graph, &overlay, &input.node);
            let mut rules = read.map_err(|sentence| {
                if sentence == crate::ui::NO_NODE {
                    unknown_domain()
                } else {
                    OpError::new(ErrorCode::Unavailable, "graph_unavailable", sentence)
                }
            })?;
            if let Some(file) = rules.file.take_if(|_| input.copy) {
                let text = match &texts {
                    Some(texts) => {
                        texts.text(&server, &source.database, &file.entry_id, MOST_WORDS)
                    }
                    None => api::EntryText::Unreadable("no files are open here".to_owned()),
                };
                rules.file = Some(crate::ui::rules::copied(file, text));
            }
            Ok(rules)
        })
        .await
    }

    /// `graph.export` (D-96): a collection as an OKF 0.3 bundle in a folder of this
    /// computer. To everyone but the person at keeper's own window, the command
    /// line among them, there is no such operation. It answers after a moment how
    /// far it is, and goes on whether it is asked again or not.
    pub async fn export(&self, _: &Decide, local: bool, input: api::Export) -> Reply {
        use crate::ui::export::{self, Asked, Run};
        let okf = self.inner.okf.get().filter(|_| self.at_the_window(local));
        let okf = okf.ok_or_else(unknown_operation)?;
        let (id, run) = match input.run {
            Some(id) => {
                let run = export::asked_again(&id)
                    .ok_or_else(|| OpError::new(ErrorCode::NotFound, "unknown_run", EXPORT_GONE))?;
                (id, run)
            }
            None => {
                let (binding, source) = self.bound(&input.target)?;
                let server = binding.server.clone();
                let kinds = self.inner.editor.get();
                let asked = Asked {
                    kind: kinds.and_then(|kinds| kinds(&server, &source.database)),
                    source,
                    server,
                    state: self.inner.config.state.clone(),
                    collection: input.collection,
                    private: input.private,
                    look: input.look,
                    documents: self.inner.documents,
                    files: self.inner.texts.clone(),
                    okf: Arc::clone(okf),
                };
                let folder = input.folder.clone();
                let looked = tokio::task::spawn_blocking(move || {
                    export::admit(&asked, &folder).map(|chosen| (asked, chosen))
                });
                let looked = looked.await.map_err(|error| {
                    OpError::new(ErrorCode::Internal, "internal", error.to_string())
                })?;
                let (asked, chosen) = match looked {
                    Ok(started) => started,
                    Err(sentence) => {
                        return answered(api::GraphExportVm {
                            sentence,
                            folder: input.folder,
                            ..api::GraphExportVm::default()
                        })
                    }
                };
                let run = Arc::new(Run::of(chosen.path.clone(), input.look));
                let Some(id) = export::under_way(Arc::clone(&run)) else {
                    return answered(api::GraphExportVm {
                        sentence: export::AT_WORK.to_owned(),
                        folder: input.folder,
                        ..api::GraphExportVm::default()
                    });
                };
                let own = Arc::clone(&run);
                tokio::spawn(async move {
                    let at_work = Arc::clone(&own);
                    let work = move || export::export(&asked, &chosen, &at_work);
                    let done = tokio::task::spawn_blocking(work).await;
                    own.end(done.unwrap_or_else(|_| {
                        own.stopped("something in keeper went wrong", Vec::new())
                    }));
                });
                (id, run)
            }
        };
        let ended = run.ended.notified();
        tokio::pin!(ended);
        ended.as_mut().enable();
        if run.answer().is_none() {
            let _ = tokio::time::timeout(EXPORT_TELLS, ended).await;
        }
        match run.answer() {
            Some(done) => {
                export::told(&id);
                answered(done)
            }
            None => answered(run.now(&id)),
        }
    }

    /// `graph.watch` (RJ/AD-3, KD/AD-9): a tick after each commit that
    /// changes the domain's graph rows, from its replica; a domain not
    /// bound here is the stream's one answer.
    pub fn watch(
        &self,
        _: &Read,
        input: api::Watch,
    ) -> keeper_runtime_api::BoxStream<'static, Reply> {
        match self.bound(&input.target) {
            Ok((_, source)) => crate::watch::watch(source),
            Err(error) => keeper_runtime_api::stream_error(error),
        }
    }

    /// `graph.edit` (RJ/AD-3): plan a person's edit over the domain's
    /// replica and this device's waiting edits, and keep it in the queue in
    /// one step with the withdrawal of the never-sent edits it joins (their
    /// operations are in it), offline too. A wire caller (`local` false)
    /// joins none: its edit of a node with one waiting is refused
    /// ([`WAITING_HERE`]). A plan refused, or an edit not kept, answers
    /// `ok: false` with the sentence of why.
    ///
    /// While the domain's link is up the edit is sent at once and its outcome
    /// is the answer: accepted, its rows are on this device when this
    /// answers; refused by the server, `ok: false` with the reason. Offline
    /// it waits in the queue, which [`Sender::run`] empties later.
    ///
    /// `archive_tree` may be more than one change: each is kept and sent like
    /// one edit, until the node itself is archived.
    pub async fn edit(&self, _: &Write, local: bool, input: api::Edit) -> Reply {
        if entry_node(&input.edit) || (!local && of_a_file(&input.edit)) {
            return edit_answer(refused_edit(ENTRY_NODE_ELSEWHERE.to_owned()));
        }
        let whole = matches!(input.edit, api::GraphEditVm::ArchiveTree { .. });
        // The drive took it a moment ago; its rows may still be on their way.
        let (_, source) = self.bound(&input.target)?;
        let asked = Asked::Edit(input.edit.clone());
        if filing(&asked).is_some() {
            self.send_first(&input.target, &source).await;
        }
        let arrived = |source: &Source| {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            match &input.edit {
                api::GraphEditVm::AddEntry { entry_id, .. } => graph.has_entry(entry_id),
                api::GraphEditVm::HoldEntry { node_id } => !graph.is_held_where_it_lies(node_id),
                api::GraphEditVm::FileEntry {
                    entry_id,
                    folder: Some(folder),
                    ..
                } => graph.lies_in(entry_id, folder),
                api::GraphEditVm::UnfileEntry {
                    entry_id,
                    folder,
                    filed,
                } => {
                    graph.lies_in(entry_id, folder)
                        && filed.as_ref().is_none_or(|filed| graph.knows(&filed.made))
                }
                api::GraphEditVm::ArchiveTree { node_id } => !graph.folder_is_live(node_id),
                _ => true,
            }
        };
        let started = Instant::now();
        while source.replica.state().link == LinkState::Connected
            && !arrived(&source)
            && started.elapsed() < ROWS_WITHIN
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // A server that takes no write of a node whose folder is gone, its
        // archive included, refuses the first change: the folders are let go
        // of then, once, and the archive is asked for again.
        let mut freed = false;
        // What the drive holds of an item being filed, read before anything is
        // kept: it may come from the server, and no edit waits for that.
        let item = match filing(&asked) {
            None => None,
            Some(entry) => Some(self.item(&input.target, &source, entry).await?),
        };
        let mut attempts = 0;
        loop {
            let once = self.edit_once(local, &input.target, &asked, false, item.clone());
            let answer = match once.await? {
                Edited::Kept { last: false, .. } if whole => continue,
                Edited::Kept {
                    mut answer,
                    settled,
                    ..
                } => {
                    if item.is_some() && answer.kept && !settled {
                        answer.note = Some(match answer.note {
                            Some(note) => format!("{MAP_FOLLOWS} {note}"),
                            None => MAP_FOLLOWS.to_owned(),
                        });
                    }
                    *answer
                }
                Edited::Refused {
                    overtaken: true, ..
                } if item.is_some() && attempts + 1 < FILING_ATTEMPTS => {
                    attempts += 1;
                    source.replica.sync_now();
                    tokio::time::sleep(OVERTAKEN_FOR).await;
                    continue;
                }
                Edited::Refused {
                    sentence,
                    by_server,
                    ..
                } => {
                    if whole && by_server && !freed {
                        freed = true;
                        if self.free_folders(local, &input.target, &asked).await? {
                            continue;
                        }
                    }
                    refused_edit(sentence)
                }
            };
            return edit_answer(answer);
        }
    }

    /// `graph.edit_version` (D-90): what a person says of a version of a file or
    /// of a file made from another, planned, kept and sent as
    /// [`GraphFacade::edit`] does an edit. Where another device was first a name is
    /// refused and asked for again by the person: they see what stands there now,
    /// and no name of the other is lost. A variant's tie is planned again.
    pub async fn edit_version(&self, _: &Write, local: bool, input: api::EditVersion) -> Reply {
        let variant = matches!(input.edit, api::GraphVersionEditVm::Variant { .. });
        if variant && !local {
            return edit_answer(refused_edit(ENTRY_NODE_ELSEWHERE.to_owned()));
        }
        let (_, source) = self.bound(&input.target)?;
        // The drive took it a moment ago; its rows may still be on their way.
        let arrived = || {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            match &input.edit {
                api::GraphVersionEditVm::Name {
                    entry_id, revision, ..
                } => graph.entry_reached(entry_id, revision),
                api::GraphVersionEditVm::Variant { entry_id, .. } => graph.has_entry(entry_id),
            }
        };
        let started = Instant::now();
        while source.replica.state().link == LinkState::Connected
            && !arrived()
            && started.elapsed() < ROWS_WITHIN
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let asked = Asked::Version(input.edit);
        let mut attempts = 0;
        loop {
            let once = self.edit_once(local, &input.target, &asked, false, None);
            return edit_answer(match once.await? {
                Edited::Kept { answer, .. } => *answer,
                Edited::Refused {
                    overtaken: true,
                    by_server,
                    sentence,
                } => {
                    // What stands there now, before anything is asked again.
                    source.replica.sync_now();
                    tokio::time::sleep(OVERTAKEN_FOR).await;
                    attempts += 1;
                    // The file is copied already, and the drive's import may have made its
                    // node a moment before: that node is tied, as a filing goes on.
                    if variant && attempts < FILING_ATTEMPTS {
                        continue;
                    }
                    refused_edit(match by_server && !variant {
                        true => crate::ui::version_edits::NAMES_MOVED.to_owned(),
                        false => sentence,
                    })
                }
                Edited::Refused { sentence, .. } => refused_edit(sentence),
            });
        }
    }

    /// Send what waits for the domain, while its link is up, and give it time
    /// to arrive: a filing planned over an edit not sent yet would hold it, and
    /// where another device was first both would be refused together, the
    /// person's earlier word with them.
    async fn send_first(&self, target: &api::Target, source: &Source) {
        let state = self.inner.config.state.clone();
        if source.replica.state().link != LinkState::Connected
            || !crate::ui::queue_file(&state, &source.database).exists()
        {
            return;
        }
        let Ok(Opened { lifecycle, .. }) = self.open(target) else {
            return;
        };
        let (looking, server) = (source.clone(), target.server.clone());
        let waiting = tokio::task::spawn_blocking(move || {
            let graph = crate::ui::Graph::new(looking.replica.as_ref(), &looking.database);
            crate::river::overlay(&graph, &looking, &state, &server).learned()
        })
        .await
        .unwrap_or_default();
        if waiting.is_empty() {
            return;
        }
        let sending = {
            let (lifecycle, source) = (Arc::clone(&lifecycle), source.clone());
            tokio::spawn(async move { send_all(&lifecycle, &source).await })
        };
        let _ = tokio::time::timeout(ANSWER_WITHIN, sending).await;
        source.replica.sync_now();
        let accepted: Vec<String> = lifecycle
            .with_queue(|q| q.intents())
            .unwrap_or_default()
            .into_iter()
            .filter(|intent| intent.state == State::Accepted)
            .map(|intent| intent.request_id)
            .collect();
        let started = Instant::now();
        let arrived = || {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            waiting
                .iter()
                .filter(|(request, _)| accepted.contains(request))
                .all(|(_, remembered)| graph.holds(&remembered.moves))
        };
        while !arrived() && started.elapsed() < ROWS_WITHIN {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// What the drive holds of `entry`, through the files module's rules.
    async fn item(
        &self,
        target: &api::Target,
        source: &Source,
        entry: &str,
    ) -> Result<crate::ui::Item, OpError> {
        let (texts, source) = (self.inner.texts.clone(), source.clone());
        let (server, entry) = (target.server.clone(), entry.to_owned());
        tokio::task::spawn_blocking(move || {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            let read = |entry: &str| match &texts {
                Some(texts) => texts.text(&server, &source.database, entry, MOST_WORDS),
                None => api::EntryText::Unreadable("no reader here".to_owned()),
            };
            graph.item(&entry, &read)
        })
        .await
        .map_err(|e| OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string()))
    }

    /// Let the collections of an `archive_tree` go of the folders the drive no
    /// longer has: whether any did, all of them accepted.
    async fn free_folders(
        &self,
        local: bool,
        target: &api::Target,
        asked: &Asked,
    ) -> Result<bool, OpError> {
        let mut any = false;
        loop {
            match self.edit_once(local, target, asked, true, None).await? {
                Edited::Kept { answer, .. } if !answer.kept => return Ok(any),
                Edited::Kept { settled: true, .. } => any = true,
                _ => return Ok(false),
            }
        }
    }

    async fn edit_once(
        &self,
        local: bool,
        target: &api::Target,
        asked: &Asked,
        freeing: bool,
        item: Option<crate::ui::Item>,
    ) -> Result<Edited, OpError> {
        let (binding, source) = self.bound(target)?;
        let keeping = KEEPING.lock().await;
        let state = self.inner.config.state.clone();
        let server = binding.server.clone();
        let edit = asked.clone();
        let refused = |sentence: &str| {
            Ok(Edited::Refused {
                sentence: sentence.to_owned(),
                by_server: false,
                overtaken: sentence == crate::ui::SENDING,
            })
        };
        let planning = source.clone();
        let documents = self.inner.documents;
        // Who sits at keeper's own window, and no other caller, may have the
        // note they begin there marked as theirs.
        let window = self.inner.editor.get().filter(|_| local).cloned();
        let programs = self.programs(&server);
        let editing = window.is_some();
        if editing {
            self.saved_again(target, asked);
        }
        let (planned, stands, link) = tokio::task::spawn_blocking(move || {
            let person = window
                .and_then(|kinds| written::person(&planning, kinds(&server, &planning.database)));
            let graph = crate::ui::Graph::new(planning.replica.as_ref(), &planning.database)
                .reading(documents)
                .by(person)
                .with_item(item)
                .taking_programs(programs(&planning.database))
                .freeing(freeing);
            let overlay = crate::river::overlay(&graph, &planning, &state, &server);
            let mut mint = || ulid::Ulid::new().to_string();
            let planned = match &edit {
                Asked::Edit(edit) => crate::ui::plan(&graph, &overlay, edit, &|_| None, &mut mint),
                Asked::Tie(tie) => crate::ui::plan_tie(&graph, &overlay, tie, &mut mint),
                Asked::HandIn(asked) => crate::ui::plan_hand_in(&graph, &overlay, asked, &mut mint),
                Asked::Version(edit) => crate::ui::plan_version(&graph, &overlay, edit, &mut mint),
            };
            let stands = match (&planned, &edit) {
                (Err(sentence), Asked::Edit(edit)) if sentence == STANDS => {
                    standing(&graph, &overlay, edit)
                }
                _ => None,
            };
            (planned, stands, planning.replica.state().link)
        })
        .await
        .map_err(|e| OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string()))?;
        let planned = match planned {
            Ok(planned) => planned,
            // The graph is right already: nothing to keep, and no refusal.
            Err(sentence)
                if sentence == crate::ui::UNCHANGED
                    || sentence == crate::ui::rules::AS_THEY_ARE
                    || stands.is_some() =>
            {
                let answer = EditAnswer {
                    ok: true,
                    sentence,
                    created_node: stands,
                    ..refused_edit(String::new())
                };
                return Ok(Edited::Kept {
                    answer: Box::new(answer),
                    last: true,
                    settled: false,
                });
            }
            Err(sentence) => return refused(&sentence),
        };
        if !local && !planned.replaces.is_empty() {
            return refused(WAITING_HERE);
        }
        // The tie of a hand-in takes no edit of the person's along: refused, it
        // would be gone with it, and nobody is there to be told.
        if matches!(asked, Asked::HandIn(_)) && !planned.replaces.is_empty() {
            return refused(crate::ui::SENDING);
        }
        if !editing {
            let (looking, ops) = (source.clone(), planned.change.ops().to_vec());
            let marked =
                tokio::task::spawn_blocking(move || written::would_mark(&looking, &ops)).await;
            if !marked.is_ok_and(|nodes| nodes.is_empty()) {
                return refused(MARK_ELSEWHERE);
            }
            if let Some(why) = Self::takes_a_name(&source, planned.change.ops()).await {
                return refused(why);
            }
        }
        // Filing and its undo have no word in the mark, whoever asks: only a note
        // begun here, still on its way with it, may be in their change.
        if filing(asked).is_some() {
            let Opened { lifecycle, .. } = match self.open(target) {
                Ok(opened) => opened,
                Err(error) => return Err(reply(error).err().unwrap_or_else(unknown_domain)),
            };
            if Self::marks(&source, &lifecycle, &planned.change, true).await {
                return refused(MARK_ELSEWHERE);
            }
        }
        // Keeping it would lock every edit waiting here (a credential fence).
        if link == LinkState::Refused {
            return refused(crate::ui::REFUSED_DEVICE);
        }
        let kept = self.keep(target, &source, &planned).await;
        drop(keeping);
        if let Err(OpError { reason, .. }) = &kept {
            if reason == "moved" {
                return refused(crate::ui::SENDING);
            }
        }
        if planned.takes_back && kept.is_ok() {
            let answer = EditAnswer {
                ok: true,
                sentence: crate::ui::TAKEN_BACK.to_owned(),
                note: planned.note,
                unread: planned.unread.then_some(true),
                filed: planned.filed,
                ..refused_edit(String::new())
            };
            return Ok(Edited::Kept {
                answer: Box::new(answer),
                last: true,
                settled: false,
            });
        }
        let vm = crate::ui::kept(&kept, &planned);
        let mut answer = EditAnswer {
            ok: vm.kept,
            kept: vm.kept,
            request_id: vm.request_id,
            sentence: vm.sentence,
            created_node: vm.created_node,
            note: planned.note.clone(),
            unread: planned.unread.then_some(true),
            filed: planned.filed.clone().filter(|_| vm.kept),
        };
        let mut settled = false;
        if let (true, Some(request_id)) = (answer.kept, &answer.request_id) {
            match self
                .settle(target, &source, request_id, &planned.moves)
                .await
            {
                Some((State::Accepted | State::Proposed, sentence)) => {
                    settled = true;
                    answer.sentence = sentence;
                }
                Some((state, sentence)) => {
                    // An edit it had joined is gone with it: never without a word.
                    let alone = planned.replaces.is_empty();
                    let sentence = if alone || filing(asked).is_none() {
                        sentence
                    } else {
                        format!("{sentence} {WENT_WITH_IT}")
                    };
                    return Ok(Edited::Refused {
                        sentence,
                        by_server: true,
                        overtaken: alone && state == State::Conflict,
                    });
                }
                None => {}
            }
        }
        let last = match asked {
            Asked::Edit(api::GraphEditVm::ArchiveTree { node_id }) => planned
                .change
                .ops()
                .iter()
                .any(|op| matches!(op, ChangeOp::ArchiveNode { id, .. } if id == node_id)),
            _ => true,
        };
        if !answer.ok {
            return refused(&answer.sentence);
        }
        Ok(Edited::Kept {
            answer: Box::new(answer),
            last,
            settled,
        })
    }

    /// Tie two things (D-69), kept and sent as [`GraphFacade::edit`] keeps an edit, and
    /// whether it was the server that refused: then the same asked again is refused
    /// again. What is tied already is no refusal.
    ///
    /// # Errors
    /// The domain is not bound here, or its queue cannot be used.
    pub async fn tie(
        &self,
        _: &Decide,
        target: &api::Target,
        tie: Tie,
    ) -> Result<(EditAnswer, bool), OpError> {
        self.tied(target, tie).await
    }

    pub(crate) async fn tied(
        &self,
        target: &api::Target,
        tie: Tie,
    ) -> Result<(EditAnswer, bool), OpError> {
        let tied = Asked::Tie(tie);
        let once = self.edit_once(true, target, &tied, false, None);
        Ok(match once.await? {
            Edited::Kept { answer, .. } => (*answer, false),
            Edited::Refused {
                sentence,
                by_server,
                ..
            } => (refused_edit(sentence), by_server),
        })
    }

    /// Take the relation `edge` away.
    ///
    /// # Errors
    /// As [`GraphFacade::tie`].
    pub async fn untie(
        &self,
        _: &Decide,
        target: &api::Target,
        edge: String,
    ) -> Result<EditAnswer, OpError> {
        let edit = api::GraphEditVm::ArchiveConnection { edge_id: edge };
        self.decided(target, Asked::Edit(edit)).await
    }

    /// Place the file `entry` a person had made on the map, with what `text` says of it.
    ///
    /// # Errors
    /// As [`GraphFacade::tie`].
    pub async fn place(
        &self,
        _: &Decide,
        target: &api::Target,
        entry: &str,
        text: String,
    ) -> Result<EditAnswer, OpError> {
        let (_, source) = self.bound(target)?;
        let started = Instant::now();
        // The drive took it a moment ago; its rows may still be on their way.
        while source.replica.state().link == LinkState::Connected
            && !crate::ui::Graph::new(source.replica.as_ref(), &source.database).has_entry(entry)
            && started.elapsed() < ROWS_WITHIN
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Its text is a template's and no person's words yet: it takes no mark (D-59).
        let edit = api::GraphEditVm::AddEntry {
            entry_id: entry.to_owned(),
            text: Some(text),
            target: None,
            written: None,
            said: None,
        };
        self.decided(target, Asked::Edit(edit)).await
    }

    pub(crate) async fn decided(
        &self,
        target: &api::Target,
        asked: Asked,
    ) -> Result<EditAnswer, OpError> {
        let once = self.edit_once(true, target, &asked, false, None);
        Ok(match once.await? {
            Edited::Kept { answer, .. } => *answer,
            Edited::Refused { sentence, .. } => refused_edit(sentence),
        })
    }

    /// `read` over `target`'s rows on this device and its waiting edits.
    ///
    /// # Errors
    /// The domain is not bound here, or why its rows or its queue could not be read.
    pub fn over<T>(
        &self,
        target: &api::Target,
        read: impl FnOnce(&crate::ui::Graph<'_>, &crate::ui::Overlay) -> Result<T, String>,
    ) -> Result<T, String> {
        let (binding, source) = self.bound(target).map_err(|error| error.detail)?;
        let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
        let state = &self.inner.config.state;
        let overlay = crate::river::overlay(&graph, &source, state, &binding.server);
        if let Some(sentence) = &overlay.unreadable {
            return Err(sentence.clone());
        }
        read(&graph, &overlay)
    }

    /// Keeper's editor saved a document whose marked node may still be on its
    /// way: what it wrote last is what the file is held to
    /// ([`written`](crate::written)).
    fn saved_again(&self, target: &api::Target, asked: &Asked) {
        let Asked::Edit(api::GraphEditVm::SyncDocument {
            node_id,
            before,
            text,
        }) = asked
        else {
            return;
        };
        if !crate::ui::queue_file(&self.inner.config.state, &target.domain).exists() {
            return;
        }
        let (from, to) = (crate::ui::content_of(before), crate::ui::content_of(text));
        if let Ok(Opened { lifecycle, .. }) = self.open(target) {
            let _ = lifecycle.with_queue(|q| q.written_again(node_id, &from, &to));
        }
    }

    /// Keep `planned` in `target`'s queue in one step with the withdrawal
    /// of the edits it replaces: `graph.enqueue`'s answer, or why not (a
    /// replaced edit the send driver took meanwhile is reason `moved`).
    /// One that takes them back only withdraws them.
    async fn keep(
        &self,
        target: &api::Target,
        source: &Source,
        planned: &crate::ui::Planned,
    ) -> Reply {
        let Opened { lifecycle, .. } = match self.open(target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        if let Some(error) = signals(&lifecycle, source, None).await {
            return reply(error);
        }
        let prepared = match GraphClient::new(source.clone()).mint(&planned.change) {
            Ok(prepared) => prepared,
            Err(refusal) => return reply(fail(refusal.code(), "payload")),
        };
        let replaces: Vec<&str> = planned
            .replaces
            .iter()
            .map(|joined| joined.request_id.as_str())
            .collect();
        let written = planned.written.as_slice();
        match lifecycle.with_queue(|q| {
            if planned.takes_back {
                // A marked node among them was never sent: the next look at what was written finds no
                // such node and forgets it.
                q.withdraw(&replaces, now_ms())
            } else {
                q.enqueue_written(&prepared, &replaces, written, now_ms())
            }
        }) {
            Ok(()) if planned.takes_back => Ok(json!({"ok": true})),
            Ok(()) => Ok(
                json!({"ok": true, "request_id": prepared.request().request_id,
                                "state": State::Queued.as_str()}),
            ),
            Err(LifecycleError::Queue(QueueError::Moved { .. })) => Err(OpError::new(
                ErrorCode::Conflict,
                "moved",
                crate::ui::SENDING,
            )),
            Err(error) => reply(lifecycle_error(&error)),
        }
    }

    /// `graph.view_node` (RJ/AD-3): the inspector's model of one node from
    /// the domain's replica, with this device's edits waiting to sync.
    pub async fn view_node(&self, _: &Read, input: api::ViewNode) -> Reply {
        let (binding, source) = self.bound(&input.target)?;
        let state = self.inner.config.state.clone();
        let server = binding.server.clone();
        let node = tokio::task::spawn_blocking(move || {
            crate::river::view_node(&source, &state, &server, &input.node)
        })
        .await
        .map_err(|e| OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string()))?
        .map_err(river_error)?;
        serde_json::to_value(node)
            .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
    }

    pub async fn status(&self, _: &Read, input: api::TargetOnly) -> Reply {
        let Opened {
            args,
            source,
            lifecycle,
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let head = source.prefix_batch(0, 0).map(|b| b.head);
        let checkpoint = source.checkpoint();
        let runtime = runtime(&args).map(|_| ()).map_err(|e| e.to_string());
        let fence = lifecycle
            .fence()
            .map(|f| f.map(|f| format!("{f:?}").to_lowercase()));
        let counts = lifecycle.counts().map(|counts| {
            counts
                .into_iter()
                .map(|(state, n)| (state.as_str().to_owned(), json!(n)))
                .collect::<serde_json::Map<_, _>>()
        });
        reply(json!({
            "ok": true,
            "head": head.ok().flatten(),
            "checkpoint": checkpoint.ok().map(|c| json!({"scope": format!("{:?}", c.scope).to_lowercase(), "cursor": c.cursor})),
            "runtime": match runtime { Ok(()) => json!("admitted"), Err(e) => json!(e) },
            "fence": fence.ok().flatten(),
            "queue": counts.ok(),
        }))
    }
}

#[cfg(feature = "human-reads")]
async fn sync(args: &Args, source: &Source, lifecycle: &Arc<Lifecycle>, wait_secs: u64) -> Value {
    let cancel = Cancellation::default();
    let ready = wait(source, Duration::from_secs(wait_secs), |s| {
        s.checkpoint().is_ok_and(|c| c.scope != ScopeState::Pending)
    })
    .await;
    if let Some(error) = signals(lifecycle, source, None).await {
        return error;
    }
    if !ready && !lifecycle.is_locked() {
        return fail(
            "sync_pending",
            "the graph subscriptions have not pulled yet",
        );
    }
    let reads = if lifecycle.is_locked() {
        match unfence(args, source, lifecycle).await {
            Ok(reads) => reads,
            Err(error) => return error,
        }
    } else {
        match reads(args, source) {
            Ok(reads) => reads,
            Err(e) => return query_error(&e),
        }
    };
    match reader(&reads, source, lifecycle) {
        Ok(reader) => match reader.refresh(&cancel).await {
            Ok(r) => json!({"ok": true, "graph_seq": r.graph_seq, "built": r.built,
                                "completeness": format!("{:?}", r.completeness).to_lowercase()}),
            Err(e) => query_error(&e),
        },
        Err(e) => query_error(&e),
    }
}

#[cfg(not(feature = "human-reads"))]
async fn sync(_: &Args, _: &Source, _: &Arc<Lifecycle>, _: u64) -> Value {
    no_human_reads()
}

#[cfg(feature = "human-reads")]
async fn query(
    args: &Args,
    source: &Source,
    lifecycle: &Arc<Lifecycle>,
    input: &api::Query,
) -> Value {
    let cancel = Cancellation::default();
    let reads = match reads(args, source) {
        Ok(reads) => reads,
        Err(e) => return query_error(&e),
    };
    if let Some(error) = signals(lifecycle, source, Some(&reads)).await {
        return error;
    }
    match reader(&reads, source, lifecycle) {
        Ok(reader) => {
            let freshness = if input.allow_stale {
                Freshness::AllowStale
            } else {
                Freshness::Current
            };
            match reader
                .query(&input.source, input.params.as_bytes(), freshness, &cancel)
                .await
            {
                Ok(r) => result(&r, json!(r.rows)),
                Err(e) => query_error(&e),
            }
        }
        Err(e) => query_error(&e),
    }
}

#[cfg(not(feature = "human-reads"))]
async fn query(_: &Args, _: &Source, _: &Arc<Lifecycle>, _: &api::Query) -> Value {
    no_human_reads()
}

#[cfg(feature = "human-reads")]
async fn inspect_projection(
    args: &Args,
    source: &Source,
    lifecycle: &Arc<Lifecycle>,
    entity: InspectEntity,
    input: &api::Inspect,
) -> Value {
    let cancel = Cancellation::default();
    let freshness = if input.allow_stale {
        Freshness::AllowStale
    } else {
        Freshness::Current
    };
    let reads = match reads(args, source) {
        Ok(reads) => reads,
        Err(e) => return query_error(&e),
    };
    if let Some(error) = signals(lifecycle, source, Some(&reads)).await {
        return error;
    }
    let reader = match reader(&reads, source, lifecycle) {
        Ok(reader) => reader,
        Err(e) => return query_error(&e),
    };
    let lookup = document_lookup(GraphClient::new(source.clone()));
    inspected(
        &reader,
        entity,
        &input.id,
        input.include_archived,
        freshness,
        lookup,
        &cancel,
    )
    .await
}

/// What a composed inspection reads outside the projection: the current
/// revision of document entry `entry_id` as the server's files read rule
/// shows it to the person ([`GraphClient::document`]); run on a blocking
/// thread.
#[cfg(feature = "human-reads")]
pub(crate) type DocumentLookup =
    Box<dyn FnOnce(String) -> Result<Option<String>, GraphClientError> + Send>;

/// The worker's [`DocumentLookup`] over `client`'s `files.resolve`.
#[cfg(feature = "human-reads")]
pub(crate) fn document_lookup(client: GraphClient) -> DocumentLookup {
    Box::new(move |entry_id: String| Ok(client.document(&entry_id)?.map(|d| d.revision)))
}

/// `graph.inspect` over the projection: the entity, then its mark's inputs
/// (review R1, R2).
/// - Every projection read of the composition runs under the caller's
///   `freshness`, at the entity's `graph_seq` (else `projection_moved`),
///   and the answer's completeness is the weakest of its parts'.
/// - The document lookup runs before the composition's last projection
///   read, so that read's delivery gate (no fence, the server's read
///   authority now the generation's, the offline conditions) has the last
///   word: a revocation during the lookup refuses the inspect and fences
///   the domain, as any read's does.
/// - A lookup the server refused is the inspect's refusal; one that did not
///   reach the server leaves the staleness unknown only where the caller
///   allowed a stale answer (which it then is), and is `sync_pending`
///   otherwise.
#[cfg(feature = "human-reads")]
pub(crate) async fn inspected(
    reader: &HumanReader,
    entity: InspectEntity,
    id: &str,
    include_archived: bool,
    freshness: Freshness,
    lookup: DocumentLookup,
    cancel: &Cancellation,
) -> Value {
    let r = match reader
        .inspect(entity, id, include_archived, freshness, cancel)
        .await
    {
        Ok(r) => r,
        Err(e) => return query_error(&e),
    };
    let mut completeness = r.completeness;
    let generated = match &r.rows {
        None | Some(Inspected::Edge(_)) => Value::Null,
        Some(Inspected::Node(v)) => {
            match projection_reading(reader, &v.image, r.graph_seq, freshness, lookup, cancel).await
            {
                Ok((reading, part)) => {
                    completeness = weakest(completeness, part);
                    serde_json::to_value(reading).unwrap_or(Value::Null)
                }
                Err(error) => return error,
            }
        }
        Some(Inspected::Content(c)) => {
            if crate::marks::is_note(c) {
                Value::Null
            } else {
                let owner = match c.get("owner_node_id").and_then(Value::as_str) {
                    Some(owner_id) => {
                        match secondary(
                            reader,
                            InspectEntity::Node,
                            owner_id,
                            r.graph_seq,
                            freshness,
                            cancel,
                        )
                        .await
                        {
                            Ok((rows, part)) => {
                                completeness = weakest(completeness, part);
                                match rows {
                                    Some(Inspected::Node(v)) => Some(v.image),
                                    _ => None,
                                }
                            }
                            Err(error) => return error,
                        }
                    }
                    None => None,
                };
                content_mark(c, owner.as_ref())
            }
        }
    };
    let rows = match &r.rows {
        None => Value::Null,
        Some(Inspected::Node(v)) => {
            json!({"image": v.image, "tags": v.tags})
        }
        Some(Inspected::Edge(e) | Inspected::Content(e)) => json!(e),
    };
    let mut doc = result(&QueryResult { completeness, ..r }, rows);
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("generated".to_owned(), generated);
    }
    doc
}

/// The weaker of two reads' completeness: a stale part makes the whole
/// stale.
#[cfg(feature = "human-reads")]
fn weakest(a: Completeness, b: Completeness) -> Completeness {
    if a == Completeness::Stale || b == Completeness::Stale {
        Completeness::Stale
    } else {
        Completeness::Current
    }
}

/// A composed inspection's further projection read of `id`, under the
/// caller's `freshness` and its own delivery gate, at the entity's
/// position `graph_seq`: its rows and completeness.
#[cfg(feature = "human-reads")]
async fn secondary(
    reader: &HumanReader,
    entity: InspectEntity,
    id: &str,
    graph_seq: u64,
    freshness: Freshness,
    cancel: &Cancellation,
) -> Result<(Option<Inspected>, Completeness), Value> {
    let found = reader
        .inspect(entity, id, true, freshness, cancel)
        .await
        .map_err(|e| query_error(&e))?;
    if found.graph_seq != graph_seq {
        return Err(moved());
    }
    Ok((found.rows, found.completeness))
}

#[cfg(not(feature = "human-reads"))]
async fn inspect_projection(
    _: &Args,
    _: &Source,
    _: &Arc<Lifecycle>,
    _: InspectEntity,
    _: &api::Inspect,
) -> Value {
    no_human_reads()
}

/// A mark's input read at another projection position than its entity's:
/// refused rather than read across two snapshots.
#[cfg(feature = "human-reads")]
fn moved() -> Value {
    fail(
        "projection_moved",
        "the graph moved while the entity was read; read it again",
    )
}

/// The most members of a folder one query of the projection answers.
#[cfg(feature = "human-reads")]
const MEMBERS: usize = crate::protocol::profile::MAX_ROWS;

/// What the members of the folder `node` say now, from the projection at
/// `graph_seq`, and that read's completeness. `None` when they cannot all be
/// known: the folder is not active, they are more than one answer holds, or the
/// query passed another of its limits.
#[cfg(feature = "human-reads")]
async fn projected_members(
    reader: &HumanReader,
    node: &Map<String, Value>,
    graph_seq: u64,
    freshness: Freshness,
    cancel: &Cancellation,
) -> Result<(Option<String>, Completeness), Value> {
    // The projection's relations hold active nodes alone.
    if node.get("lifecycle").and_then(Value::as_str) != Some("active") {
        return Ok((None, Completeness::Current));
    }
    let source = format!(
        "MATCH (f)-[:contains]->(m) WHERE f.id = $folder AND m.description IS NOT NULL \
         RETURN m.id AS id, m.description AS description LIMIT {MEMBERS}"
    );
    let folder = json!({"folder": node.get("id")}).to_string();
    let found = match reader
        .query(&source, folder.as_bytes(), freshness, cancel)
        .await
    {
        Ok(found) => found,
        Err(QueryError::Limit) => return Ok((None, Completeness::Current)),
        Err(error) => return Err(query_error(&error)),
    };
    if found.graph_seq != graph_seq {
        return Err(moved());
    }
    if found.rows.len() >= MEMBERS {
        return Ok((None, found.completeness));
    }
    let text = |row: &Map<String, Value>, key: &str| {
        let value = row.get(key).and_then(Value::as_str);
        value.unwrap_or_default().to_owned()
    };
    let said: std::collections::BTreeMap<String, String> = found
        .rows
        .iter()
        .map(|row| (text(row, "id"), text(row, "description")))
        .collect();
    let said = said.iter().map(|(id, text)| (id.as_str(), text.as_str()));
    let digest = crate::protocol::generated::members_digest(said);
    Ok((Some(digest), found.completeness))
}

/// The one rule over `node`, a node image the projection answered at
/// `graph_seq`, and the completeness of its inputs' reads ([`inspected`]):
/// the document's current revision first, from `lookup`, or what a folder's
/// members say ([`projected_members`]), then the summary
/// content from the same projection at the same position (for a node with
/// a document and no summary, the node again), the composition's last
/// delivery gate.
#[cfg(feature = "human-reads")]
async fn projection_reading(
    reader: &HumanReader,
    node: &Map<String, Value>,
    graph_seq: u64,
    freshness: Freshness,
    lookup: DocumentLookup,
    cancel: &Cancellation,
) -> Result<(crate::marks::Reading, Completeness), Value> {
    use crate::protocol::generated::{
        is_describe, is_from_members, read_node, source_doc, summary_ref,
    };
    if !is_describe(node) {
        return Ok((read_node(node, None, None, None), Completeness::Current));
    }
    let mut completeness = Completeness::Current;
    let members = if is_from_members(node) {
        let (members, part) = projected_members(reader, node, graph_seq, freshness, cancel).await?;
        completeness = part;
        members
    } else {
        None
    };
    let doc = source_doc(node);
    let document = match &doc {
        None => Ok(None),
        Some(doc) => {
            let entry_id = doc.entry_id.clone();
            let looked = tokio::task::spawn_blocking(move || lookup(entry_id))
                .await
                .map_err(|e| fail("storage_unavailable", &e.to_string()))?;
            match looked {
                Err(error) if error.is_unreached() => {
                    if freshness == Freshness::Current {
                        return Err(query_error(&QueryError::SyncPending));
                    }
                    completeness = Completeness::Stale;
                    Ok(None)
                }
                // A refusal is answered after the gate below, which fences
                // the domain when the server's authority is gone.
                looked => looked,
            }
        }
    };
    let last = match (summary_ref(node), &doc) {
        (Some((id, _)), _) => Some((InspectEntity::Content, id)),
        (None, Some(_)) => node
            .get("id")
            .and_then(Value::as_str)
            .map(|id| (InspectEntity::Node, id.to_owned())),
        (None, None) => None,
    };
    // The last read runs whatever the document's answer (its gate fences
    // the domain when the server's authority is gone), but a refused
    // document is the answer even when that read fails: an unreachable or
    // no longer eligible reader never replaces the refusal.
    let read = match last {
        Some((entity, id)) => {
            Some(secondary(reader, entity, &id, graph_seq, freshness, cancel).await)
        }
        None => None,
    };
    let document = document.map_err(|error| fail("forbidden", &error.to_string()))?;
    let mut summary = None;
    if let Some(read) = read {
        let (rows, part) = read?;
        completeness = weakest(completeness, part);
        if let Some(Inspected::Content(content)) = rows {
            summary = Some(content);
        }
    }
    Ok((
        read_node(
            node,
            summary.as_ref(),
            document.as_deref(),
            members.as_deref(),
        ),
        completeness,
    ))
}

/// `graph.inspect` through the typed reads (A-20): online only, rows shaped
/// as the projection gives them (`{"image", "tags"}` for a node); a stale
/// read is not offered here.
pub async fn inspect_typed(
    client: GraphClient,
    entity: InspectEntity,
    id: String,
    include_archived: bool,
    allow_stale: bool,
    domain: String,
) -> Reply {
    if allow_stale {
        return Err(OpError::invalid_argument(
            "allow_stale",
            "a stale read needs the projection, which this host does not admit",
        ));
    }
    if let Err(error) = client.online() {
        return Err(OpError::new(
            ErrorCode::Unavailable,
            "offline",
            error.to_string(),
        ));
    }
    // The mark's inputs come from the same server reads as the entity,
    // never from this device's replica (`crate::marks`); a read of them that
    // fails is the answer, as the entity's own would be.
    let answer = tokio::task::spawn_blocking(move || match entity {
        InspectEntity::Node => match client.get_node(&id, include_archived)? {
            None => Ok(None),
            Some(v) => {
                let reading = crate::marks::node_reading(&client, &v.image)?;
                let generated = serde_json::to_value(reading).unwrap_or(Value::Null);
                Ok(Some((json!({"image": v.image, "tags": v.tags}), generated)))
            }
        },
        InspectEntity::Edge => client
            .get_edge(&id, include_archived)
            .map(|edge| edge.map(|e| (Value::Object(e), Value::Null))),
        InspectEntity::Content => match client.get_content(&id, include_archived)? {
            None => Ok(None),
            Some(c) if crate::marks::is_note(&c) => Ok(Some((Value::Object(c), Value::Null))),
            Some(c) => {
                let owner = match c.get("owner_node_id").and_then(Value::as_str) {
                    Some(owner_id) => client.get_node(owner_id, true)?.map(|v| v.image),
                    None => None,
                };
                let generated = content_mark(&c, owner.as_ref());
                Ok(Some((Value::Object(c), generated)))
            }
        },
    })
    .await
    .map_err(|e| OpError::new(ErrorCode::Internal, "storage_unavailable", e.to_string()))?;
    match answer {
        Ok(found) => {
            let (rows, generated) = found.unwrap_or((Value::Null, Value::Null));
            Ok(json!({
                "ok": true,
                "rows": rows,
                "generated": generated,
                "domain": domain,
                "source": "typed_reads",
            }))
        }
        Err(GraphClientError::Offline) => Err(OpError::new(
            ErrorCode::Unavailable,
            "offline",
            GraphClientError::Offline.to_string(),
        )),
        // A replica still connecting (`online` admits `Connecting`) or not
        // syncing, or a query nothing came back for: the server was not
        // reached, so the read is unavailable, not refused. `Unheard`'s
        // `retryable` is the client's word on asking again now.
        Err(GraphClientError::Replica(
            error @ (ReplicaError::NotSyncing | ReplicaError::Closed),
        )) => Err(OpError::new(
            ErrorCode::Unavailable,
            "offline",
            error.to_string(),
        )),
        Err(GraphClientError::Replica(ReplicaError::Unheard {
            code,
            message,
            retryable,
        })) => Err(OpError::new(
            ErrorCode::Unavailable,
            "offline",
            format!("{code}: {message}"),
        )
        .retryable(retryable)),
        Err(error) => Err(OpError::new(
            ErrorCode::Refused,
            "refused",
            error.to_string(),
        )),
    }
}

/// Entry ids named by `okf:source_content_id` on describe `update_node` ops
/// across a proposal's revisions, deduplicated and sorted. An `update_node`
/// carries a node's properties in its own `set_properties` (contract §4,
/// `change.rs`), never under `set`.
fn describe_sources(rows: &[ProposalRow]) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for row in rows {
        let Some(ops) = row.change.get("ops").and_then(Value::as_array) else {
            continue;
        };
        for op in ops {
            if op.get("op").and_then(Value::as_str) != Some("update_node") {
                continue;
            }
            let Some(props) = op.get("set_properties").and_then(Value::as_object) else {
                continue;
            };
            if props.get(GENERATOR_NAME).and_then(Value::as_str) != Some(GENERATOR) {
                continue;
            }
            if let Some(entry_id) = props
                .get(SOURCE_NAME)
                .and_then(|s| s.get("entry_id"))
                .and_then(Value::as_str)
            {
                ids.insert(entry_id.to_owned());
            }
        }
    }
    ids.into_iter().collect()
}

/// What the revision `decision` is on would change, or why that cannot be read:
/// nobody approves for a person what they could not look at.
fn proposed_ops(client: &GraphClient, decision: &Decision) -> Result<Vec<ChangeOp>, Value> {
    let rows = client
        .proposal(&decision.proposal_id)
        .map_err(|error| fail("refused", &error.to_string()))?;
    let row = rows
        .iter()
        .find(|row| row.revision == decision.proposal_revision);
    let row = row.ok_or_else(|| fail("not_found", "no such revision of this proposal"))?;
    change::parse(&row.change, normalise)
        .map(|change| change.ops().to_vec())
        .map_err(|refusal| fail(refusal.code(), "the proposal"))
}

/// `graph.proposal`'s answer: the revisions, and the place of each document
/// a describe revision was written from (`sources`, entry id → path) as the
/// server's files read rule shows it to this person, so a device that holds
/// no file unit (a graph-only state) names it all the same. A document the
/// person may not see, or not resolved now, is left out: the reader prints
/// its entry id.
fn proposal_answer(client: &GraphClient, id: &str) -> Value {
    match client.proposal(id) {
        Ok(rows) => {
            let mut sources = Map::new();
            for entry_id in describe_sources(&rows) {
                match client.document(&entry_id) {
                    Ok(Some(crate::marks::Document {
                        path: Some(path), ..
                    })) => {
                        sources.insert(entry_id, Value::String(path));
                    }
                    Ok(_) => {}
                    // Not reached now: the reader prints the entry id.
                    Err(e) if e.is_unreached() => {}
                    // The caller's refusal, learnt after the revisions were
                    // read: none of them is answered (review R1).
                    Err(e) => return fail("refused", &e.to_string()),
                }
            }
            json!({"ok": true, "revisions": rows, "sources": sources})
        }
        Err(e) => fail("refused", &e.to_string()),
    }
}

/// The `generated` member of `graph.inspect` for a content image: its
/// origin (a marked content, `in_use` while its owner still names it) and,
/// apart from it, whether it is its owner's generated summary now by *How a
/// reader tells* (`summary`). A person-edited summary is model-written and in
/// use, but not a generated summary (117.3-AC4, AC17). A generated summary
/// made from a conversation says so (`conversation`, absent otherwise).
fn content_mark(content: &Map<String, Value>, owner: Option<&Map<String, Value>>) -> Value {
    use crate::protocol::generated::read_node;
    use crate::protocol::walk::GeneratedField;
    if crate::marks::is_note(content) {
        return Value::Null;
    }
    let in_use = match (owner, content.get("id").and_then(Value::as_str)) {
        (Some(node), Some(id)) => crate::marks::names_content(node, id),
        _ => false,
    };
    let reading = owner.map(|node| read_node(node, Some(content), None, None));
    let summary = reading
        .as_ref()
        .is_some_and(|reading| reading.has(GeneratedField::Summary));
    let mut mark = json!({"in_use": in_use, "summary": summary});
    if summary && reading.is_some_and(|reading| reading.conversation) {
        mark["conversation"] = json!(true);
    }
    mark
}

/// A walking read's answer: the server's page, or why there is none. With
/// no server reached it is `unavailable`, never a guess from the replica.
fn walked(page: Result<walk::Page, GraphClientError>) -> Value {
    match page {
        Ok(page) => json!({"ok": true, "page": page}),
        Err(GraphClientError::Refused(refusal)) => fail(refusal.code(), "params"),
        Err(
            e @ (GraphClientError::Offline
            | GraphClientError::Replica(
                ReplicaError::NotSyncing | ReplicaError::Closed | ReplicaError::Unheard { .. },
            )),
        ) => fail("unavailable", &e.to_string()),
        Err(e) => fail("refused", &e.to_string()),
    }
}

fn fail(code: &str, detail: &str) -> Value {
    json!({"ok": false, "error": code, "detail": detail})
}

fn query_error(error: &QueryError) -> Value {
    fail(error.code(), &error.to_string())
}

fn lifecycle_error(error: &LifecycleError) -> Value {
    let code = match error {
        LifecycleError::Queue(error) => error.code(),
        LifecycleError::Query(error) => error.code(),
        LifecycleError::NotFenced => "not_fenced",
        LifecycleError::PurgePending => "purge_pending",
        LifecycleError::NotFresh => "forbidden",
    };
    fail(code, &error.to_string())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

fn outcome(outcome: &GraphOutcome) -> Value {
    match outcome {
        GraphOutcome::Accepted {
            event_id,
            graph_seq,
            commit_seq,
            detail,
        } => {
            json!({"outcome": "accepted", "event_id": event_id, "graph_seq": graph_seq,
                       "commit_seq": commit_seq, "detail": detail})
        }
        GraphOutcome::Proposed { detail } => json!({"outcome": "proposed", "detail": detail}),
        GraphOutcome::Conflict { detail } => json!({"outcome": "conflict", "detail": detail}),
        GraphOutcome::Rejected { reason, detail } => {
            json!({"outcome": "rejected", "reason": reason, "detail": detail})
        }
        GraphOutcome::PendingVisibility { commit_seq } => {
            json!({"outcome": "pending_visibility", "commit_seq": commit_seq})
        }
        GraphOutcome::Pending { cause } => {
            json!({"outcome": "pending", "cause": cause.as_str()})
        }
        other => json!({"outcome": "pending", "state": format!("{other:?}")}),
    }
}

/// A command's answer: its request id, outcome and the stable code a
/// caller reports for it. A revoking outcome (a refused `graph.outcome`
/// or authority read) fences the domain, from its cause, before the
/// answer.
fn applied(lifecycle: &Lifecycle, answer: Result<Applied, GraphClientError>) -> Value {
    let applied = match answer {
        Ok(applied) => applied,
        Err(e) => return fail("refused", &e.to_string()),
    };
    let fenced = match &applied.outcome {
        Ok(o) => o
            .fence_cause()
            .map(|cause| lifecycle.lock(now_ms(), cause).is_ok()),
        Err(_) => None,
    };
    json!({
        "ok": true,
        "request_id": applied.prepared.request().request_id,
        "descriptor": applied.prepared.key().descriptor(),
        "outcome": outcome_answer(
            applied.outcome.as_ref().map(|o| (o, o.code(applied.prepared.key()))),
        ),
        "fenced": fenced,
    })
}

/// A command answer's `outcome`: the outcome with its stable `code`, or,
/// when keeper could not read the outcome, `pending` with why.
pub(crate) fn outcome_answer(
    answer: Result<(&GraphOutcome, Option<&str>), &GraphClientError>,
) -> Value {
    match answer {
        Ok((o, code)) => {
            let mut v = outcome(o);
            v["code"] = json!(code);
            v
        }
        Err(e) => fail("pending", &e.to_string()),
    }
}

/// Run `call` on a blocking thread once the replica's first round is
/// done, and only while the domain is not fenced: a revocation signal
/// seen now locks the domain first, and a locked domain is never sent to
/// or read from.
async fn blocking(
    source: &Source,
    lifecycle: &Arc<Lifecycle>,
    call: impl FnOnce(GraphClient, &Lifecycle) -> Value + Send + 'static,
) -> Value {
    let client = GraphClient::new(source.clone());
    wait(source, Duration::from_secs(30), |_| true).await;
    if let Some(error) = signals(lifecycle, source, None).await {
        return error;
    }
    if let Err(e) = lifecycle.gate() {
        return query_error(&e);
    }
    let lifecycle = Arc::clone(lifecycle);
    tokio::task::spawn_blocking(move || call(client, &lifecycle))
        .await
        .unwrap_or_else(|e| fail("storage_unavailable", &e.to_string()))
}

#[cfg(feature = "human-reads")]
fn result<T>(r: &QueryResult<T>, rows: Value) -> Value {
    json!({
        "ok": true, "rows": rows, "domain": r.domain, "graph_seq": r.graph_seq,
        "checkpoint": r.checkpoint, "contract_schema": r.contract_schema,
        "projection_version": r.projection_version, "engine": r.engine,
        "completeness": format!("{:?}", r.completeness).to_lowercase(),
    })
}

/// The domain's queue, fence and read authority, beside the replica.
fn lifecycle(args: &Args) -> Result<Arc<Lifecycle>, Value> {
    let server = ServerUrl::parse(&args.url)
        .ok()
        .flatten()
        .ok_or_else(|| fail("invalid_server", "--url is not an agents server address"))?;
    let queue = GraphQueue::open(
        &crate::ui::queue_file(&args.state, &args.database),
        Binding {
            server: server.as_str().to_owned(),
            domain: args.database.clone(),
            actor: args.actor.clone(),
            client: args.client.clone(),
        },
    )
    .map_err(|e| fail(e.code(), &e.to_string()))?;
    Lifecycle::open(queue)
        .map(Arc::new)
        .map_err(|e| lifecycle_error(&e))
}

fn runtime(args: &Args) -> Result<Arc<Runtime>, QueryError> {
    let path = args
        .worker
        .as_deref()
        .ok_or(QueryError::Unavailable("worker.path"))?;
    let worker = VerifiedWorker::open(path, args.worker_sha256)?;
    #[cfg(target_os = "macos")]
    if args.macos_evidence {
        return Runtime::macos_evidence(worker).map(Arc::new);
    }
    Runtime::admit(worker, args.ledger).map(Arc::new)
}

#[cfg(feature = "human-reads")]
fn reads(args: &Args, source: &Source) -> Result<GraphReads, QueryError> {
    let runtime = runtime(args)?;
    let root = args.state.join(format!("{}.projection", args.database));
    GraphReads::open(
        Arc::new(source.clone()) as Arc<dyn GraphSource>,
        &root,
        Admission::process(Process::Headless)?,
        runtime,
    )
}

#[cfg(feature = "human-reads")]
fn reader(
    reads: &GraphReads,
    source: &Source,
    lifecycle: &Arc<Lifecycle>,
) -> Result<HumanReader, QueryError> {
    reads
        .human(source)
        .ok_or(QueryError::Forbidden)?
        .with_lifecycle(Arc::clone(lifecycle))
}

/// The revocation signals this device can see without asking: a
/// refused link (the device's credential was refused: a credential
/// fence), a revoked graph, receipt or proposal subscription, or history
/// subscriptions that no longer hold the domain (a revocation fence,
/// which wins when both are seen). Each fences the domain (`reads`
/// purged when held); a fence that could not be completed is the run's
/// answer (the domain stays locked in this process).
async fn signals(
    lifecycle: &Lifecycle,
    source: &Source,
    reads: Option<&GraphReads>,
) -> Option<Value> {
    let link = source.replica.state().link;
    let revoked = source
        .checkpoint()
        .is_ok_and(|c| c.scope == ScopeState::Revoked)
        || revocation_with(&subscribed_tables(), |sql, params| {
            Ok(source.replica.query(sql, params)?)
        })
        .is_ok_and(|r| r != Revocation::None);
    fence_on(lifecycle, link, revoked, reads).await
}

/// The fence a signal sets (owner decision 2026-11-12, H3): a revoked
/// subscription is a revocation, a refused link alone (the device's
/// credential refused, as after an attestation lapsed) a credential
/// fence; a revocation wins when both are seen. `None`: no signal.
fn signal_cause(link: LinkState, revoked: bool) -> Option<FenceCause> {
    if revoked {
        Some(FenceCause::Revocation)
    } else if link == LinkState::Refused {
        Some(FenceCause::Credential)
    } else {
        None
    }
}

/// Fence the domain on the signals `link` and `revoked` show, from
/// their cause ([`signal_cause`]); a fence that could not be completed
/// is the run's answer.
async fn fence_on(
    lifecycle: &Lifecycle,
    link: LinkState,
    revoked: bool,
    reads: Option<&GraphReads>,
) -> Option<Value> {
    let cause = signal_cause(link, revoked)?;
    lifecycle
        .revoke(reads, now_ms(), cause)
        .await
        .err()
        .map(|error| lifecycle_error(&error))
}

fn parse_change(payload: serde_json::Map<String, Value>) -> Result<Change, Value> {
    change::parse(&Value::Object(payload), normalise)
        .map_err(|refusal| fail(refusal.code(), "payload"))
}

/// A fenced domain at `sync`: finish the cleanup, record the replica's
/// purge once seen, and unlock only with fresh authority (a successful
/// `read_status`, granted subscriptions and a new projection instance).
/// A credential fence needs no purge: the purge not yet observed blocks
/// only a revocation fence ([`Lifecycle::regrant`]).
/// The reads to go on with, or why the domain stays locked.
#[cfg(feature = "human-reads")]
async fn unfence(args: &Args, source: &Source, lifecycle: &Lifecycle) -> Result<GraphReads, Value> {
    let held = reads(args, source).map_err(|e| query_error(&e))?;
    lifecycle
        .resume(Some(&held), now_ms())
        .await
        .map_err(|e| lifecycle_error(&e))?;
    let revocation = revocation_with(&subscribed_tables(), |sql, params| {
        Ok(source.replica.query(sql, params)?)
    })
    .map_err(|e| fail("storage_unavailable", &e.to_string()))?;
    lifecycle
        .observe_purge(revocation, now_ms())
        .map_err(|e| lifecycle_error(&e))?;
    let checkpoint = source
        .checkpoint()
        .map_err(|e| fail("storage_unavailable", &e.to_string()))?;
    if checkpoint.scope != ScopeState::Granted {
        return Err(fail(
            "forbidden",
            "this domain is fenced after a revocation",
        ));
    }
    let remote = source.clone();
    let domain = args.database.clone();
    let status = tokio::task::spawn_blocking(move || remote.read_status(&domain))
        .await
        .map_err(|e| fail("sync_pending", &e.to_string()))?
        .map_err(|e| query_error(&e))?;
    // The revoked instance holds the projection's lock: drop it first.
    drop(held);
    let fresh = reads(args, source).map_err(|e| query_error(&e))?;
    lifecycle
        .regrant(&status, checkpoint, &fresh)
        .map_err(|e| lifecycle_error(&e))?;
    lifecycle
        .record_authority(&status.authority, now_ms())
        .map_err(|e| lifecycle_error(&e))?;
    Ok(fresh)
}

/// How often one pass over a queue looks at it again for the ties it kept anew.
const TIED_AGAIN: usize = 3;

/// [`Lifecycle::settle`], but a tie (D-69) another device was quicker with is no
/// edit to make again: what is left of it over what the server has then is kept
/// under an id of its own, in `kept`, before its conflict is let go of. A stop
/// between the two leaves both, and the second finds nothing left to do.
fn settled(
    lifecycle: &Lifecycle,
    client: &GraphClient,
    prepared: &Prepared,
    from: State,
    outcome: &GraphOutcome,
    kept: &mut bool,
) -> Result<State, String> {
    let id = &prepared.request().request_id;
    let settle = || {
        lifecycle
            .settle(id, from, outcome, now_ms())
            .map_err(|error| error.to_string())
    };
    let person = prepared.request().context_id.is_none();
    if !person || !matches!(outcome, GraphOutcome::Conflict { .. }) {
        return settle();
    }
    let Ok(change) = change::parse(&prepared.request().payload, normalise) else {
        return settle();
    };
    let left = crate::ui::ties::again(change.ops(), client).map_err(|error| error.to_string())?;
    let Some(left) = left else {
        return settle();
    };
    if !left.is_empty() {
        let anew = client
            .change(left, None)
            .and_then(|change| client.mint(&change))
            .map_err(|refusal| refusal.to_string())?;
        lifecycle
            .with_queue(|q| q.enqueue(&anew, now_ms()))
            .map_err(|error| error.to_string())?;
        *kept = true;
    }
    let state = settle()?;
    let _ = lifecycle.with_queue(|q| q.acknowledge(id));
    Ok(state)
}

/// Resolve or send one restored entry: its receipt first, the
/// identical request under its own id only when the one policy says
/// nothing is known of it ([`resume_sends`]: never after
/// `outcome_unresolved`, never on `graph_unavailable`) and the domain is
/// not locked. Every answer goes through the one policy
/// ([`Lifecycle::settle`]): a revoking one fences the domain before the answer.
fn resume_one(
    lifecycle: &Lifecycle,
    client: &GraphClient,
    prepared: &Prepared,
    state: State,
    kept: &mut bool,
) -> Value {
    let id = prepared.request().request_id.clone();
    if state == State::AwaitingApproval {
        // An agent's, waiting for a person: never sent from here.
        return entry(&id, state, None, None);
    }
    let looked = match client.outcome(prepared, None) {
        Ok(outcome) => outcome,
        Err(error) => return entry(&id, state, None, Some(&error.to_string())),
    };
    let from = state;
    let state = match settled(lifecycle, client, prepared, from, &looked, kept) {
        Ok(state) => state,
        Err(error) => return entry(&id, from, None, Some(&error)),
    };
    let cause = looked.pending_cause();
    let agent = prepared.request().context_id.is_some();
    if !resume_sends(from, &looked, state, agent) {
        return entry(&id, state, cause, None);
    }
    if let Err(error) = lifecycle.gate() {
        return entry(&id, state, cause, Some(&error.to_string()));
    }
    // Offline: nothing starts, so the entry is not marked as sent.
    if let Err(error) = client.online() {
        return entry(&id, state, cause, Some(&error.to_string()));
    }
    let moved = match state {
        State::Submitting => lifecycle.with_queue(|q| q.retry(&id, "resent_same_id", now_ms())),
        from => {
            lifecycle.with_queue(|q| q.mark(&id, from, State::Submitting, Some("sent"), now_ms()))
        }
    };
    if let Err(error) = moved {
        return entry(&id, state, cause, Some(&error.to_string()));
    }
    let attempt = match client.send(prepared) {
        Ok(attempt) => attempt,
        Err(error) => return entry(&id, State::Submitting, None, Some(&error.to_string())),
    };
    let outcome = match client.outcome(prepared, Some(&attempt)) {
        Ok(outcome) => outcome,
        Err(error) => return entry(&id, State::Submitting, None, Some(&error.to_string())),
    };
    match settled(
        lifecycle,
        client,
        prepared,
        State::Submitting,
        &outcome,
        kept,
    ) {
        Ok(state) => entry(&id, state, outcome.pending_cause(), None),
        Err(error) => entry(&id, State::Submitting, None, Some(&error)),
    }
}

fn entry(id: &str, state: State, cause: Option<PendingCause>, error: Option<&str>) -> Value {
    json!({"request_id": id, "state": state.as_str(),
               "cause": cause.map(PendingCause::as_str), "error": error})
}

/// Resolve or send every open entry of the domain's queue ([`resume`]), one
/// pass at a time in this process ([`SENDING`]).
async fn send_all(lifecycle: &Arc<Lifecycle>, source: &Source) -> Reply {
    let _sending = SENDING.lock().await;
    if let Some(error) = signals(lifecycle, source, None).await {
        return reply(error);
    }
    let (held, source) = (Arc::clone(lifecycle), source.clone());
    reply(
        match tokio::task::spawn_blocking(move || pass(&held, &source)).await {
            Ok(answer) => answer,
            Err(e) => fail("storage_unavailable", &e.to_string()),
        },
    )
}

/// One pass over the domain's queue, for whoever holds [`SENDING`]: a mark
/// whose file holds something else now is struck before it is sent, and what
/// arrived is looked at once more ([`written`](crate::written)). What is left of
/// a tie is kept on the way ([`settled`]) and goes with the same pass, looked at
/// as anything else is before it is sent.
pub(crate) fn pass(lifecycle: &Lifecycle, source: &Source) -> Value {
    let client = GraphClient::new(source.clone());
    let mut entries: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut failed = None;
    for _ in 0..TIED_AGAIN {
        let hold = if client.online().is_ok() {
            written::before(lifecycle, &client, source)
        } else {
            BTreeSet::new()
        };
        match resume(lifecycle, &client, &hold, &mut seen, &mut entries) {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => {
                failed = Some(lifecycle_error(&error));
                break;
            }
        }
    }
    if client.online().is_ok() {
        written::after(lifecycle, &client, source);
    }
    failed.unwrap_or_else(|| json!({"ok": true, "entries": entries}))
}

/// Resolve or send every open entry but those in `hold` and those `seen` in this
/// pass: what became of each goes into `entries`. Whether something was kept anew.
fn resume(
    lifecycle: &Lifecycle,
    client: &GraphClient,
    hold: &BTreeSet<String>,
    seen: &mut BTreeSet<String>,
    entries: &mut Vec<Value>,
) -> Result<bool, LifecycleError> {
    let mut kept = false;
    for restored in lifecycle.with_queue(|q| q.restore(client, now_ms()))? {
        let id = match &restored {
            Restored::Ready { prepared, .. } => &prepared.request().request_id,
            Restored::Suspended { request_id } | Restored::Corrupt { request_id } => request_id,
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        entries.push(match restored {
            Restored::Ready { prepared, state }
                if hold.contains(&prepared.request().request_id) =>
            {
                entry(&prepared.request().request_id, state, None, None)
            }
            Restored::Ready { prepared, state } => {
                resume_one(lifecycle, client, &prepared, state, &mut kept)
            }
            Restored::Suspended { request_id } => entry(&request_id, State::Suspended, None, None),
            Restored::Corrupt { request_id } => json!({
                "request_id": request_id, "state": "corrupt",
                "error": "the stored request does not match its digest",
            }),
        });
    }
    Ok(kept)
}
/// Wait until the replica's link has made its first round and `ready`
/// holds, at most `limit`.
async fn wait(source: &Source, limit: Duration, ready: impl Fn(&Source) -> bool) -> bool {
    use keeper_ports::LinkState;
    let started = Instant::now();
    loop {
        let link = source.replica.state().link;
        if matches!(link, LinkState::Connected) && ready(source) {
            return true;
        }
        if matches!(link, LinkState::Refused | LinkState::Closed) || started.elapsed() > limit {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The reasons an admission refuses a worker for this host or this
/// invocation (`projection_unavailable: <reason>`): no worker given or
/// found, no or another digest, no or another ledger, a target, rootfs,
/// ELF, process or launch environment the runtime class does not admit.
/// A worker that was admitted and then failed is operational.
pub fn missing_prerequisite(reason: &str) -> bool {
    matches!(reason, "worker.path" | "worker.digest" | "worker.ledger")
        || [
            "ledger.",
            "platform.",
            "macos.",
            "elf.",
            "rootfs.",
            "process.",
            "launch.",
        ]
        .iter()
        .any(|class| reason.starts_with(class))
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::write::{Caller, GraphWrite, Writer};
    use keeper_ports::{CommandResult, ReplicaError};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A connected server whose every answer about the request is
    /// `outcome_unresolved`; it counts the commands sent.
    struct Unresolved(AtomicU32);

    fn unresolved() -> ReplicaError {
        ReplicaError::Remote {
            code: "operation.forbidden".into(),
            message: "outcome_unresolved".into(),
            retryable: false,
        }
    }

    impl GraphWrite for Unresolved {
        fn command(&self, _: &str, _: &str, _: Value) -> Result<CommandResult, ReplicaError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(unresolved())
        }
        fn receipt(&self, _: &str) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
            Ok(vec![])
        }
        fn remote_query(
            &self,
            _: &str,
            _: Value,
        ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
            Err(unresolved())
        }
        fn link(&self) -> LinkState {
            LinkState::Connected
        }
    }

    /// An entry the server cannot resolve is looked up, never sent
    /// again, whether it was submitting or already unresolved
    /// (112.1 r1 BLOCKING-3).
    #[test]
    fn resume_never_sends_what_the_server_cannot_resolve() {
        for (n, from) in [State::Submitting, State::Unresolved]
            .into_iter()
            .enumerate()
        {
            let port = Arc::new(Unresolved(AtomicU32::new(0)));
            let client = GraphClient::over(
                port.clone(),
                &Writer {
                    domain: "work".into(),
                    actor: "ana".into(),
                    client: "dev1".into(),
                },
                Caller::Person,
            );
            let change = client
                .change(
                    vec![change::ChangeOp::CreateNode {
                        id: "01JF0000000000000000000001".into(),
                        kind: "Concept".into(),
                        title: "resume".into(),
                        description: None,
                        properties: serde_json::Map::new(),
                    }],
                    None,
                )
                .expect("change");
            let prepared = client.mint(&change).expect("prepared");
            let dir =
                std::env::temp_dir().join(format!("kg1-driver-resume-{}-{n}", std::process::id()));
            let mut queue = GraphQueue::open(
                &dir.join("queue"),
                Binding {
                    server: "https://hq.example".into(),
                    domain: "work".into(),
                    actor: "ana".into(),
                    client: "dev1".into(),
                },
            )
            .expect("queue");
            let id = prepared.request().request_id.clone();
            queue.enqueue(&prepared, 1).expect("enqueue");
            queue
                .mark(&id, State::Queued, State::Submitting, None, 2)
                .expect("sent");
            if from == State::Unresolved {
                queue
                    .mark(&id, State::Submitting, State::Unresolved, None, 3)
                    .expect("unresolved");
            }
            let lifecycle = Lifecycle::open(queue).expect("lifecycle");
            let result = resume_one(&lifecycle, &client, &prepared, from, &mut false);
            let sends = port.0.load(Ordering::SeqCst);
            drop(lifecycle);
            std::fs::remove_dir_all(&dir).expect("cleanup");
            assert_eq!(sends, 0, "{from:?}: {result}");
            assert_eq!(result["state"], json!("unresolved"), "{from:?}");
        }
    }

    /// A lifecycle over a fresh queue file in `dir`.
    fn fresh_lifecycle(dir: &std::path::Path) -> Lifecycle {
        let queue = GraphQueue::open(
            &dir.join("queue"),
            Binding {
                server: "https://hq.example".into(),
                domain: "work".into(),
                actor: "ana".into(),
                client: "dev1".into(),
            },
        )
        .expect("queue");
        Lifecycle::open(queue).expect("lifecycle")
    }

    /// H3 (owner decision 2026-11-12): the driver's signals set the
    /// fence the owner asked for, persisted. A refused link alone (a
    /// `401` after an attestation lapsed) is a credential fence; a
    /// revoke frame (a revoked subscription) a revocation fence; both
    /// at once a revocation; a revoke frame after a credential fence
    /// escalates it; a live link with nothing revoked sets none.
    #[tokio::test(flavor = "current_thread")]
    async fn the_signals_fence_from_their_cause() {
        for (n, (link, revoked, cause)) in [
            (LinkState::Refused, false, Some(FenceCause::Credential)),
            (LinkState::Connected, true, Some(FenceCause::Revocation)),
            (LinkState::Refused, true, Some(FenceCause::Revocation)),
            (LinkState::Connected, false, None),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = scratch(&format!("case-{n}"));
            let lifecycle = fresh_lifecycle(&dir);
            assert_eq!(signal_cause(link, revoked), cause, "case {n}");
            assert!(fence_on(&lifecycle, link, revoked, None).await.is_none());
            assert_eq!(lifecycle.fence_cause(), Ok(cause), "case {n}");
            assert_eq!(lifecycle.is_locked(), cause.is_some(), "case {n}");
            // The cause survives a restart.
            drop(lifecycle);
            let reopened = fresh_lifecycle(&dir);
            assert_eq!(reopened.fence_cause(), Ok(cause), "case {n} reopened");
            drop(reopened);
            std::fs::remove_dir_all(&dir).expect("cleanup");
        }
        // A credential fence, then a revoke frame: escalated, never back.
        let dir = scratch("escalation");
        let lifecycle = fresh_lifecycle(&dir);
        assert!(fence_on(&lifecycle, LinkState::Refused, false, None)
            .await
            .is_none());
        assert_eq!(lifecycle.fence_cause(), Ok(Some(FenceCause::Credential)));
        assert!(fence_on(&lifecycle, LinkState::Connected, true, None)
            .await
            .is_none());
        assert_eq!(lifecycle.fence_cause(), Ok(Some(FenceCause::Revocation)));
        assert!(fence_on(&lifecycle, LinkState::Refused, false, None)
            .await
            .is_none());
        assert_eq!(lifecycle.fence_cause(), Ok(Some(FenceCause::Revocation)));
        drop(lifecycle);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    /// A new, empty directory for one test case.
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kg1-driver-signals-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    /// A server's typed reads: one fixture row per id, an archived one
    /// answered only when the read includes archived entities.
    struct Reads {
        link: LinkState,
        rows: Vec<(&'static str, Value, bool)>,
        /// What every query fails with, when set.
        fail: Option<fn() -> ReplicaError>,
    }

    impl GraphWrite for Reads {
        fn command(&self, _: &str, _: &str, _: Value) -> Result<CommandResult, ReplicaError> {
            Err(unresolved())
        }
        fn receipt(&self, _: &str) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
            Ok(vec![])
        }
        fn remote_query(
            &self,
            descriptor: &str,
            params: Value,
        ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
            if let Some(fail) = self.fail {
                return Err(fail());
            }
            let archived = params["include_archived"] == json!(true);
            Ok(self
                .rows
                .iter()
                .filter(|(d, row, is_archived)| {
                    *d == descriptor && row["id"] == params["id"] && (archived || !is_archived)
                })
                .filter_map(|(_, row, _)| row.as_object().cloned())
                .collect())
        }
        fn link(&self) -> LinkState {
            self.link
        }
    }

    const NODE: &str = "01JF0000000000000000000001";
    const OTHER: &str = "01JF0000000000000000000002";
    const EDGE: &str = "01JF0000000000000000000010";
    const CONTENT: &str = "01JF0000000000000000000020";
    const ARCHIVED: &str = "01JF0000000000000000000003";

    fn node(id: &str, lifecycle: &str) -> Value {
        json!({"id": id, "kind": "Concept", "title": "N", "description": null,
               "description_source_id": null, "properties": {}, "lifecycle": lifecycle,
               "merged_into_id": null, "revision": "1", "lifecycle_revision": "1",
               "tags": ["alpha"]})
    }

    fn reads_client(link: LinkState) -> GraphClient {
        reads_client_failing(link, None)
    }

    fn reads_client_failing(link: LinkState, fail: Option<fn() -> ReplicaError>) -> GraphClient {
        use crate::protocol::wire::{GET_CONTENT, GET_EDGE, GET_NODE};
        let port = Arc::new(Reads {
            link,
            fail,
            rows: vec![
                (GET_NODE, node(NODE, "active"), false),
                (GET_NODE, node(ARCHIVED, "archived"), true),
                (
                    GET_EDGE,
                    json!({"id": EDGE, "from_id": NODE, "to_id": OTHER, "type": "test:rel",
                           "properties": {}, "lifecycle": "active", "revision": "1"}),
                    false,
                ),
                (
                    GET_CONTENT,
                    json!({"id": CONTENT, "owner_node_id": NODE, "revision": "1",
                           "body": {"inline_text": "hello"}}),
                    false,
                ),
            ],
        });
        GraphClient::over(
            port,
            &Writer {
                domain: "work".into(),
                actor: "ana".into(),
                client: "dev1".into(),
            },
            Caller::Person,
        )
    }

    async fn typed(
        entity: InspectEntity,
        id: &str,
        archived: bool,
        stale: bool,
        link: LinkState,
    ) -> Reply {
        inspect_typed(
            reads_client(link),
            entity,
            id.into(),
            archived,
            stale,
            "work".into(),
        )
        .await
    }

    /// A-20 (AC10): without the worker, `graph.inspect` of a node, an edge
    /// and a content answers through the typed reads, rows shaped as the
    /// projection gives them; an archived one only with `include_archived`.
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_without_the_worker_reads_the_typed_reads() {
        let up = LinkState::Connected;
        let answer = typed(InspectEntity::Node, NODE, false, false, up)
            .await
            .expect("node");
        let mut image = node(NODE, "active");
        let tags = image
            .as_object_mut()
            .and_then(|m| m.remove("tags"))
            .expect("tags");
        assert_eq!(
            answer,
            json!({
                "ok": true,
                "rows": {"image": image, "tags": tags},
                "generated": serde_json::to_value(crate::marks::Reading::default()).expect("reading"),
                "domain": "work",
                "source": "typed_reads"
            })
        );
        let edge = typed(InspectEntity::Edge, EDGE, false, false, up)
            .await
            .expect("edge");
        assert_eq!(edge["rows"]["type"], json!("test:rel"));
        assert_eq!(edge["generated"], Value::Null);
        let content = typed(InspectEntity::Content, CONTENT, false, false, up)
            .await
            .expect("content");
        assert_eq!(content["rows"]["body"], json!({"inline_text": "hello"}));
        assert_eq!(content["generated"], Value::Null);
        let hidden = typed(InspectEntity::Node, ARCHIVED, false, false, up)
            .await
            .expect("hidden");
        assert_eq!(hidden["rows"], Value::Null);
        assert_eq!(hidden["generated"], Value::Null);
        let shown = typed(InspectEntity::Node, ARCHIVED, true, false, up)
            .await
            .expect("shown");
        assert_eq!(shown["rows"]["image"]["lifecycle"], json!("archived"));
    }

    /// AC10: with the link down the typed read is `UNAVAILABLE`, retryable;
    /// a stale read is `INVALID_ARGUMENT` (it needs the projection).
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_without_the_worker_refuses_offline_and_stale() {
        let down = typed(InspectEntity::Node, NODE, false, false, LinkState::Offline)
            .await
            .expect_err("offline");
        assert_eq!(down.code, ErrorCode::Unavailable);
        assert!(down.retryable);
        let stale = typed(InspectEntity::Node, NODE, false, true, LinkState::Connected)
            .await
            .expect_err("stale");
        assert_eq!(stale.code, ErrorCode::InvalidArgument);
        assert_eq!(stale.reason, "allow_stale");
    }

    /// AC10/A-20: a freshly opened replica is `Connecting`, which `online`
    /// admits; when its query is unheard (the server was not reached), or the
    /// replica does not sync or is closed, the typed read is `UNAVAILABLE`
    /// `offline`, never `REFUSED`; retryable unless the client says otherwise.
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_without_the_worker_is_unavailable_while_the_server_is_unreachable() {
        fn unheard() -> ReplicaError {
            ReplicaError::Unheard {
                code: "transport.failed".into(),
                message: "connection refused".into(),
                retryable: true,
            }
        }
        fn unreadable() -> ReplicaError {
            ReplicaError::Unheard {
                code: "transport.failed".into(),
                message: "unreadable".into(),
                retryable: false,
            }
        }
        let cases: [(fn() -> ReplicaError, bool); 4] = [
            (unheard, true),
            (|| ReplicaError::NotSyncing, true),
            (|| ReplicaError::Closed, true),
            (unreadable, false),
        ];
        for (fail, retryable) in cases {
            let client = reads_client_failing(LinkState::Connecting, Some(fail));
            let error = inspect_typed(
                client,
                InspectEntity::Node,
                NODE.into(),
                false,
                false,
                "work".into(),
            )
            .await
            .expect_err("unreachable");
            assert_eq!(error.code, ErrorCode::Unavailable, "{}", fail());
            assert_eq!(error.reason, "offline", "{}", fail());
            assert_eq!(error.retryable, retryable, "{}", fail());
        }
    }

    fn module_over(state: &std::path::Path, source: Result<Source, OpError>) -> GraphModule {
        GraphModule::new(
            GraphConfig {
                state: state.to_path_buf(),
                worker: None,
                macos_evidence: false,
                worker_sha256: None,
                ledger: None,
            },
            vec![DomainBinding {
                server: "https://hq.example".into(),
                database: "work".into(),
                actor: "ana".into(),
                client: "dev1".into(),
                source,
            }],
        )
    }

    fn work() -> Value {
        json!({"server": "https://hq.example", "domain": "work"})
    }

    /// The graph module behind the real runtime's dispatcher.
    fn dispatcher(module: GraphModule) -> keeper_runtime::LocalDispatcher {
        let info = keeper_runtime::AppInfo {
            version: "test".into(),
            build: "test".into(),
            snapshot_digest: String::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_, dispatcher) =
            keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
        dispatcher
    }

    /// AC10: on a build where no worker is admitted, `graph.query` answers
    /// `UNAVAILABLE` with `projection_unavailable`, and says so in
    /// `unavailable`; `render` gives the command line's old line back.
    #[tokio::test(flavor = "current_thread")]
    async fn query_without_the_worker_is_unavailable() {
        let dir = scratch("query-unavailable");
        let replica = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
            database: "work".to_owned(),
            path: dir.join("work.sqlite"),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens");
        let source = Source {
            database: "work".into(),
            replica: Arc::new(replica),
            actor: "ana".into(),
            client: "dev1".into(),
        };
        let module = module_over(&dir, Ok(source));
        assert!(module.unavailable("graph.query").is_some());
        assert!(module.unavailable("graph.inspect").is_none());
        let dispatcher = dispatcher(module);
        let answer = dispatcher
            .call(
                "graph.query",
                json!({"target": work(), "source": "MATCH (n) RETURN n"}),
            )
            .await;
        let error = answer.clone().expect_err("unavailable");
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(error.reason, "projection_unavailable");
        assert_eq!(
            render(&answer).to_string(),
            fail("projection_unavailable", &error.detail).to_string()
        );
        drop(dispatcher);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    /// The replica the root could not open answers first, as the command
    /// line always answered it; an unknown domain is `NOT_FOUND`.
    #[tokio::test(flavor = "current_thread")]
    async fn the_roots_refusal_answers_first() {
        let dir = scratch("root-refusal");
        let refusal = OpError::new(
            ErrorCode::Refused,
            "unauthorised",
            "KEEPER_GRAPH_TOKEN is required",
        );
        let dispatcher = dispatcher(module_over(&dir, Err(refusal.clone())));
        let answer = dispatcher
            .call("graph.status", json!({"target": work()}))
            .await;
        assert_eq!(answer, Err(refusal));
        let other = dispatcher
            .call(
                "graph.status",
                json!({"target": {"server": "https://hq.example", "domain": "home"}}),
            )
            .await
            .expect_err("unknown domain");
        assert_eq!(other.code, ErrorCode::NotFound);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    fn proposal_row(change: Value) -> ProposalRow {
        ProposalRow {
            id: "01JP0000000000000000000001/1".into(),
            proposal_id: "01JP0000000000000000000001".into(),
            revision: "1".into(),
            status: "pending".into(),
            reason: None,
            digest: "0000000000000000000000000000000000000000000000000000000000000001".into(),
            change,
            reviewers: vec!["ana".into()],
            expires_at_ms: None,
            proposer_actor: "okf.describe".into(),
            created_at_ms: 1,
            decided_at_ms: None,
            decided_by: None,
            decided_event_id: None,
        }
    }

    #[test]
    fn describe_sources_picks_only_describe_update_node_entry_ids() {
        let rows = vec![
            proposal_row(json!({
                "ops": [
                    {
                        "op": "create_node",
                        "properties": {
                            "okf:generator": "okf.describe",
                            "okf:source_content_id": {"entry_id": "01JE_CREATE", "revision": "1"}
                        }
                    },
                    {
                        "op": "update_node",
                        "set_properties": {
                            "okf:generator": "other.gen",
                            "okf:source_content_id": {"entry_id": "01JE_OTHER", "revision": "1"}
                        }
                    },
                    {
                        "op": "update_node",
                        "set": {"description": "d", "description_source": CONTENT},
                        "set_properties": {
                            "okf:generator": "okf.describe",
                            "okf:source_content_id": {"entry_id": "01JE_B", "revision": "2"}
                        }
                    }
                ]
            })),
            proposal_row(json!({
                "ops": [
                    {
                        "op": "update_node",
                        "set_properties": {
                            "okf:generator": "okf.describe",
                            "okf:source_content_id": {"entry_id": "01JE_A", "revision": "1"}
                        }
                    },
                    {
                        "op": "update_node",
                        "set_properties": {
                            "okf:generator": "okf.describe",
                            "okf:source_content_id": {"entry_id": "01JE_B", "revision": "3"}
                        }
                    }
                ]
            })),
        ];
        assert_eq!(
            describe_sources(&rows),
            vec!["01JE_A".to_owned(), "01JE_B".to_owned()]
        );
    }

    #[test]
    fn content_mark_classifies_notes_and_in_use_references() {
        let note_absent = json!({
            "id": CONTENT, "owner_node_id": NODE, "revision": "1",
            "body": {"inline_text": "note"}
        })
        .as_object()
        .expect("object")
        .clone();
        let note_null = json!({
            "id": CONTENT, "owner_node_id": NODE, "revision": "1",
            "generated_by": null, "body": {"inline_text": "note"}
        })
        .as_object()
        .expect("object")
        .clone();
        let generated = json!({
            "id": CONTENT, "owner_node_id": NODE, "revision": "1",
            "generated_by": "okf.describe", "body": {"inline_text": "summary"}
        })
        .as_object()
        .expect("object")
        .clone();
        let owner_plain = node(NODE, "active").as_object().expect("object").clone();
        let mut owner_desc = owner_plain.clone();
        owner_desc.insert("description_source_id".into(), json!(CONTENT));
        let mut owner_ref = owner_plain.clone();
        owner_ref.insert(
            "properties".into(),
            json!({
                "okf:summary": {
                    "$ref": {"entity_type": "content", "id": CONTENT, "revision": "1"}
                }
            }),
        );

        assert_eq!(content_mark(&note_absent, Some(&owner_desc)), Value::Null);
        assert_eq!(content_mark(&note_null, Some(&owner_desc)), Value::Null);
        assert_eq!(
            content_mark(&generated, Some(&owner_desc)),
            json!({"in_use": true, "summary": false})
        );
        assert_eq!(
            content_mark(&generated, Some(&owner_ref)),
            json!({"in_use": true, "summary": false})
        );
        assert_eq!(
            content_mark(&generated, Some(&owner_plain)),
            json!({"in_use": false, "summary": false})
        );
        assert_eq!(
            content_mark(&generated, None),
            json!({"in_use": false, "summary": false})
        );
    }

    /// Closing review K-M1: `okf:summary` records revision 1; the content is
    /// at revision 2 (a person edited it). It is model-written and in use,
    /// and not the owner's generated summary; at revision 1 it is.
    #[test]
    fn a_person_edited_summary_is_not_marked_a_generated_summary() {
        let owner = json!({
            "id": NODE, "kind": "Resource", "title": "t", "description": null,
            "description_source_id": null, "lifecycle": "active", "revision": "3",
            "properties": {
                "okf:generator": "okf.describe",
                "okf:summary": {"$ref": {"entity_type": "content", "id": CONTENT, "revision": "1"}}
            }
        });
        let owner = owner.as_object().expect("object");
        let content = |revision: &str| {
            json!({
                "id": CONTENT, "owner_node_id": NODE, "revision": revision,
                "generated_by": "okf.describe", "body": {"inline_text": "summary"}
            })
            .as_object()
            .expect("object")
            .clone()
        };
        assert_eq!(
            content_mark(&content("2"), Some(owner)),
            json!({"in_use": true, "summary": false})
        );
        assert_eq!(
            content_mark(&content("1"), Some(owner)),
            json!({"in_use": true, "summary": true})
        );
        // E02-REQ-21: its text comes from a conversation while it is the
        // generated summary, and no longer once a person rewrote it.
        let mut marked = owner.clone();
        marked["properties"]["keeper:source_kind"] = json!("conversation");
        assert_eq!(
            content_mark(&content("1"), Some(&marked)),
            json!({"in_use": true, "summary": true, "conversation": true})
        );
        assert_eq!(
            content_mark(&content("2"), Some(&marked)),
            json!({"in_use": true, "summary": false})
        );
    }

    /// A server's reads, scripted per descriptor and params: the only state
    /// a graph-only device has (no replica, no file unit).
    pub(crate) type Answer = Box<dyn Fn(&str, &Value) -> Option<Value> + Send + Sync>;

    struct Scripted(Answer);

    impl GraphWrite for Scripted {
        fn command(&self, _: &str, _: &str, _: Value) -> Result<CommandResult, ReplicaError> {
            Err(unresolved())
        }
        fn receipt(&self, _: &str) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
            Ok(vec![])
        }
        fn remote_query(
            &self,
            descriptor: &str,
            params: Value,
        ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
            scripted_answer(&self.0, descriptor, &params)
        }
        fn link(&self) -> LinkState {
            LinkState::Connected
        }
    }

    /// The script's answer as the server's: rows, a refusal named by its
    /// code, or (no answer) a transport failure.
    fn scripted_answer(
        answer: &Answer,
        descriptor: &str,
        params: &Value,
    ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
        match answer(descriptor, params) {
            Some(Value::Array(rows)) => Ok(rows
                .into_iter()
                .filter_map(|row| row.as_object().cloned())
                .collect()),
            Some(Value::String(code)) => Err(ReplicaError::Remote {
                code,
                message: "refused".into(),
                retryable: false,
            }),
            _ => Err(ReplicaError::Unheard {
                code: "transport.failed".into(),
                message: "connection refused".into(),
                retryable: true,
            }),
        }
    }

    pub(crate) fn scripted(answer: Answer) -> GraphClient {
        GraphClient::over(
            Arc::new(Scripted(answer)),
            &Writer {
                domain: "work".into(),
                actor: "ana".into(),
                client: "dev1".into(),
            },
            Caller::Person,
        )
    }

    const ENTRY: &str = "01JE0000000000000000000030";

    /// `files.resolve` of [`ENTRY`] at `revision`, as the server answers
    /// a person who reads it.
    fn resolved(revision: &str) -> Value {
        json!([{"status": "resolved", "entry_id": ENTRY, "drive_key": "work/notes",
                "path": "specs/spec.md", "kind": "file", "size": 3, "content_id": null,
                "lifecycle": "active", "revision": revision, "current": true}])
    }

    fn resolves(params: &Value) -> bool {
        params["locator"] == json!(format!("files:work/{ENTRY}"))
    }

    /// AC16 (review M1): a describe revision as the contract writes it
    /// (`update_node` with `set_properties`), read by a device that holds
    /// no file unit, names its document's path from the server's files
    /// read rule; the CLI prints it with the revision the op records.
    #[test]
    fn a_describe_proposal_names_its_document_in_a_graph_only_state() {
        use crate::protocol::wire::PROPOSAL;
        let change = json!({"ops": [{
            "op": "update_node", "id": NODE, "expected_revision": "1",
            "set": {"description": "A spec.", "description_source": CONTENT},
            "set_properties": {
                "okf:generator": "okf.describe", "okf:model": "test-model",
                "okf:source_content_id": {"entry_id": ENTRY, "revision": "4"}
            }
        }]});
        let open = |change: Value| {
            let mut row = proposal_row(change);
            "open".clone_into(&mut row.status);
            serde_json::to_value(row).expect("row")
        };
        let row = open(change.clone());
        let client = scripted(Box::new(move |descriptor, params| match descriptor {
            PROPOSAL => Some(json!([row.clone()])),
            crate::annotation::RESOLVE if resolves(params) => Some(resolved("4")),
            _ => None,
        }));
        let answer = proposal_answer(&client, "01JP0000000000000000000001");
        assert_eq!(answer["ok"], json!(true), "{answer}");
        assert_eq!(
            answer["sources"],
            json!({ENTRY: "notes/specs/spec.md"}),
            "{answer}"
        );
        let op = &answer["revisions"][0]["change"]["ops"][0]["set_properties"];
        assert_eq!(op["okf:source_content_id"]["revision"], json!("4"));
        // A document the person may not see, while they still read the
        // graph, names no path: the entry id is what the reader prints.
        let hidden = scripted(Box::new({
            let change = change.clone();
            move |descriptor, _| match descriptor {
                PROPOSAL => Some(json!([open(change.clone())])),
                crate::protocol::wire::READ_STATUS => Some(status_row()),
                _ => Some(json!("forbidden")),
            }
        }));
        let answer = proposal_answer(&hidden, "01JP0000000000000000000001");
        assert_eq!(answer["ok"], json!(true), "{answer}");
        assert_eq!(answer["sources"], json!({}), "{answer}");
        // Review R1: the same refusal from a person whose graph authority is
        // gone refuses the whole answer, revisions included.
        let revoked = scripted(Box::new(move |descriptor, _| match descriptor {
            PROPOSAL => Some(json!([open(change.clone())])),
            _ => Some(json!("forbidden")),
        }));
        let answer = proposal_answer(&revoked, "01JP0000000000000000000001");
        assert_eq!(answer["ok"], json!(false), "{answer}");
        assert!(answer.get("revisions").is_none(), "{answer}");
    }

    /// `graph.read_status`'s answer to a person who reads the domain.
    fn status_row() -> Value {
        json!([{"domain": "work", "authority": {"epoch": "1", "digest": "a".repeat(64)}}])
    }

    /// A node a describe approval wrote, as the server holds it: its
    /// description from summary [`CONTENT`] at revision 1, made from
    /// [`ENTRY`] at revision 4.
    fn described() -> Value {
        json!({"id": NODE, "kind": "Resource", "title": "spec.md",
               "description": "A spec.", "description_source_id": CONTENT,
               "properties": {
                   "okf:generator": "okf.describe", "okf:model": "test-model",
                   "okf:summary": {"$ref": {"entity_type": "content", "id": CONTENT, "revision": "1"}},
                   "okf:source_content_id": {"entry_id": ENTRY, "revision": "4"}
               },
               "lifecycle": "active", "merged_into_id": null, "revision": "2",
               "lifecycle_revision": "1", "tags": []})
    }

    fn summary(revision: &str) -> Value {
        json!({"id": CONTENT, "owner_node_id": NODE, "revision": revision,
               "generated_by": "okf.describe", "body": {"inline_text": "A spec."}})
    }

    /// The server: [`described`], its summary at `summary_revision`, the
    /// document's `files.resolve` answer, and a `graph.read_status` that
    /// answers.
    fn server(summary_revision: &'static str, document: Option<Value>) -> GraphClient {
        server_with(summary_revision, document, status_row())
    }

    /// [`server`] whose `graph.read_status` answers `status`.
    fn server_with(
        summary_revision: &'static str,
        document: Option<Value>,
        status: Value,
    ) -> GraphClient {
        use crate::protocol::wire::{GET_CONTENT, GET_NODE, READ_STATUS};
        scripted(Box::new(move |descriptor, params| match descriptor {
            GET_NODE if params["id"] == json!(NODE) => Some(json!([described()])),
            GET_CONTENT if params["id"] == json!(CONTENT) => {
                Some(json!([summary(summary_revision)]))
            }
            crate::annotation::RESOLVE if resolves(params) => document.clone(),
            READ_STATUS => Some(status.clone()),
            _ => Some(json!([])),
        }))
    }

    async fn inspect_node(client: GraphClient) -> Reply {
        inspect_typed(
            client,
            InspectEntity::Node,
            NODE.into(),
            false,
            false,
            "work".into(),
        )
        .await
    }

    /// AC3/AC14/AC16 (review M2): the mark's inputs are the server's, read
    /// with the node, in a state with no replica row of anything. The
    /// summary at the revision the node records is generated with the
    /// description; the document at that revision is not stale.
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_marks_a_described_node_from_the_servers_reads() {
        let answer = inspect_node(server("1", Some(resolved("4"))))
            .await
            .expect("node");
        assert_eq!(
            answer["generated"]["fields"],
            json!(["description", "summary"])
        );
        assert_eq!(answer["generated"]["stale"], json!(false));
        assert_eq!(answer["generated"]["model"], json!("test-model"));
        assert_eq!(answer["generated"]["conversation"], json!(false));
    }

    /// E02-REQ-21: a node whose generated text carries the mark says that
    /// it comes from a conversation.
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_says_a_generated_text_comes_from_a_conversation() {
        use crate::protocol::wire::{GET_CONTENT, GET_NODE, READ_STATUS};
        let mut node = described();
        node["properties"]["keeper:source_kind"] = json!("conversation");
        let client = scripted(Box::new(move |descriptor, params| match descriptor {
            GET_NODE if params["id"] == json!(NODE) => Some(json!([node.clone()])),
            GET_CONTENT if params["id"] == json!(CONTENT) => Some(json!([summary("1")])),
            crate::annotation::RESOLVE if resolves(params) => Some(resolved("4")),
            READ_STATUS => Some(status_row()),
            _ => Some(json!([])),
        }));
        let answer = inspect_node(client).await.expect("node");
        assert_eq!(
            answer["generated"]["fields"],
            json!(["description", "summary"])
        );
        assert_eq!(answer["generated"]["conversation"], json!(true));
    }

    /// A summary a person edited on the server (revision 2) is theirs, even
    /// while this device's copy would still be revision 1; the description
    /// stays generated.
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_reads_an_edited_summary_as_not_generated() {
        let answer = inspect_node(server("2", Some(resolved("4"))))
            .await
            .expect("node");
        assert_eq!(answer["generated"]["fields"], json!(["description"]));
    }

    /// A document that moved on (revision 5) makes the node stale without
    /// any file unit here; one the person may not see leaves it unknown;
    /// a server not reached for it refuses the read, never guesses.
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_reads_a_moved_document_as_stale_in_a_graph_only_state() {
        let moved = inspect_node(server("1", Some(resolved("5"))))
            .await
            .expect("node");
        assert_eq!(moved["generated"]["stale"], json!(true));
        let hidden = inspect_node(server("1", Some(json!("forbidden"))))
            .await
            .expect("node");
        assert_eq!(hidden["generated"]["stale"], Value::Null);
        assert_eq!(
            hidden["generated"]["fields"],
            json!(["description", "summary"])
        );
        let unreached = inspect_node(server("1", None))
            .await
            .expect_err("unreached");
        assert_eq!(unreached.code, ErrorCode::Unavailable);
    }

    const MEMBER_A: &str = "01JM0000000000000000000071";
    const MEMBER_B: &str = "01JM0000000000000000000072";

    /// [`described`] as a folder, from what its members said (`members`).
    fn described_folder(members: &str) -> Value {
        let mut folder = described();
        folder["kind"] = json!("Collection");
        folder["properties"]["okf:source_content_id"] =
            json!({"entry_id": ENTRY, "members": members});
        folder
    }

    /// A row of the walk for `member`, which says `description`.
    fn walked_member(edge: u32, member: &str, description: Option<&str>) -> Value {
        json!({"edge": {"id": format!("01JM00000000000000000001{edge:02}"), "type": "contains",
                        "direction": "out", "order_key": null},
               "node": {"id": member, "kind": "Concept", "title": "Member",
                        "description": description, "cut": false, "tags": [], "more": false,
                        "okf:importance": null, "okf:type": null},
               "repeat": false})
    }

    /// `graph.inspect` of `folder` through the typed reads, on a server whose
    /// walk answers `pages` in turn and whose nodes beside it are `nodes`.
    async fn inspect_folder(folder: Value, pages: Vec<Vec<Value>>, nodes: Vec<Value>) -> Reply {
        use crate::protocol::walk::NEIGHBOURS;
        use crate::protocol::wire::{GET_CONTENT, GET_NODE};
        inspect_node(scripted(Box::new(
            move |descriptor, params| match descriptor {
                GET_NODE if params["id"] == json!(NODE) => Some(json!([folder.clone()])),
                GET_NODE => Some(
                    nodes
                        .iter()
                        .filter(|node| node["id"] == params["id"])
                        .cloned()
                        .collect(),
                ),
                GET_CONTENT => Some(json!([summary("1")])),
                NEIGHBOURS => {
                    assert_eq!(params["node"], json!(NODE));
                    assert_eq!(params["direction"], json!("out"));
                    assert_eq!(params["types"], json!(["contains"]));
                    let at = params["after"]
                        .as_str()
                        .map_or(0, |after| after.parse::<usize>().expect("the cursor given"));
                    let rows = pages.get(at)?;
                    let next = (at + 1 < pages.len()).then(|| (at + 1).to_string());
                    Some(json!([{"rows": rows, "after": next, "no_root": false}]))
                }
                other => panic!("{other} is not asked for a folder"),
            },
        )))
        .await
    }

    /// D-84 over the typed reads: a folder's text is held against what its
    /// members say on the server now, over every page of them.
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_reads_a_folder_by_what_its_members_say_on_the_server() {
        use crate::protocol::generated::members_digest;
        let a = || walked_member(1, MEMBER_A, Some("Plans."));
        let b = |says| walked_member(2, MEMBER_B, says);
        let then = members_digest([(MEMBER_B, "Notes."), (MEMBER_A, "Plans.")]);
        let folder = || described_folder(&then);
        for (pages, stale) in [
            (vec![vec![a(), b(Some("Notes."))]], json!(false)),
            (vec![vec![a()], vec![b(Some("Notes."))]], json!(false)),
            (vec![vec![a()], vec![b(Some("More notes."))]], json!(true)),
            (vec![vec![a(), b(None)]], json!(true)),
            (vec![vec![]], json!(true)),
            // More of them than one reading asks for.
            (vec![vec![a()]; 6], Value::Null),
        ] {
            let answer = inspect_folder(folder(), pages.clone(), vec![])
                .await
                .expect("folder");
            assert_eq!(answer["generated"]["stale"], stale, "{pages:?}");
            assert_eq!(
                answer["generated"]["source"],
                json!({"entry_id": ENTRY, "members": then})
            );
        }
        // An archived folder is walked by nobody: that is no folder without members.
        let mut archived = described_folder(&members_digest([]));
        archived["lifecycle"] = json!("archived");
        let answer = inspect_folder(archived, vec![vec![]], vec![]).await;
        assert_eq!(answer.expect("folder")["generated"]["stale"], Value::Null);
        // Nor is one that was archived between its own read and the walk.
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let gone = scripted(Box::new(move |descriptor, _| match descriptor {
            crate::protocol::wire::GET_NODE => {
                let first = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
                let folder = first.then(|| described_folder(&members_digest([])));
                Some(folder.into_iter().collect())
            }
            crate::protocol::wire::GET_CONTENT => Some(json!([summary("1")])),
            _ => Some(json!([{"rows": [], "after": null, "no_root": false}])),
        }));
        let answer = inspect_node(gone).await.expect("folder");
        assert_eq!(answer["generated"]["stale"], Value::Null, "{answer}");
        // A server not reached for them refuses the read, never guesses.
        let unreached = inspect_folder(folder(), vec![], vec![])
            .await
            .expect_err("unreached");
        assert_eq!(unreached.code, ErrorCode::Unavailable);
    }

    /// A row of the walk shows at most 512 bytes of a description, and no
    /// words at all of what lies in the inbox: the first is read whole from its
    /// node, and with the second nothing is known.
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_never_takes_a_cut_or_withheld_description_for_the_whole() {
        use crate::protocol::generated::members_digest;
        let long = "ż".repeat(300);
        let folder = || described_folder(&members_digest([(MEMBER_A, long.as_str())]));
        let mut cut = walked_member(1, MEMBER_A, Some(&"ż".repeat(256)));
        cut["node"]["cut"] = json!(true);
        let mut whole = node(MEMBER_A, "active");
        whole["description"] = json!(long);
        let answer = inspect_folder(folder(), vec![vec![cut.clone()]], vec![whole])
            .await
            .expect("folder");
        assert_eq!(answer["generated"]["stale"], json!(false), "{answer}");
        let mut silent = walked_member(2, MEMBER_B, None);
        silent["node"]["title"] = json!("outside content");
        let gone = vec![vec![cut]];
        for pages in [gone, vec![vec![silent]]] {
            let answer = inspect_folder(folder(), pages, vec![])
                .await
                .expect("folder");
            assert_eq!(answer["generated"]["stale"], Value::Null, "{answer}");
        }
    }

    /// Review R1 on the typed path: a document read the server refuses
    /// while the person's graph authority is gone (a revocation between
    /// the node's read and the document's), or a refused credential, is
    /// the inspect's refusal, never the node read before it.
    #[tokio::test(flavor = "current_thread")]
    async fn inspect_refuses_when_the_document_read_finds_the_caller_refused() {
        let revoked = inspect_node(server_with(
            "1",
            Some(json!("forbidden")),
            json!("forbidden"),
        ))
        .await
        .expect_err("revoked");
        assert_eq!(revoked.code, ErrorCode::Refused);
        let credential = inspect_node(server("1", Some(json!(keeper_ports::CREDENTIAL_REFUSED))))
            .await
            .expect_err("credential");
        assert_eq!(credential.code, ErrorCode::Refused);
        // Fix round 3: the document read is refused and the authority
        // probe asked to tell a hidden document apart is not answered. The
        // refusal stands: never an unreached server, never `stale: null`.
        let unprobed = inspect_node(server_with("1", Some(json!("forbidden")), Value::Null))
            .await
            .expect_err("unprobed");
        assert_eq!(unprobed.code, ErrorCode::Refused);
    }

    /// A replica whose server is scripted: everything local is `inner`'s,
    /// `remote_query` is the script's, and the link is up.
    struct Served {
        inner: Arc<dyn keeper_ports::Replica>,
        answer: Answer,
    }

    mod served {
        use super::Served;
        use keeper_ports::{
            BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, RefusedCommit, Replica,
            ReplicaError, ReplicaState, RowOp, RowWrites, Unit, UploadRefusal, WindowBase,
            WindowState,
        };
        use serde_json::{Map, Value};

        impl Replica for Served {
            fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
                self.inner.mutate(ops)
            }
            fn query(
                &self,
                sql: &str,
                params: &[Value],
            ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
                self.inner.query(sql, params)
            }
            fn query_covered(
                &self,
                sql: &str,
                params: &[Value],
                base: &WindowBase,
                units: &[String],
            ) -> Result<Covered, ReplicaError> {
                self.inner.query_covered(sql, params, base, units)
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
            fn set_presence(&self, _: &str, _: Option<Value>) -> Result<(), ReplicaError> {
                Err(ReplicaError::NotSyncing)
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
            fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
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
            fn remote_query(
                &self,
                descriptor: &str,
                params: Value,
            ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
                super::scripted_answer(&self.answer, descriptor, &params)
            }
            fn remote_command(
                &self,
                _: &str,
                _: &str,
                _: Value,
            ) -> Result<CommandResult, ReplicaError> {
                Err(ReplicaError::NotSyncing)
            }
            fn sync_now(&self) {}
            fn state(&self) -> ReplicaState {
                ReplicaState {
                    link: LinkState::Connected,
                    ..self.inner.state()
                }
            }
            fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
                self.inner.watch()
            }
            fn close(&self) {
                self.inner.close();
            }
            fn join(&self) -> bool {
                self.inner.join()
            }
        }
    }

    const CONTEXT_REVISION: &str = "6a8a2b98-8357-47ed-a7d8-de20c6a27a12";

    fn context_snapshot() -> Value {
        json!([{
            "domain":"work", "revision":CONTEXT_REVISION, "edges":[], "vocabulary":[],
            "nodes":[{"id":NODE,"kind":"Collection","title":"Notes","description":null,
                      "revision":"1","tags":[]}]
        }])
    }

    fn context_dispatcher(
        state: &std::path::Path,
        answer: Answer,
    ) -> keeper_runtime::LocalDispatcher {
        let (mut source, _) = keeper_testkit::hub::Hub::new().source("work", "ana", "dev1");
        source.replica = Arc::new(Served {
            inner: source.replica,
            answer,
        });
        dispatcher(module_over(state, Ok(source)))
    }

    #[tokio::test]
    async fn context_reads_use_only_the_execution_and_recheck_each_page() {
        let state = tempfile::tempdir().expect("state");
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = Arc::clone(&calls);
        let dispatcher = context_dispatcher(
            state.path(),
            Box::new(move |id, params| {
                record
                    .lock()
                    .expect("calls")
                    .push((id.to_owned(), params.clone()));
                match id {
                    "graph.context_snapshot" => Some(context_snapshot()),
                    "graph.context_check" => Some(json!([{"allowed":true}])),
                    _ => None,
                }
            }),
        );

        let input = json!({"target":work(),"execution_id":"run"});
        let map = dispatcher
            .call("graph.context_map", input)
            .await
            .expect("map");
        assert_eq!(map["nodes"], context_snapshot()[0]["nodes"]);
        let query = dispatcher
            .call(
                "graph.context_query",
                json!({
                    "target":work(),"execution_id":"run","revision":CONTEXT_REVISION,
                    "template":"related","direction":"out","root":NODE,"relation":"contains"
                }),
            )
            .await
            .expect("query");
        assert_eq!(query["rows"], json!([]));
        for page in [map, query] {
            assert_eq!(page["revision"], CONTEXT_REVISION);
            assert!(page.get("execution_id").is_none());
        }
        let check = dispatcher
            .call(
                "graph.context_check",
                json!({
                    "target":work(),"execution_id":"run","revision":CONTEXT_REVISION
                }),
            )
            .await
            .expect("check");
        assert_eq!(check, json!({"allowed":true}));

        let snapshot = (
            "graph.context_snapshot".to_owned(),
            json!({"version":1,"execution_id":"run"}),
        );
        let verify = (
            "graph.context_check".to_owned(),
            json!({
                "version":1,"execution_id":"run","revision":CONTEXT_REVISION
            }),
        );
        assert_eq!(
            *calls.lock().expect("calls"),
            [
                snapshot.clone(),
                verify.clone(),
                snapshot,
                verify.clone(),
                verify
            ]
        );
        assert!(state.path().read_dir().expect("state").next().is_none());
    }

    #[tokio::test]
    async fn context_reads_withhold_the_page_on_any_failed_or_malformed_decision() {
        let state = tempfile::tempdir().expect("state");
        for decision in [
            None,
            Some(json!("context_revoked")),
            Some(json!([])),
            Some(json!([{"allowed":false}])),
            Some(json!([{"allowed":true, "detail":"extra"}])),
            Some(json!([{"allowed":true},{"allowed":true}])),
        ] {
            let dispatcher = context_dispatcher(
                state.path(),
                Box::new(move |id, _| match id {
                    "graph.context_snapshot" => Some(context_snapshot()),
                    "graph.context_check" => decision.clone(),
                    _ => None,
                }),
            );
            let input = json!({"target":work(),"execution_id":"run"});
            let denied = dispatcher
                .call("graph.context_map", input)
                .await
                .expect_err("withheld");
            assert_eq!(denied, context_unavailable());
        }
    }

    /// Review M1 closure, AC16 through the real path: a describe change
    /// built and read back by the contract's change parser, proposed, then
    /// read as `graph.proposal` through the runtime's dispatcher and the
    /// graph facade of a device that holds no file unit; the answer names
    /// the document's path. A revocation the path lookup meets refuses it,
    /// and so does a refused lookup whose authority probe is not answered
    /// (review R1, fix round 3).
    #[tokio::test(flavor = "current_thread")]
    async fn a_proposal_read_through_the_dispatcher_names_its_document() {
        use crate::protocol::change::{ChangeOp, NodeFields};
        use crate::protocol::wire::{PROPOSAL, READ_STATUS};
        let change = Change::new(
            vec![ChangeOp::UpdateNode {
                id: NODE.into(),
                expected_revision: "1".into(),
                set: NodeFields {
                    title: None,
                    description: Some(Some("A spec.".into())),
                    description_source: Some(Some(CONTENT.into())),
                },
                set_properties: json!({
                    "okf:generator": "okf.describe", "okf:model": "test-model",
                    "okf:source_content_id": {"entry_id": ENTRY, "revision": "4"}
                })
                .as_object()
                .expect("props")
                .clone(),
                remove_properties: Vec::new(),
            }],
            None,
            None,
            normalise,
        )
        .expect("a contract change");
        let payload = change.payload();
        assert_eq!(
            change::parse(&payload, normalise).expect("parses"),
            change,
            "the contract parser reads it back"
        );
        for case in ["path", "revoked", "unprobed"] {
            let dir = scratch(&format!("proposal-{case}"));
            let local = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
                database: "work".to_owned(),
                path: dir.join("work.sqlite"),
                client_id: Some("dev1".to_owned()),
                link: None,
                units: Vec::new(),
                watch_presence: None,
            })
            .expect("opens");
            let mut row = proposal_row(payload.clone());
            "open".clone_into(&mut row.status);
            let row = serde_json::to_value(row).expect("row");
            let answer: Answer = Box::new(move |descriptor, params| match descriptor {
                PROPOSAL => Some(json!([row.clone()])),
                crate::annotation::RESOLVE if resolves(params) && case == "path" => {
                    Some(resolved("4"))
                }
                READ_STATUS if case == "path" => Some(status_row()),
                // The probe after the refused lookup: nothing comes back.
                READ_STATUS if case == "unprobed" => None,
                _ => Some(json!("forbidden")),
            });
            let source = Source {
                database: "work".into(),
                replica: Arc::new(Served {
                    inner: Arc::new(local),
                    answer,
                }),
                actor: "ana".into(),
                client: "dev1".into(),
            };
            let dispatcher = dispatcher(module_over(&dir, Ok(source)));
            let answer = dispatcher
                .call(
                    "graph.proposal",
                    json!({"target": work(), "proposal_id": "01JP0000000000000000000001"}),
                )
                .await;
            if case == "path" {
                let answer = answer.expect("answered");
                assert_eq!(
                    answer["sources"],
                    json!({ENTRY: "notes/specs/spec.md"}),
                    "{answer}"
                );
                let props = &answer["revisions"][0]["change"]["ops"][0]["set_properties"];
                assert_eq!(props["okf:source_content_id"]["revision"], json!("4"));
            } else {
                assert!(answer.is_err(), "{case}: {answer:?}");
            }
            drop(dispatcher);
            std::fs::remove_dir_all(&dir).expect("cleanup");
        }
    }
}
